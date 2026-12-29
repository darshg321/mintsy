//! From one change to a quiet board: queued actions, voltages, the parts that react to them, and then the levels that chips see.
use crate::charge::CONFIRM;
use crate::fabric::{Fabric, LOGIC_AMPS};
use crate::solver::NONE;
use crate::state::{Command, Core, level_at};
use crate::{Kind, Level, Ns, PinEvent, PinId, Severity};

/// Small changes of current are at most this old. A multimeter shows a few values in a second.
const CATCH_UP_NS: Ns = 10_000_000;

/// Electrical parts that have yet to react to a voltage change, served in turn. One bit for each part: a board has hundreds, and few of
/// them wait.
#[derive(Default)]
pub(crate) struct Waiting {
    words: Vec<u64>,
    count: usize,
    last: usize,
}

impl Waiting {
    pub fn new(parts: usize) -> Self {
        Self { words: vec![0; parts.div_ceil(64)], ..Self::default() }
    }
    pub fn add(&mut self, part: u32) {
        let (word, bit) = (&mut self.words[part as usize / 64], 1 << (part % 64));
        self.count += usize::from(*word & bit == 0);
        *word |= bit;
    }
    /// The next one after the last served, so that nobody starves.
    fn next(&mut self) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        // those of this word that come after the last one, then word by word around to its beginning
        let mut at = self.last / 64;
        let mut ready = self.words[at] & (!1 << (self.last % 64));
        while ready == 0 {
            at = if at + 1 == self.words.len() { 0 } else { at + 1 };
            ready = self.words[at];
        }
        self.last = at * 64 + ready.trailing_zeros() as usize;
        self.words[at] &= !(1 << (self.last % 64));
        self.count -= 1;
        Some(self.last)
    }
}

/// Reactions to small changes before leaving it at that.
const PASSES_EXACT: u32 = 2000;
/// Actions of parts that follow from one change. A long transfer is a few thousand bytes.
const COMMANDS_MAX: u32 = 1_000_000;

impl Fabric {
    /// `settle` after the change of one pin, which seldom moves more than its own wire.
    pub(crate) fn settle_one(&mut self) {
        if self.core.queue.is_empty()
            && let Some(net) = self.core.solver.take_single()
        {
            self.raise_levels(net);
        }
        self.settle();
        if self.core.solver.leftover {
            self.plan_to_catch_up();
        }
    }

    /// For one of several pins that move together.
    pub(crate) fn settle_later(&mut self, pin: PinId) {
        let net = self.core.net(pin);
        if self.core.queue.is_empty() && net != NONE && self.core.solver.take_own(net) {
            self.raise_levels(net);
        }
        if !self.core.queue.is_empty() {
            self.settle();
        }
    }

