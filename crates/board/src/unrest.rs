//! Circuits that never come to rest, and why the board goes on all the same.
//!
//! An inverter whose output reaches its own input is a legal circuit. On the bench it oscillates, at a frequency that its delay sets,
//! or hangs in between; here gates have no delay, so each change brings about the next one at the same moment. Other circuits do
//! the same through their supplies, or through timers that are too short. All of it is stopped in the same way: what cannot
//! come to rest is found, reported once, and then left alone for some milliseconds at a time. Its changes are not passed on during that
//! time, while the rest of the board runs normally. So the work for a stretch of board time has a limit, whatever the circuit.
//! Only a callback of a model that never returns cannot be stopped from here.
use crate::clock::CLOCK_TIMERS;
use crate::state::{Command, show_volts};
use crate::{Fabric, Kind, Ns, PartId, PinId, Severity, Story};

/// Rounds of telling parts about new levels, and reactions of electrical parts, that follow from one change. A flight controller
/// takes a few hundred to power up.
const ROUNDS_MAX: u32 = 5000;
/// The culprits are those that still change in the last rounds.
const WATCHED: u32 = 200;
/// The same when something that was left alone gets its next chance.
const ROUNDS_AGAIN: u32 = 100;
const WATCHED_AGAIN: u32 = 50;
/// Settling within settling, from edges that are played while something else is carried out. Deeper than this it is a loop.
const DEPTH_MAX: u32 = 100;
/// Levels that processors may hear of at one moment, at first and once there is a circuit without rest on the board. An FPGA has at
/// most some hundred pins.
const HEARD_MAX: u32 = 20_000;
const HEARD_AGAIN: u32 = 2000;
/// It is left alone for this long, twice as long the next time, and so on up to the longest.
const REST: Ns = 1_000_000;
const REST_MAX: Ns = 16_000_000;
/// And longer if finding out again that it does not settle takes much work: on average no more than this for each millisecond.
const WORK_PER_MS: u64 = 20_000;
/// Timers that expire within `REST`: that many are a gigahertz, which nothing here does.
const TIMERS_MAX: u32 = 1_000_000;
/// The culprits are found among the next ones, and get this many per `REST` from then on.
const TIMERS_WATCHED: u32 = 10_000;
const TIMERS_AGAIN: u32 = 1000;

/// Goes with the parts and nets of a finding of this file.
const UNREST: &str = "unrest";

/// A net that changes again and again: how often, and between which voltages.
struct Swing {
    net: u32,
    count: u32,
    low: f64,
    high: f64,
}

/// Somebody whose timers never end: a part, or a clock by its token.
struct Racer {
    owner: (PartId, u32),
    /// How many of its timers there were among `TIMERS_WATCHED`.
    count: u32,
    /// Its timers wait until then.
    until: Ns,
    left: u32,
}

#[derive(Default)]
pub(crate) struct Unrest {
    pub depth: u32,
    rounds: u32,
    /// Fewer rounds are allowed for something that is known.
    again: bool,
    /// Time of what the rounds follow from: edges that are played come one after the other, although all at once.
    at: Ns,
    /// Levels that processors have heard of at one moment.
    heard: u32,
    heard_at: Ns,
    swings: Vec<Swing>,
    busy: Vec<u32>,
    /// Nets and electrical parts that are left alone now.
    nets: Vec<u32>,
    parts: Vec<u32>,
    pub until: Option<Ns>,
    rest: Ns,
    /// Nets that a finding tells of.
    pub told: Vec<u32>,
    window: Ns,
    timers: u32,
    racers: Vec<Racer>,
    seen: Vec<((PartId, u32), u32)>,
    /// All rounds and timers since the start, as a measure of work.
    pub work: u64,
}

impl Fabric {
    /// How much work the board has made so far, in rounds of telling parts about changes. For tests: it must have a limit for each
    /// stretch of board time, whatever the circuit.
    pub fn work(&self) -> u64 {
        self.unrest.work + self.core.solver.work
    }
    /// What just happened took as much work as this many rounds.
    pub(crate) fn charge(&mut self, rounds: u32) {
        self.unrest.rounds = self.unrest.rounds.saturating_add(rounds);
    }

