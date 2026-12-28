//! Clocks that run by themselves: a crystal oscillator module, a microcontroller's clock output, an FTDI chip that
//! clocks forever. The wire carries one announcement instead of tens of millions of edges per second. A pin that needs
//! the edges asks for them and gets them as ordinary level changes.
use crate::part::Ctx;
use crate::solver::NONE;
use crate::state::{Command, Core, Pin};
use crate::trace::TraceEvent;
use crate::{Fabric, NetId, Ns, PartId, PinEvent, PinId};

const SECOND: u128 = 1_000_000_000;
/// Owner of the timers that move clocked wires. The fabric itself owns `u32::MAX`.
pub(crate) const CLOCK_TIMERS: PartId = PartId(u32::MAX - 1);

/// A square wave, half of the time high, that goes on until its driver does something else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Clock {
    /// Time of the first edge.
    pub start: Ns,
    /// The first edge goes up.
    pub rising: bool,
    /// The frequency is `hertz / divider`, a fraction so that the phase is still right after millions of periods.
    pub hertz: u32,
    pub divider: u32,
}

impl Clock {
    pub fn hz(&self) -> f64 {
        f64::from(self.hertz) / f64::from(self.divider.max(1))
    }
    fn divider(&self) -> u128 {
        u128::from(self.divider.max(1)) * SECOND
    }
    /// Time of edge `index`, counted from 0. Even ones go the way of `rising`. `Ns::MAX` for a clock that stands still.
    pub fn edge(&self, index: u64) -> Ns {
        if self.hertz == 0 {
            return Ns::MAX;
        }
        let offset = u128::from(index) * self.divider() / (2 * u128::from(self.hertz));
        self.start.saturating_add(Ns::try_from(offset).unwrap_or(Ns::MAX))
    }
    /// How many edges there were up to and including `time`.
    pub fn edges_until(&self, time: Ns) -> u64 {
        match time.checked_sub(self.start) {
            Some(offset) if self.hertz > 0 => {
                ((u128::from(offset) + 1) * 2 * u128::from(self.hertz)).div_ceil(self.divider()) as u64
            }
            _ => 0,
        }
    }
    /// Level after `count` edges.
    fn level_after(&self, count: u64) -> bool {
        self.rising == (count % 2 == 1)
    }
    pub fn level_at(&self, time: Ns) -> bool {
        self.level_after(self.edges_until(time))
    }
    /// The first edge after `time`, and the level from then on.
    pub fn next_edge(&self, time: Ns) -> (Ns, bool) {
        let count = self.edges_until(time);
        (self.edge(count), self.level_after(count + 1))
    }
}

pub(crate) struct Running {
    sender: PinId,
    signal: u32,
    clock: Clock,
    high_volts: f64,
    /// Somebody wants its edges: they are made one by one, by the timer with this token.
    timer: Option<u32>,
    /// Index of the edge that is made next.
    next: u64,
}

impl Running {
    /// Who sends it, and what.
    pub fn sent(&self) -> (PinId, Clock) {
        (self.sender, self.clock)
    }
}

impl Core {
    /// The clock that another pin sends to this one.
    pub fn clock_at(&self, pin: PinId) -> Option<&Clock> {
        if self.clocks.is_empty() {
            return None;
        }
        let signal = self.signal(pin);
        self.clocks.iter().find(|c| c.signal == signal && c.sender != pin).map(|c| &c.clock)
    }
    /// Whose clock the timer with this token makes edges of.
    pub fn clock_sender(&self, token: u32) -> Option<PinId> {
        self.clocks.iter().find(|clock| clock.timer == Some(token)).map(|clock| clock.sender)
    }
    /// Leaves out the edges that are overdue.
    pub fn skip_edges(&mut self, token: u32) {
        let now = self.now;
        if let Some(running) = self.clocks.iter_mut().find(|clock| clock.timer == Some(token)) {
            running.next = running.next.max(running.clock.edges_until(now));
        }
    }
    /// Starts or stops making edges, as the listeners want it. If nobody wants to see them the wire stays at the level
    /// from before the first edge, so that nobody takes one lonely edge for something else. Returns the token of a timer
    /// that has to be started, with `clock_edge`.
    fn plan_edges(&mut self, index: usize) -> Option<u32> {
        let Running { sender, signal, timer, clock, high_volts, .. } = self.clocks[index];
        let wanted = self.edges_wanted(signal, sender);
        if wanted == timer.is_some() {
            return None;
        }
        self.clock_token = self.clock_token.wrapping_add(1);
        let timer = wanted.then_some(self.clock_token);
        let next = if wanted { clock.edges_until(self.at) } else { 0 };
        (self.clocks[index].timer, self.clocks[index].next) = (timer, next);
        self.drive(sender, if clock.level_after(next) { high_volts } else { 0.0 }, 30.0);
        timer
    }
    /// A trace that has just begun gets the clocks that run already.
    pub fn trace_clocks(&mut self) {
        for index in 0..self.clocks.len() {
            let Running { sender, clock, .. } = self.clocks[index];
            self.trace.push(TraceEvent::Clock { ns: self.now, net: NetId(self.net(sender)), clock: Some(clock) });
        }
    }
}

impl Fabric {
    /// `pin` of a processor sends a clock until it is driven or released, or gets another clock.
    pub fn send_clock(&mut self, pin: PinId, volts: f64, clock: Clock) {
        self.core.queue.push_back(Command::Clock { pin, volts, clock });
        self.settle();
    }
    /// `pin` of a processor hears everything edge by edge from now on, as level changes, or no longer: clocks, characters,
    /// bursts, and the bytes of SPI and I2C masters. The edges of an SPI byte come at once, stamped with their times.
    pub fn want_edges(&mut self, pin: PinId, on: bool) {
        self.set_wants_edges(pin, on);
        self.settle();
    }
    /// The clock on the wire at this pin. `level` does not follow a clock unless somebody wants its edges; `sample` does.
    pub fn clock(&self, pin: PinId) -> Option<Clock> {
        self.core.clock_at(pin).copied()
    }

