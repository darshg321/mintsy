//! Clock edges one by one: when they are due, and how they get to the evaluator.
//!
//! All edge times are exact fractions of a second rounded down to nanoseconds, so that clocks keep their ratio for hours.
use crate::engine::Engine;
use crate::model::Model;
use crate::waves::{Progress, Tick, Waves};
use board::{Clock, Ns};

const SECOND: u64 = 1_000_000_000;

/// Hertz as a fraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    pub hertz: u64,
    pub divider: u64,
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl Rate {
    pub fn new(hertz: u64, divider: u64) -> Self {
        let common = gcd(hertz, divider).max(1);
        Self { hertz: hertz / common, divider: (divider / common).max(1) }
    }
    pub fn hz(self) -> f64 {
        self.hertz as f64 / self.divider as f64
    }
    #[must_use]
    pub fn times(self, multiplier: u64, divider: u64) -> Self {
        Self::new(self.hertz.saturating_mul(multiplier), self.divider.saturating_mul(divider))
    }
}

/// A clock that runs: its edges by number, from `start` on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Beat {
    pub start: Ns,
    /// The first edge goes up.
    pub rising: bool,
    pub rate: Rate,
}

impl Beat {
    pub fn of(clock: Clock) -> Self {
        Self { start: clock.start, rising: clock.rising, rate: Rate::new(u64::from(clock.hertz), u64::from(clock.divider)) }
    }
    /// Half a period as a fraction of nanoseconds.
    fn half(&self) -> (u128, u128) {
        (u128::from(self.rate.divider) * u128::from(SECOND), 2 * u128::from(self.rate.hertz.max(1)))
    }
    pub fn edge(&self, index: u64) -> Ns {
        let (ns, parts) = self.half();
        self.start.saturating_add(Ns::try_from(u128::from(index) * ns / parts).unwrap_or(Ns::MAX))
    }
    /// How many edges there are before `time`, that one excluded.
    pub fn edges_before(&self, time: Ns) -> u64 {
        let Some(offset) = time.checked_sub(self.start).filter(|o| *o > 0) else { return 0 };
        let (ns, parts) = self.half();
        (u128::from(offset) * parts).div_ceil(ns) as u64
    }
    /// The first rising edge at or after `time`.
    pub fn rising_from(&self, time: Ns) -> Ns {
        let index = self.edges_before(time);
        self.edge(index + u64::from(index.is_multiple_of(2) != self.rising))
    }
}

/// Goes through the edges of a beat without a division per edge.
#[derive(Debug, Clone, Copy)]
pub struct Walker {
    beat: Beat,
    /// Time and number of the next edge.
    pub next: Ns,
    index: u64,
    /// The fraction of a nanosecond that `next` left out, in units of 1 / `parts`.
    rest: u64,
    step: Ns,
    step_rest: u64,
    parts: u64,
    /// Edges per step: 2 when nobody needs the falling ones.
    stride: u64,
}

impl Walker {
    pub fn new(beat: Beat, from: Ns, rising_only: bool) -> Self {
        let mut index = beat.edges_before(from);
        if rising_only && index.is_multiple_of(2) != beat.rising {
            index += 1;
        }
        let stride = 1 + u64::from(rising_only);
        let (ns, parts) = beat.half();
        let step = ns * u128::from(stride);
        Self {
            beat,
            next: beat.edge(index),
            index,
            rest: (u128::from(index) * ns % parts) as u64,
            step: (step / parts) as Ns,
            step_rest: (step % parts) as u64,
            parts: parts as u64,
            stride,
        }
    }
    /// Do its edges go up and down in turn, or only up?
    pub(crate) fn is_double(&self) -> bool {
        self.stride == 1
    }
    pub fn goes_up(&self) -> bool {
        self.index.is_multiple_of(2) == self.beat.rising
    }
    /// Leaves out the edges up to `last`.
    fn leave_out(&mut self, last: Ns) {
        if self.step_rest == 0 && self.next <= last {
            let count = (last - self.next) / self.step.max(1) + 1;
            self.next += count * self.step;
            self.index += count * self.stride;
        }
        while self.next <= last {
            self.advance();
        }
    }
    /// Goes through the edges up to `last`, as many as there is room for in `times`, and returns how many.
    pub(crate) fn fill(&mut self, times: &mut [Ns], last: Ns) -> usize {
        if self.step_rest != 0 {
            let mut count = 0;
            for time in times {
                if self.next > last {
                    break;
                }
                *time = self.next;
                count += 1;
                self.advance();
            }
            return count;
        }
        // whole nanoseconds from one to the next
        let left = last.checked_sub(self.next).map_or(0, |left| left / self.step.max(1) + 1);
        let count = left.min(times.len() as u64) as usize;
        for (index, time) in times[..count].iter_mut().enumerate() {
            *time = self.next + index as Ns * self.step;
        }
        self.next += count as Ns * self.step;
        self.index += count as u64 * self.stride;
        count
    }
    #[inline]
    pub fn advance(&mut self) {
        self.index += self.stride;
        self.next += self.step;
        self.rest += self.step_rest;
        if self.rest >= self.parts {
            self.rest -= self.parts;
            self.next += 1;
        }
    }
}

