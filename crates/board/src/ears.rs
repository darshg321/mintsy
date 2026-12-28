//! Serial characters made of edges: receivers that hear a pin which somebody moves bit by bit.
use crate::solver::NONE;
use crate::state::{Core, Pin};
use crate::{Fabric, Level, Ns, PartId, PinEvent, PinId, SerialByte, Severity};

/// Owner of the timers at which a character is complete; the token is the index of the ear.
pub(crate) const EAR_TIMERS: PartId = PartId(u32::MAX - 2);
/// Processors that share a board take turns, so edges may arrive this much after the board clock has passed them.
const LATE: Ns = 2_000;
/// Edges of one character, and those of the next one that arrive before the first is evaluated.
const EDGES: usize = 24;
/// The middle of the stop bit, in half bits from the start edge.
const STOP: u64 = 19;
/// So many characters in a row whose edges are not where they belong prove a wrong speed.
const PROOF: u8 = 3;

/// The receiver behind a pin, set to a speed with `listen`.
pub(crate) struct Ear {
    pin: PinId,
    baud: u32,
    inverted: bool,
    /// The start edge of the character under way. The line is idle without one.
    start: Option<Ns>,
    /// Later edges, as time since the start. Every one turns the level over.
    edges: [u32; EDGES],
    count: usize,
    /// Characters in a row with edges in odd places, and the shortest pulse in them.
    odd: u8,
    shortest: u32,
}

impl Ear {
    /// Time of `halves` half bits.
    fn time(&self, halves: u64) -> Ns {
        halves * 500_000_000 / u64::from(self.baud.max(1))
    }
    /// The line has left its idle level at this time after the start edge.
    fn active_at(&self, time: Ns) -> bool {
        let edges = self.edges[..self.count].iter().take_while(|edge| Ns::from(**edge) <= time).count();
        edges % 2 == 0
    }
    fn value(&self) -> Option<u8> {
        let bit = |n: u64| !self.active_at(self.time(2 * n + 1));
        if bit(0) || !bit(9) {
            return None; // a glitch, or no stop bit
        }
        Some((0..8).fold(0, |value, n| value | u8::from(bit(n + 1)) << n))
    }
    /// Shortest pulse of this character if its edges do not fit the speed.
    fn misfit(&self) -> Option<u32> {
        let bit = self.time(2) as f64;
        let inside = self.edges[..self.count].iter().take_while(|edge| Ns::from(**edge) < self.time(STOP));
        let (mut last, mut shortest, mut fits) = (0, u32::MAX, true);
        for edge in inside {
            let bits = f64::from(*edge) / bit;
            fits &= (bits - bits.round()).abs() < 0.35;
            shortest = shortest.min(edge - last);
            last = *edge;
        }
        (!fits || f64::from(shortest) < 0.65 * bit).then_some(shortest)
    }
    /// The character is over. What came after its stop bit belongs to the next one.
    fn next(&mut self) {
        let end = self.time(STOP);
        let done = self.edges[..self.count].iter().take_while(|edge| Ns::from(**edge) <= end).count();
        let Some(start) = self.start.take() else { return };
        // an odd number of edges leaves the line idle, so the next edge is a start edge
        if done % 2 == 1 && done < self.count {
            let first = self.edges[done];
            self.start = Some(start + Ns::from(first));
            let rest = done + 1..self.count;
            self.count = rest.len();
            self.edges.copy_within(rest, 0);
            self.edges[..self.count].iter_mut().for_each(|edge| *edge -= first);
        } else {
            self.count = 0;
        }
    }
}

impl Core {
    /// `None` switches the receiver off.
    pub fn listen(&mut self, pin: PinId, speed: Option<(u32, bool)>) {
        self.pin_info[pin.0 as usize].listens = speed;
        let entry = &mut self.pins[pin.0 as usize];
        let Some((baud, inverted)) = speed else {
            if let Some(ear) = self.ears.get_mut(entry.ear as usize) {
                ear.start = None;
            }
            entry.ear = NONE;
            return;
        };
        let known = self.ears.iter().position(|ear| ear.pin == pin);
        let index = known.unwrap_or(self.ears.len());
        entry.ear = index as u32;
        match self.ears.get_mut(index) {
            Some(ear) if (ear.baud, ear.inverted) == (baud, inverted) => {}
            Some(ear) => (ear.baud, ear.inverted, ear.start, ear.odd) = (baud, inverted, None, 0),
            None => {
                self.ears.push(Ear { pin, baud, inverted, start: None, edges: [0; EDGES], count: 0, odd: 0, shortest: u32::MAX });
            }
        }
    }