    /// Carry out queued actions, solve voltages and deliver level changes until the board is quiet.
    pub(crate) fn settle(&mut self) {
        if !(self.core.queue.is_empty() && !self.core.solver.needs_solving() && self.core.suspects.is_empty()) {
            self.settle_down();
        }
    }
    pub(crate) fn settle_down(&mut self) {
        self.begin_rounds();
        let (mut passes, mut commands, mut reacted) = (0, 0_u32, false);
        loop {
            while let Some(command) = self.core.queue.pop_front() {
                commands += 1;
                if commands > COMMANDS_MAX {
                    self.drop_queue(&command);
                    break;
                }
                self.execute(command);
            }
            if self.core.solver.needs_solving() {
                if !self.core.solver.solve() {
                    if std::mem::take(&mut self.core.solver.exact) {
                        continue;
                    }
                    self.give_up_voltages();
                }
                while let Some(net) = self.core.solver.next_changed() {
                    self.moved.push(net);
                    for part in self.core.electrical_on.of(net) {
                        self.waiting.add(*part);
                    }
                    self.charging.extend(self.core.charges_on.of(net));
                }
            }
            // The voltage of a capacitor cannot jump, so nobody may see a wire that did: these come before everybody else.
            if let Some(part) = self.charging.pop() {
                self.charging.retain(|other| *other != part);
                self.count_round(Some(part as usize));
                self.call(part as usize, |part, ctx| part.settle(ctx));
                continue;
            }
            // One at a time, with the voltages brought up to date in between: a diode and a regulator that react to
            // the same outdated voltage would chase each other forever.
            if let Some(part) = self.waiting.next() {
                if self.core.solver.exact {
                    passes += 1;
                    self.core.solver.exact = passes < PASSES_EXACT;
                }
                if !self.is_resting(part) {
                    self.count_round(Some(part));
                    self.call(part, |part, ctx| part.settle(ctx));
                    reacted = true;
                }
                continue;
            }
            if std::mem::take(&mut reacted) {
                for part in std::mem::take(&mut self.core.hasty) {
                    self.call(part as usize, |part, ctx| part.on_timer(ctx, CONFIRM));
                }
                continue;
            }
            self.core.hasty.clear();
            // only now: chips must not see half-settled voltages
            if self.moved.is_empty() {
                break;
            }
            self.count_round(None);
            self.deliver_moves();
        }
        self.end_rounds();
        if !self.core.suspects.is_empty() {
            self.check_suspects();
        }
        if self.core.solver.leftover {
            self.plan_to_catch_up();
        }
    }

    // Edges of signals change the currents of the supplies by a little all the time. They leave that alone, or every edge would
    // cost as much as the whole power supply; it is made up for now and then.
    fn plan_to_catch_up(&mut self) {
        self.core.solver.leftover = false;
        self.catch_up_at = self.catch_up_at.min(self.core.now + CATCH_UP_NS);
        self.wake_at = self.wake_at.min(self.catch_up_at);
    }
    /// Afterwards the currents at every net add up.
    pub(crate) fn catch_up(&mut self) {
        self.catch_up_at = Ns::MAX;
        self.core.solver.catch_up();
        self.core.reactions.clear();
        self.core.reactions.resize(self.parts.len(), 0);
        for part in std::mem::take(&mut self.core.later) {
            self.waiting.add(part);
        }
        self.settle_down();
        if !std::mem::take(&mut self.core.solver.exact) {
            // it did not get there, and would not the next time: wait for something new
            self.core.solver.leftover = false;
            self.core.later.clear();
            self.catch_up_at = Ns::MAX;
        }
    }

    /// The equations have no end either: the board goes on with the voltages as they are.
    fn give_up_voltages(&mut self) {
        self.core.report(Severity::Error, Kind::Power, &[], || "the voltages do not settle");
        self.core.solver.abandon();
        self.charge(500);
    }

    /// Voltages are final for this pass: switch chips on and off, then tell pins about new logic levels.
    fn deliver_moves(&mut self) {
        if self.moved.len() > 1 {
            // Clocks first: data that changes together with its clock is what the next clock takes, not this one.
            self.moved.sort_unstable_by_key(|net| (!self.core.nets[*net as usize].clocks, *net));
            self.moved.dedup();
        }
        // taken out, because telling somebody can lead back here
        let mut moved = std::mem::take(&mut self.moved);
        for net in &moved {
            if self.core.nets[*net as usize].left_alone {
                continue;
            }
            for index in self.core.supplied_by.range(*net) {
                self.update_power(self.core.supplied_by.at(index) as usize);
            }
        }
        for net in &moved {
            self.raise_levels(*net);
        }
        if self.moved.is_empty() {
            moved.clear();
            self.moved = moved; // keep the storage
        }
    }