/// An input of the evaluator that may be clocked.
struct Source {
    input: usize,
    /// Nobody hears its falling edges.
    rising_only: bool,
    beat: Option<Beat>,
    walker: Option<Walker>,
    /// Its clock started at this time, so an edge at that very moment still counts.
    fresh: Option<Ns>,
    /// It has edges in the block that the evaluator is going through.
    is_planned: bool,
    /// Edges have gone by since it began or since `follow`, for `levels`.
    has_moved: bool,
}

impl Source {
    /// Its next edge is the first one that is not over.
    fn restart(&mut self, past: Ns) {
        if let Some(walker) = &mut self.walker {
            let before = walker.index;
            // an edge at the very moment at which a clock started still counts
            let counts = self.fresh == Some(past) && walker.next <= past;
            *walker = Walker::new(walker.beat, if counts { past } else { past + 1 }, self.rising_only);
            self.has_moved |= walker.index != before;
        }
    }
    /// Edges that nobody waited for have gone by.
    fn catch_up<M: Model>(&mut self, waves: &mut Waves<M>, past: Ns) {
        let Some(walker) = &mut self.walker else { return };
        if walker.next < past || walker.next == past && self.fresh != Some(past) {
            *walker = Walker::new(walker.beat, past + 1, self.rising_only);
            if !self.rising_only {
                waves.skip_to(self.input, !walker.goes_up());
            }
        }
    }
}

pub struct Sources {
    list: Vec<Source>,
    /// Everything up to and including this time is over.
    past: Ns,
    /// Kept to avoid allocating.
    ticks: Vec<Tick>,
    left_out: Vec<u32>,
    heads: Vec<(usize, Walker)>,
    batch: Vec<(usize, bool, bool)>,
    /// Another one whenever a clock came or went.
    pub(crate) version: u64,
}

impl Sources {
    /// Inputs, and whether nobody hears their falling edges.
    pub fn new(inputs: impl Iterator<Item = (usize, bool)>) -> Self {
        let source = |(input, rising_only)| Source {
            input,
            rising_only,
            beat: None,
            walker: None,
            fresh: None,
            is_planned: false,
            has_moved: false,
        };
        Self {
            list: inputs.map(source).collect(),
            past: 0,
            ticks: Vec::new(),
            left_out: Vec::new(),
            heads: Vec::new(),
            batch: Vec::new(),
            version: 0,
        }
    }
    pub fn beat(&self, input: usize) -> Option<Beat> {
        self.list.iter().find(|source| source.input == input)?.beat
    }
    /// A clock comes to an input, or goes away. `is_heard`: its edges matter to the circuit.
    pub fn set(&mut self, input: usize, beat: Option<Beat>, now: Ns, is_heard: bool) {
        self.version += 1;
        for source in self.list.iter_mut().filter(|source| source.input == input) {
            source.beat = beat;
            source.walker = beat.filter(|_| is_heard).map(|beat| Walker::new(beat, now, source.rising_only));
            source.fresh = Some(now);
            (source.is_planned, source.has_moved) = (false, false);
        }
    }

    // ---- many edges at a time ------------------------------------------------------------------------------
    /// Runs until `until` or the first change of a watched wire, and returns that time.
    #[inline]
    pub fn run_waves<M: Model>(&mut self, waves: &mut Waves<M>, until: Ns) -> Ns {
        loop {
            match waves.advance(until) {
                Progress::Changed(time) => {
                    self.past = self.past.max(time);
                    return time;
                }
                Progress::Waiting => break,
                Progress::Exhausted => {
                    if !self.plan(waves) {
                        break;
                    }
                }
            }
        }
        self.past = self.past.max(until);
        until
    }

    /// Stops at the present moment, because a clock is going to change: the evaluator drops what it computed in advance, and
    /// every clock wire has its true level.
    pub fn halt<M: Model>(&mut self, waves: &mut Waves<M>) {
        self.forget_block(waves);
        for source in &mut self.list {
            source.catch_up(waves, self.past);
        }
    }

    /// The evaluator drops what it computed in advance, and the clocks go back to where it really is.
    fn forget_block<M: Model>(&mut self, waves: &mut Waves<M>) {
        waves.finish();
        let last = waves.take_last_step();
        // the clocks that were left out have to go on from here, not from the last call of `run_waves`
        self.past = self.past.max(last.unwrap_or(0));
        for source in &mut self.list {
            let was_planned = std::mem::take(&mut source.is_planned);
            let (Some(walker), Some(last)) = (&mut source.walker, last) else { continue };
            if was_planned {
                walker.leave_out(last);
            }
        }
    }

