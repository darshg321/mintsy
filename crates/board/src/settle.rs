//! From one change to a quiet board: queued actions, voltages, the parts that react to them, and then the levels that chips see.
use crate::fabric::{Fabric, LOGIC_AMPS};
use crate::solver::NONE;
use crate::state::{Command, Core, level_at};
use crate::{Kind, Ns, PinEvent, PinId, Severity};

/// Small changes of current are at most this old. A multimeter shows a few values in a second.
const CATCH_UP_NS: Ns = 10_000_000;

/// Electrical parts that have yet to react to a voltage change, served in turn.
#[derive(Default)]
pub(crate) struct Waiting {
    flags: Vec<bool>,
    count: usize,
    last: usize,
}

impl Waiting {
    pub fn new(parts: usize) -> Self {
        Self { flags: vec![false; parts], ..Self::default() }
    }
    pub fn add(&mut self, part: u32) {
        if !std::mem::replace(&mut self.flags[part as usize], true) {
            self.count += 1;
        }
    }
    /// The next one after the last served, so that nobody starves.
    fn next(&mut self) -> Option<usize> {
        if self.count == 0 {
            return None;
        }
        loop {
            self.last = (self.last + 1) % self.flags.len();
            if self.flags[self.last] {
                break;
            }
        }
        self.flags[self.last] = false;
        self.count -= 1;
        Some(self.last)
    }
}

/// Reactions of electrical parts before giving up. A flight controller takes a few hundred to power up.
const PASSES_MAX: u32 = 5000;
/// Reactions to small changes before leaving it at that.
const PASSES_EXACT: u32 = 2000;
/// The parts named as the culprits are those still busy in the last passes.
const PASSES_WATCHED: u32 = 200;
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

    /// Carry out queued actions, solve voltages and deliver level changes until the board is quiet.
    pub(crate) fn settle(&mut self) {
        if !(self.core.queue.is_empty() && !self.core.solver.needs_solving() && self.core.suspects.is_empty()) {
            self.settle_down();
        }
    }
    fn settle_down(&mut self) {
        let mut passes = 0;
        let mut restless: Vec<u32> = Vec::new();
        loop {
            while let Some(command) = self.core.queue.pop_front() {
                self.execute(command);
            }
            if self.core.solver.needs_solving() {
                if !self.core.solver.solve() {
                    if std::mem::take(&mut self.core.solver.exact) {
                        continue;
                    }
                    self.give_up(&[]);
                    return;
                }
                while let Some(net) = self.core.solver.next_changed() {
                    self.moved.push(net);
                    for part in self.core.electrical_on.of(net) {
                        self.waiting.add(*part);
                    }
                }
            }
            // One at a time, with the voltages brought up to date in between: a diode and a regulator that react to
            // the same outdated voltage would chase each other forever.
            if let Some(part) = self.waiting.next() {
                self.call(part, |part, ctx| part.settle(ctx));
                passes += 1;
                if passes > PASSES_EXACT && std::mem::take(&mut self.core.solver.exact) {
                    passes = 0;
                }
                if passes > PASSES_MAX - PASSES_WATCHED && !self.core.queue.is_empty() && !restless.contains(&(part as u32)) {
                    restless.push(part as u32);
                }
                if passes > PASSES_MAX {
                    self.give_up(&restless);
                    return;
                }
                continue;
            }
            // only now: chips must not see half-settled voltages
            if self.moved.is_empty() {
                break;
            }
            self.deliver_moves();
        }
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

    fn give_up(&mut self, restless: &[u32]) {
        let names: Vec<String> = restless.iter().map(|p| self.core.part_info[*p as usize].reference.clone()).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        self.core.report(Severity::Error, Kind::Power, &refs, || {
            if names.is_empty() {
                "the voltages do not settle".to_owned()
            } else {
                format!("the supplies do not settle: {} keep switching each other on and off", names.join(", "))
            }
        });
        self.core.queue.clear();
        self.core.solver.abandon();
        while self.waiting.next().is_some() {}
        self.moved.clear();
        self.core.suspects.clear();
    }

    /// Voltages are final for this pass: switch chips on and off, then tell pins about new logic levels.
    fn deliver_moves(&mut self) {
        if self.moved.len() > 1 {
            // Clocks first: data that changes together with its clock is what the next clock takes, not this one.
            self.moved.sort_unstable_by_key(|net| (!self.core.nets[*net as usize].clocks, *net));
            self.moved.dedup();
        }
        for at in 0..self.moved.len() {
            for index in self.core.supplied_by.range(self.moved[at]) {
                self.update_power(self.core.supplied_by.at(index) as usize);
            }
        }
        for at in 0..self.moved.len() {
            self.raise_levels(self.moved[at]);
        }
        self.moved.clear();
    }

    pub(crate) fn update_power(&mut self, index: usize) {
        let info = &self.core.part_info[index];
        let on = info.rails.iter().all(|rail| self.core.rail_ok(rail));
        if on == info.powered {
            return;
        }
        self.core.part_info[index].powered = on;
        self.core.part_info[index].lost |= !on;
        self.core.part_info[index].ran |= on;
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
        if self.core.trace.on {
            self.core.trace_net(net);
        }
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
                continue;
            }
            pin.last_level = level;
            let (part, processor, on_bus, pin) = (pin.part, pin.processor, Core::on_bus(pin), PinId(id));
            if on_bus {
                self.bus_edge(pin, level);
            }
            if processor != NONE {
                self.core.events[processor as usize].push(PinEvent::Level { at: self.core.at, pin, level });
            } else if self.core.part_info[part.0 as usize].powered {
                self.call(part.0 as usize, |part, ctx| part.on_level(ctx, pin, level));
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