    fn plan_ear(&mut self, index: usize) {
        let ear = &self.ears[index];
        if let Some(start) = ear.start {
            let late = if self.processors.len() > 1 { LATE } else { 0 };
            self.schedule(start + ear.time(STOP) + late, EAR_TIMERS, index as u32);
        }
    }

    pub fn ear_edge(&mut self, index: usize, level: Level) {
        let (at, busy) = (self.at, self.is_played(self.signal(self.ears[index].pin)));
        let ear = &mut self.ears[index];
        let active = level == if ear.inverted { Level::High } else { Level::Low };
        if let Some(start) = ear.start {
            // a line that is let go may float before it is pulled up, so two edges can go the same way
            if active != ear.active_at(Ns::MAX) && ear.count < EDGES {
                ear.edges[ear.count] = at.saturating_sub(start).try_into().unwrap_or(u32::MAX);
                ear.count += 1;
            }
        } else if active && !busy && ear.baud > 0 {
            (ear.start, ear.count) = (Some(at), 0);
            self.plan_ear(index);
        }
    }
}

impl Fabric {
    /// The UART of a processor receives at this pin and is set to this speed; `None` when it no longer does. Characters
    /// that somebody makes of single edges then arrive as `PinEvent::Serial` too, read at this speed.
    pub fn listen(&mut self, pin: PinId, speed: Option<(u32, bool)>) {
        self.core.listen(pin, speed);
    }

    pub(crate) fn ear_due(&mut self, index: usize) {
        let Some(ear) = self.core.ears.get_mut(index) else { return };
        // after a change of speed old timers may still be on their way
        let due = ear.start.is_some_and(|start| start + ear.time(STOP) <= self.core.now);
        if !due {
            return;
        }
        let (pin, baud, inverted, value) = (ear.pin, ear.baud, ear.inverted, ear.value());
        let misfit = ear.misfit();
        ear.odd = if misfit.is_some() { ear.odd.saturating_add(1) } else { 0 };
        ear.shortest = misfit.map_or(u32::MAX, |shortest| shortest.min(ear.shortest));
        let proven = (ear.odd == PROOF).then_some(ear.shortest);
        ear.next();
        self.core.plan_ear(index);
        if let Some(shortest) = proven {
            self.core.edge_mismatch(pin, baud, shortest);
        }
        let Some(value) = value else { return };
        let byte = SerialByte { inverted, ..SerialByte::new(value, baud) };
        let Pin { part, processor, .. } = self.core.pins[pin.0 as usize];
        if processor != NONE {
            self.core.events[processor as usize].push(PinEvent::Serial { at: self.core.at, pin, byte });
        } else if self.core.part_info[part.0 as usize].powered {
            self.call(part.0 as usize, |part, ctx| part.on_serial(ctx, pin, byte));
        }
    }
}

impl Core {
    #[cold]
    fn edge_mismatch(&mut self, listener: PinId, baud: u32, shortest: u32) {
        let pins = self.paths.signal_pins.of(self.signal(listener)).iter().map(|pin| PinId(*pin));
        let strongest = |pin: &PinId| self.solver.drives[pin.0 as usize].siemens;
        let sender = pins.filter(|pin| *pin != listener).max_by(|a, b| strongest(a).total_cmp(&strongest(b)));
        let names = [sender.unwrap_or(listener), listener].map(|pin| self.reference(pin).to_string());
        let labels = [sender.unwrap_or(listener), listener].map(|pin| self.label(pin));
        let theirs = 1e9 / f64::from(shortest.max(1));
        self.report(Severity::Warning, "uart-baud-mismatch", &[&names[0], &names[1]], || {
            format!("{} sends at about {theirs:.0} baud but {} is set to {baud}: it reads garbage", labels[0], labels[1])
        });
    }
}