    /// A change begins to be carried out, perhaps while another one is.
    pub(crate) fn begin_rounds(&mut self) {
        self.unrest.depth += 1;
        if self.unrest.depth == 1 {
            self.unrest.rounds = 0;
        }
        if self.unrest.depth > DEPTH_MAX {
            self.unrest.rounds = self.unrest.rounds.max(ROUNDS_MAX - WATCHED);
        }
    }
    pub(crate) fn end_rounds(&mut self) {
        self.unrest.depth -= 1;
    }
    /// One more round of the same change. `part` is an electrical part that is about to react; without one it is the parts on the
    /// nets in `moved` that hear of them.
    pub(crate) fn count_round(&mut self, part: Option<usize>) {
        self.unrest.work += 1;
        if part.is_none() && self.unrest.at != self.core.at {
            (self.unrest.at, self.unrest.rounds) = (self.core.at, 0);
        }
        self.unrest.rounds += 1;
        let (limit, watched) = if self.unrest.again { (ROUNDS_AGAIN, WATCHED_AGAIN) } else { (ROUNDS_MAX, WATCHED) };
        if self.unrest.rounds > limit - watched {
            self.watch_round(part, limit);
        }
    }
    /// A processor hears of a level. An FPGA answers at the same moment, which can go on forever too: each answer is a change of its
    /// own from outside.
    #[inline]
    pub(crate) fn count_heard(&mut self, net: u32) {
        if self.unrest.heard_at != self.core.at {
            (self.unrest.heard_at, self.unrest.heard) = (self.core.at, 0);
        }
        self.unrest.heard += 1;
        if self.unrest.heard > HEARD_AGAIN - WATCHED_AGAIN {
            self.watch_heard(net);
        }
    }
    #[cold]
    fn watch_heard(&mut self, net: u32) {
        let limit = if self.unrest.told.is_empty() { HEARD_MAX } else { HEARD_AGAIN };
        if self.unrest.heard <= limit - WATCHED_AGAIN {
            return;
        }
        self.watch_net(net);
        if self.unrest.heard > limit {
            self.leave_alone();
            self.unrest.heard = 0;
        }
    }
    fn watch_net(&mut self, net: u32) {
        let volts = self.core.net_volts(net).unwrap_or(0.0);
        match self.unrest.swings.iter_mut().find(|swing| swing.net == net) {
            Some(swing) => (swing.low, swing.high, swing.count) = (swing.low.min(volts), swing.high.max(volts), swing.count + 1),
            None => self.unrest.swings.push(Swing { net, count: 1, low: volts, high: volts }),
        }
    }
    #[cold]
    fn watch_round(&mut self, part: Option<usize>, limit: u32) {
        match part {
            Some(part) if !self.unrest.busy.contains(&(part as u32)) => self.unrest.busy.push(part as u32),
            Some(_) => {}
            None => {
                for at in 0..self.moved.len() {
                    self.watch_net(self.moved[at]);
                }
            }
        }
        if self.unrest.rounds > limit {
            self.leave_alone();
            self.unrest.rounds = 0;
        }
    }

    /// Parts send something to each other again and again without any time passing.
    #[cold]
    pub(crate) fn drop_queue(&mut self, last: &Command) {
        self.unrest.work += u64::from(ROUNDS_MAX);
        self.core.queue.clear();
        let pin = match last {
            Command::Serial { pin, .. } | Command::Wave { pin, .. } | Command::Clock { pin, .. } | Command::Sound { pin, .. } => {
                Some(pin)
            }
            _ => None,
        };
        let name = pin.map_or_else(String::new, |pin| self.core.reference(*pin).to_owned());
        self.core.report(
            Severity::Error,
            Kind::Signal,
            &[&name, UNREST],
            || "parts answer each other without end, and are stopped",
        );
    }