    pub(crate) fn carry_clock(&mut self, sender: PinId, high_volts: f64, clock: Clock) {
        let net = self.core.net(sender);
        let signal = self.core.signal(sender);
        self.core.clocks.retain(|c| c.sender != sender);
        if signal == NONE || self.core.solver.is_stiff(net) {
            self.core.line_stuck(sender, "a clock");
            return;
        }
        self.core.clocks.push(Running { sender, signal, clock, high_volts, timer: None, next: 0 });
        self.core.drive(sender, if clock.rising { 0.0 } else { high_volts }, 30.0);
        if let Some(token) = self.core.plan_edges(self.core.clocks.len() - 1) {
            self.clock_edge(token);
        }
        self.announce(sender, signal, Some(clock));
    }
    /// The pin does something else now.
    pub(crate) fn end_clock(&mut self, sender: PinId) {
        let Some(index) = self.core.clocks.iter().position(|c| c.sender == sender) else { return };
        let signal = self.core.clocks.remove(index).signal;
        self.announce(sender, signal, None);
    }
    fn announce(&mut self, sender: PinId, signal: u32, clock: Option<Clock>) {
        if self.core.trace.on {
            let net = NetId(self.core.net(sender));
            self.core.trace.push(TraceEvent::Clock { ns: self.core.now, net, clock });
        }
        for index in self.core.paths.signal_pins.range(signal) {
            let pin = PinId(self.core.paths.signal_pins.at(index));
            let Pin { part, processor, .. } = self.core.pins[pin.0 as usize];
            if pin == sender {
                continue;
            }
            let clock = clock.and_then(|clock| self.core.clock_as_heard(sender, pin, clock));
            if processor != NONE {
                self.core.events[processor as usize].push(PinEvent::Clock { at: self.core.at, pin, clock });
            } else if self.core.part_info[part.0 as usize].powered {
                self.call(part.0 as usize, |part, ctx| part.on_clock(ctx, pin, clock.as_ref()));
            }
        }
        // the clock of a fast link crosses the coupling capacitors in its wires, as the bits do
        let beyond = self.core.paths.link_of(self.core.net(sender));
        for index in self.core.paths.link_pins.range(beyond) {
            let pin = PinId(self.core.paths.link_pins.at(index));
            let part = self.core.pins[pin.0 as usize].part;
            let hears = self.core.pin_info[pin.0 as usize].takes_stream && self.core.signal(pin) != signal;
            if hears && self.core.part_info[part.0 as usize].powered {
                self.call(part.0 as usize, |part, ctx| part.on_clock(ctx, pin, clock.as_ref()));
            }
        }
    }
    /// A part got its supply and does not know yet of the clocks on its wires.
    pub(crate) fn tell_clocks(&mut self, part: usize) {
        for at in 0..self.core.part_info[part].pins.len() {
            let pin = self.core.part_info[part].pins[at];
            let signal = self.core.signal(pin);
            let running = self.core.clocks.iter().find(|c| c.signal == signal && c.sender != pin);
            let Some((sender, clock)) = running.map(|running| (running.sender, running.clock)) else { continue };
            if let Some(clock) = self.core.clock_as_heard(sender, pin, clock) {
                self.call(part, |part, ctx| part.on_clock(ctx, pin, Some(&clock)));
            }
        }
    }
    pub(crate) fn set_wants_edges(&mut self, pin: PinId, on: bool) {
        self.core.set_wants(pin, |info| info.wants_edges = on);
        if self.core.clocks.is_empty() {
            return;
        }
        let started: Vec<u32> = (0..self.core.clocks.len()).filter_map(|index| self.core.plan_edges(index)).collect();
        for token in started {
            self.clock_edge(token);
        }
    }
    /// Makes the edges that are due and plans the next one. There are several when the clock comes from a processor that
    /// catches up with another; each still carries its own time.
    pub(crate) fn clock_edge(&mut self, token: u32) {
        let stamp = self.core.at;
        self.settle(); // the level it starts from is on the wire before the first edge
        while let Some(running) = self.core.clocks.iter_mut().find(|c| c.timer == Some(token)) {
            let at = running.clock.edge(running.next);
            if at > self.core.now {
                self.core.schedule(at, CLOCK_TIMERS, token);
                break;
            }
            running.next += 1;
            let (sender, high) = (running.sender, running.clock.level_after(running.next));
            let volts = if high { running.high_volts } else { 0.0 };
            self.count_edge();
            self.core.at = at;
            self.core.drive(sender, volts, 30.0);
            self.settle();
        }
        self.core.at = stamp;
    }
}

impl Ctx<'_> {
    /// A clock leaves this pin until the pin is driven or released, or sends another clock.
    pub fn send_clock(&mut self, pin: PinId, clock: Clock) {
        let volts = self.core.part_info[self.part.0 as usize].io_volts;
        self.core.queue.push_back(Command::Clock { pin, volts, clock });
    }
    /// The clock that arrives at this pin.
    pub fn clock(&self, pin: PinId) -> Option<Clock> {
        self.core.clock_at(pin).copied()
    }
    /// Hear everything at this pin edge by edge, through `on_level`: clocks, characters, bursts, and SPI and I2C bytes. The
    /// callbacks for those still come, so ignore them for this pin. Slow at megahertz, so only for parts that count or pass
    /// on every edge.
    pub fn want_edges(&mut self, pin: PinId, on: bool) {
        self.core.queue.push_back(Command::WantEdges { pin, on });
    }
}