    /// Gives the evaluator its next edges. False when no clock would do anything.
    fn plan<M: Model>(&mut self, waves: &mut Waves<M>) -> bool {
        self.plan_ahead(waves, Ns::MAX, false, |_| {}).is_some()
    }
    /// The same for an evaluator that listens to others, up to the time until which those are known. `is_moved`: what they say is new,
    /// so no clock can be left out. `lay` gives the evaluator their waves once it has its steps. Returns the time of the last step.
    pub(crate) fn plan_ahead<M: Model>(
        &mut self,
        waves: &mut Waves<M>,
        known: Ns,
        is_moved: bool,
        lay: impl FnOnce(&mut Waves<M>),
    ) -> Option<Ns> {
        self.forget_block(waves);
        self.left_out.clear();
        self.heads.clear();
        for source in &mut self.list {
            if source.walker.is_none() {
                continue;
            }
            if !is_moved && !waves.is_waiting(source.input) {
                self.left_out.push(source.input as u32);
                continue;
            }
            source.catch_up(waves, self.past);
            source.is_planned = true;
            self.heads.extend(source.walker.map(|walker| (source.input, walker)));
        }
        self.ticks.clear();
        let mut steps = 0;
        // one clock alone, as it is with most designs
        if let [(input, walker)] = &mut self.heads[..]
            && waves.can_lay_one(*input, walker)
        {
            if !waves.lay_one(*input, walker, known) {
                return None;
            }
            lay(waves);
            waves.compute(&self.left_out);
            return waves.last_time();
        }
        while let Some(time) = self.heads.iter().map(|(_, walker)| walker.next).min() {
            if steps == waves.length() || time > known {
                break;
            }
            steps += 1;
            for (input, walker) in self.heads.iter_mut().filter(|(_, walker)| walker.next == time) {
                self.ticks.push(Tick { time, input: *input as u32, up: walker.goes_up() });
                walker.advance();
            }
        }
        if steps == 0 {
            return None;
        }
        waves.lay(&self.ticks);
        lay(waves);
        waves.compute(&self.left_out);
        waves.last_time()
    }

    // ---- several of them together, see `fleet` ----------------------------------------------------------------
    /// Everything up to and including this time is over.
    pub(crate) fn pass(&mut self, now: Ns) {
        self.past = self.past.max(now);
    }
    pub(crate) fn past(&self) -> Ns {
        self.past
    }
    /// Others have gone through the edges up to now.
    pub(crate) fn start_over(&mut self) {
        for source in &mut self.list {
            source.is_planned = false;
            source.restart(self.past);
        }
    }
    /// The members of a fleet begin with the levels of all.
    pub(crate) fn settle(&mut self) {
        self.list.iter_mut().for_each(|source| source.has_moved = false);
    }
    /// The inputs of which both edges count and whose edges have gone by, and their levels now.
    pub(crate) fn levels(&self) -> impl Iterator<Item = (usize, bool)> {
        self.list
            .iter()
            .filter(|source| !source.rising_only && source.has_moved)
            .filter_map(|source| source.walker.map(|walker| (source.input, !walker.goes_up())))
    }
    /// Takes over clocks that have changed from the list of all, or all of them. `past` is that of the other one.
    pub(crate) fn follow(&mut self, all: &Self, is_new: bool) {
        self.past = all.past;
        for source in &mut self.list {
            let Some(other) = all.list.iter().find(|other| other.input == source.input) else { continue };
            let is_heard = other.walker.is_some();
            if !is_new && source.beat == other.beat && source.walker.is_some() == is_heard && source.fresh == other.fresh {
                continue;
            }
            (source.beat, source.fresh, source.walker, source.is_planned) = (other.beat, other.fresh, other.walker, false);
            source.restart(self.past);
        }
    }
    /// Whether the falling edges of a clock count, even if nobody needs them.
    pub(crate) fn count_falling(&mut self, input: usize, counts: bool) {
        for source in self.list.iter_mut().filter(|source| source.input == input) {
            source.rising_only = !counts;
            source.restart(self.past);
        }
    }