    /// Whatever has kept changing in the last rounds is left alone for a while.
    fn leave_alone(&mut self) {
        let (mut swings, busy) = (std::mem::take(&mut self.unrest.swings), std::mem::take(&mut self.unrest.busy));
        // a rail that wiggles by millivolts only follows
        let widest = swings.iter().map(|swing| swing.high - swing.low).fold(0.0, f64::max);
        // in a long ring each net has had only one turn while somebody was watching
        let turns = swings.iter().map(|swing| swing.count).max().unwrap_or(0).min(2);
        swings.retain(|swing| swing.count >= turns && swing.high - swing.low >= widest / 10.0);
        swings.sort_unstable_by_key(|swing| swing.net);
        if swings.is_empty() && busy.is_empty() {
            self.core.queue.clear(); // nobody to blame, so all of it ends here
            self.core.solver.abandon();
            self.moved.clear();
            return;
        }
        if swings.is_empty() {
            self.tell_of_busy(&busy);
        } else if swings.iter().any(|swing| !self.unrest.told.contains(&swing.net)) {
            self.tell_of_swings(&swings);
            self.unrest.told.extend(swings.iter().map(|swing| swing.net));
        }
        for swing in &swings {
            self.core.nets[swing.net as usize].left_alone = true;
            self.unrest.nets.push(swing.net);
        }
        // With nets that swing, the parts only follow them. Without, they are what keeps going.
        if swings.is_empty() {
            self.unrest.parts.extend(&busy);
        }
        if self.unrest.until.is_none() {
            // the first of them all, since the last wake
            let rest = if self.unrest.again { (2 * self.unrest.rest).min(REST_MAX) } else { REST };
            (self.unrest.rest, self.unrest.until) = (rest, Some(self.core.now + rest));
            self.wake_at = self.wake_at.min(self.core.now + rest);
        }
    }
    fn tell_of_busy(&mut self, busy: &[u32]) {
        let names: Vec<String> = busy.iter().map(|p| self.core.part_info[*p as usize].reference.clone()).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).chain([UNREST]).collect();
        self.core.report(Severity::Error, Kind::Power, &refs, || {
            format!("the supplies do not settle: {} keep switching each other on and off", names.join(", "))
        });
    }
    fn tell_of_swings(&mut self, swings: &[Swing]) {
        const SHOWN: usize = 4;
        let core = &self.core;
        let nets: Vec<String> = swings.iter().take(SHOWN).map(|swing| core.net_name(swing.net).to_owned()).collect();
        let drives = |pin: &u32| core.solver.drives[*pin as usize].siemens > 0.0;
        let pins = swings.iter().flat_map(|swing| core.solver.net_pins.of(swing.net)).filter(|pin| drives(pin));
        let mut parts: Vec<String> = pins.map(|pin| core.reference(PinId(*pin)).to_owned()).collect();
        parts.sort_unstable();
        parts.dedup();
        parts.truncate(SHOWN);
        // a rail among them says more than the signals that follow it
        let is_supply = swings.iter().any(|swing| !core.supplied_by.of(swing.net).is_empty());
        let refs: Vec<&str> = parts.iter().chain(&nets).map(String::as_str).chain([UNREST]).collect();
        let kind = if is_supply { Kind::Power } else { Kind::Level };
        self.core.report(Severity::Error, kind, &refs, || {
            let more = if swings.len() > SHOWN { " and others" } else { "" };
            let sentence = if swings.len() == 1 { "goes up and down" } else { "go up and down" };
            let mut story =
                Story::new(format!("{}{more} {sentence} without end: every change brings about the next one", nets.join(", ")));
            for (net, swing) in nets.iter().zip(swings) {
                story = story.shows(net.clone(), format!("{} to {}", show_volts(Some(swing.low)), show_volts(Some(swing.high))));
            }
            story
        });
    }

    /// The electrical part is left alone now.
    pub(crate) fn is_resting(&self, part: usize) -> bool {
        self.unrest.parts.contains(&(part as u32))
    }
    /// What was left alone gets its next chance: it hears of the voltages as they are by now.
    pub(crate) fn wake(&mut self) {
        self.unrest.until = None;
        for net in std::mem::take(&mut self.unrest.nets) {
            self.core.nets[net as usize].left_alone = false;
            self.moved.push(net);
            for part in self.core.electrical_on.of(net) {
                self.waiting.add(*part);
            }
        }
        for part in std::mem::take(&mut self.unrest.parts) {
            self.waiting.add(part);
        }
        let before = self.work();
        self.unrest.again = true;
        self.settle_down();
        self.unrest.again = false;
        if let Some(until) = self.unrest.until {
            let dear = (self.work() - before) / WORK_PER_MS * 1_000_000;
            self.unrest.until = Some(until.max(self.core.now + dear));
        }
    }

    /// An edge of a clock, of which there can be several to a timer.
    pub(crate) fn count_edge(&mut self) {
        self.unrest.work += 1;
        self.unrest.timers += 1;
    }
    /// Counts a timer that has expired. True if it has to wait, because its owner never stops.
    pub(crate) fn hold_back(&mut self, owner: PartId, token: u32) -> bool {
        self.unrest.work += 1;
        if self.core.now >= self.unrest.window {
            self.unrest.window = self.core.now + REST;
            self.unrest.timers = 0;
            self.unrest.seen.clear();
        }
        self.unrest.timers += 1;
        (self.unrest.timers > TIMERS_MAX || !self.unrest.racers.is_empty()) && self.judge_timer(owner, token)
    }
    #[cold]
    fn judge_timer(&mut self, part: PartId, token: u32) -> bool {
        let owner = (part, if part == CLOCK_TIMERS { token } else { 0 });
        let now = self.core.now;
        if let Some(at) = self.unrest.racers.iter().position(|racer| racer.owner == owner) {
            let racer = &mut self.unrest.racers[at];
            if now < racer.until {
                let until = racer.until;
                self.core.schedule(until, part, token);
                return true;
            }
            if now >= racer.until + REST {
                self.unrest.racers.remove(at); // it has calmed down
                return false;
            }
            if racer.left == 0 {
                (racer.left, racer.until) = (TIMERS_AGAIN, now + REST);
                let count = racer.count;
                self.tell_of_racer(owner, count);
                self.core.schedule(now + REST, part, token);
                return true;
            }
            if racer.left == TIMERS_AGAIN && part == CLOCK_TIMERS {
                self.core.skip_edges(token);
            }
            racer.left -= 1;
            return false;
        }
        if self.unrest.timers <= TIMERS_MAX {
            return false;
        }
        match self.unrest.seen.iter_mut().find(|(other, _)| *other == owner) {
            Some((_, count)) => *count += 1,
            None => self.unrest.seen.push((owner, 1)),
        }
        if self.unrest.timers > TIMERS_MAX + TIMERS_WATCHED {
            for (owner, count) in std::mem::take(&mut self.unrest.seen) {
                if count > TIMERS_WATCHED / 20 {
                    self.tell_of_racer(owner, count);
                    self.unrest.racers.push(Racer { owner, count, until: now + REST, left: TIMERS_AGAIN });
                }
            }
            self.unrest.timers = 0;
        }
        false
    }
    fn tell_of_racer(&mut self, (part, token): (PartId, u32), count: u32) {
        let sender = if part == CLOCK_TIMERS { self.core.clock_sender(token) } else { None };
        let name = match sender {
            Some(pin) => self.core.net_name(self.core.net(pin)).to_owned(),
            None => self.core.part_info.get(part.0 as usize).map_or_else(String::new, |info| info.reference.clone()),
        };
        let share = f64::from(count) / f64::from(TIMERS_WATCHED) * f64::from(TIMERS_MAX) / (REST as f64 / 1e9);
        self.core.report(Severity::Error, Kind::Level, &[&name, UNREST], || {
            Story::new(format!("{name} changes faster than anything on a board can, and is only followed now and then"))
                .shows("changes in a second, at least", format!("{share:.0}"))
        });
    }
}