    pub(crate) fn update_power(&mut self, index: usize) {
        let info = &self.core.part_info[index];
        let on = !info.loose && info.rails.iter().all(|rail| self.core.rail_ok(rail));
        if on == info.powered {
            return;
        }
        self.core.part_info[index].powered = on;
        self.core.part_info[index].lost |= !on;
        self.core.part_info[index].ran |= on;
        if on {
            self.core.lives(index);
        }
        self.reset_bits(index);
        if !on {
            for at in 0..self.core.part_info[index].pins.len() {
                let pin = self.core.part_info[index].pins[at];
                self.core.queue.push_back(Command::Release { pin });
            }
        }
        self.call(index, |part, ctx| part.on_power(ctx, on));
        if on {
            let draws = self.core.part_info[index].draws.iter().map(|(pin, amps)| Command::Load { pin: *pin, amps: *amps });
            self.core.queue.extend(draws);
        }
        if on && !self.core.clocks.is_empty() {
            self.tell_clocks(index);
        }
    }

    fn raise_levels(&mut self, net: u32) {
        if self.core.nets[net as usize].left_alone {
            return;
        }
        if self.core.trace.on {
            self.core.trace_net(net);
        }
        let way = self.core.way_of(net);
        if self.core.wires.grounds.is_none() {
            self.open_grounds();
        }
        let weak = self.core.wires.grounds.as_ref().is_some_and(|grounds| !grounds.is_empty());
        let mut edge = None;
        let volts = self.core.solver.volts[net as usize];
        let (low, high) = self.core.nets[net as usize].window;
        let mut suspect =
            volts < low || volts > high || !self.core.electrical_on.range(net).is_empty() || self.core.solver.is_fought_over(net);
        for index in self.core.solver.net_pins.range(net) {
            let id = self.core.solver.net_pins.at(index);
            let drive = &self.core.solver.drives[id as usize];
            let pin = &mut self.core.pins[id as usize];
            if pin.net != net {
                continue; // of a plug-in that is pulled out
            }
            suspect |= drive.siemens > 0.0 && ((drive.volts - volts) * drive.siemens).abs() > pin.amps_max.min(LOGIC_AMPS);
            let level = level_at(volts, pin.vil_max, pin.vih_min);
            if level == pin.last_level {
                if pin.late {
                    self.forget_late(PinId(id));
                }
                continue;
            }
            if (way != NONE || weak) && level != Level::Floating && pin.last_level != Level::Floating {
                edge = Some(level == Level::High);
                if way != NONE && self.raise_bent(way, PinId(id), level) {
                    continue;
                }
            }
            let pin = &mut self.core.pins[id as usize];
            pin.last_level = level;
            let (part, processor, on_bus, pin) = (pin.part, pin.processor, Core::on_bus(pin), PinId(id));
            if on_bus {
                self.bus_edge(pin, level);
            }
            if processor != NONE {
                self.core.events[processor as usize].push(PinEvent::Level { at: self.core.at, pin, level });
                self.count_heard(net);
            } else if self.core.part_info[part.0 as usize].powered {
                self.call(part.0 as usize, |part, ctx| part.on_level(ctx, pin, level));
            }
        }
        if let Some(up) = edge {
            if way != NONE {
                self.raise_neighbours(way, up);
            }
            if weak {
                self.count_bounce(net);
            }
        }
        if self.core.nets[net as usize].probed {
            self.core.sample(net);
        }
        if self.core.nets[net as usize].watched {
            self.raise_volts(net);
        }
        if suspect {
            self.core.suspect(net);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Waiting;

    #[test]
    fn everybody_who_waits_is_served_once_and_in_turn() {
        let mut waiting = Waiting::new(130);
        for part in [3, 64, 129, 3, 0] {
            waiting.add(part);
        }
        assert_eq!([(); 2].map(|()| waiting.next()), [Some(3), Some(64)]);
        waiting.add(3);
        waiting.add(65);
        let rest: Vec<usize> = std::iter::from_fn(|| waiting.next()).collect();
        assert_eq!(rest, [65, 129, 0, 3]);
        waiting.add(3);
        assert_eq!((waiting.next(), waiting.next()), (Some(3), None));
    }
}