    // ---- one edge at a time --------------------------------------------------------------------------------
    /// The same with the other evaluator, but no more than `most` edges. Also returns how many there were.
    pub fn run_events<M: Model>(&mut self, engine: &mut Engine<M>, until: Ns, most: u64) -> (Ns, u64) {
        let mut edges = 0;
        loop {
            let next = self.list.iter().filter_map(|source| source.walker.map(|walker| walker.next)).min();
            let Some(time) = next.filter(|time| *time <= until) else {
                self.past = self.past.max(until);
                return (until, edges);
            };
            // a clock that does nothing now does nothing before something else moves
            let busy = self.list.iter().filter(|source| !engine.is_idle(source.input));
            let busy = busy.filter_map(|source| source.walker.map(|walker| walker.next)).min().unwrap_or(Ns::MAX);
            if busy > time {
                let end = busy.min(until.saturating_add(1));
                for source in &mut self.list {
                    let is_idle = engine.is_idle(source.input);
                    let Some(walker) = source.walker.as_mut().filter(|walker| is_idle && walker.next < end) else { continue };
                    *walker = Walker::new(walker.beat, end, source.rising_only);
                    if !source.rising_only {
                        engine.set(source.input, !walker.goes_up());
                    }
                }
                continue;
            }
            self.batch.clear();
            for source in &mut self.list {
                if let Some(walker) = source.walker.as_mut().filter(|walker| walker.next == time) {
                    self.batch.push((source.input, walker.goes_up(), source.rising_only));
                    walker.advance();
                }
            }
            engine.tick(&self.batch);
            if engine.streams.clock.is_some_and(|clock| self.batch.iter().any(|edge| edge.0 == clock)) {
                let mut streams = std::mem::take(&mut engine.streams);
                streams.begin(time);
                for index in 0..streams.wires.len() {
                    let level = engine.watched(streams.wires[index] as usize);
                    streams.push(index, u64::from(level), 1, 0);
                }
                streams.count += 1;
                engine.streams = streams;
            }
            edges += 1;
            if engine.has_changed() || edges >= most {
                self.past = self.past.max(time);
                return (time, edges);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beat(hertz: u64, divider: u64) -> Beat {
        Beat { start: 1_234, rising: true, rate: Rate::new(hertz, divider) }
    }

    /// 25.125 MHz has a period of 39.8 ns: after a million periods the walk must still be on the exact time.
    #[test]
    fn many_edges_at_once_are_the_same_as_one_after_the_other() {
        // 40 ns, 4 ns and 39.7 ns, both edges and only the rising ones
        for (hertz, divider) in [(25_000_000, 1), (250_000_000, 1), (25_175_000, 1), (1_000_000_000, 7)] {
            for (rising, rising_only) in [(true, true), (true, false), (false, true), (false, false)] {
                let beat = Beat { start: 1_003, rising, rate: Rate::new(hertz, divider) };
                let mut slow = Walker::new(beat, 5_000, rising_only);
                let (mut fast, mut gone) = (slow, slow);
                for (room, last) in [(255, 9_000), (10, 20_000), (255, Ns::MAX), (3, 5_000)] {
                    let mut times = vec![0; room];
                    let count = fast.fill(&mut times, last);
                    for time in &times[..count] {
                        assert_eq!((slow.next, slow.goes_up()), (*time, if rising_only { true } else { slow.goes_up() }));
                        slow.advance();
                    }
                    assert!(count == room || slow.next > last, "{count} of {room}");
                    assert_eq!((fast.next, fast.goes_up(), fast.rest), (slow.next, slow.goes_up(), slow.rest));
                    if count > 0 {
                        gone.leave_out(times[count - 1]);
                    }
                    assert_eq!((gone.next, gone.goes_up(), gone.rest), (slow.next, slow.goes_up(), slow.rest));
                }
            }
        }
    }
    #[test]
    fn walking_never_drifts() {
        for (hertz, divider) in [(48_000_000, 1), (25_125_000, 1), (10_000, 1), (12_000_000 * 67, 8 * 4), (1_000_000_007, 13)] {
            let beat = beat(hertz, divider);
            for rising_only in [false, true] {
                let mut walker = Walker::new(beat, 0, rising_only);
                for _ in 0..1_000_000 {
                    walker.advance();
                }
                let edges = 1_000_000 * (1 + u128::from(rising_only));
                let exact = 1_234 + edges * u128::from(divider) * 1_000_000_000 / (2 * u128::from(hertz));
                assert_eq!(u128::from(walker.next), exact, "{hertz}/{divider}, rising only: {rising_only}");
                // starting in the middle comes to the same place
                let late = Walker::new(beat, walker.next, rising_only);
                assert_eq!((late.next, late.index, late.rest), (walker.next, walker.index, walker.rest));
            }
        }
    }

    #[test]
    fn rising_edges_are_found_for_both_polarities() {
        // 10 MHz: edges every 50 ns
        for (rising, expected) in [(true, [1_234, 1_334, 1_334, 1_334]), (false, [1_284, 1_284, 1_284, 1_384])] {
            let beat = Beat { rising, ..beat(10_000_000, 1) };
            assert_eq!([1_234, 1_235, 1_284, 1_334].map(|time| beat.rising_from(time)), expected);
            assert_eq!(beat.edges_before(1_234), 0);
            assert_eq!(beat.edges_before(1_235), 1);
            assert_eq!(beat.edges_before(1_284), 1);
        }
    }
}
