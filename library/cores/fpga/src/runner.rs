//! Runs a circuit with whichever of the two evaluators suits the moment.
//!
//! `waves` computes hundreds of clock steps ahead, which is fast as long as nobody moves an input. `engine` goes from event to
//! event, which is fast when little happens at a time, for example while characters or bits come in. Both are exact and are
//! made from the same circuit, so at any settled moment one can go on where the other has stopped.
use crate::edges::Sources;
use crate::engine::Engine;
use crate::fleet::Fleet;
use crate::model::Model;
use crate::streams::Streams;
use board::Ns;

/// Clock edges without a change of an input after which it is worth to look ahead. More, up to the second number, for a
/// circuit where that has turned out to be of little use, because it makes its own clocks for example.
const CALM_EDGES: [u64; 2] = [1_000, 1_000_000];

pub struct Runner<M> {
    events: Box<Engine<M>>,
    /// `None` for a circuit with gates in a loop, which only `events` can do.
    waves: Option<Box<Fleet<M>>>,
    by_waves: bool,
    /// Clock edges since an input moved, and how many it takes to change over.
    calm: u64,
    calm_enough: u64,
    /// Levels of all signals, for handing over.
    levels: Vec<bool>,
}

/// Calls the same function of the evaluator at work.
macro_rules! at_work {
    ($self:ident, $runner:ident => $call:expr) => {
        match &$self.waves {
            Some($runner) if $self.by_waves => $call,
            _ => {
                let $runner = &$self.events;
                $call
            }
        }
    };
    (mut $self:ident, $runner:ident => $call:expr) => {
        match &mut $self.waves {
            Some($runner) if $self.by_waves => $call,
            _ => {
                let $runner = &mut $self.events;
                $call
            }
        }
    };
}

impl<M: Model> Runner<M> {
    /// Both must have been compiled from the same circuit, with the same inputs and watched wires, and not have run yet.
    pub fn new(events: Engine<M>, waves: Option<Fleet<M>>) -> Self {
        let by_waves = waves.is_some();
        Self {
            events: Box::new(events),
            waves: waves.map(Box::new),
            by_waves,
            calm: 0,
            calm_enough: CALM_EDGES[0],
            levels: Vec::new(),
        }
    }

    /// Lets the clocks run until `until` or the first change of a watched wire, and returns that time.
    #[inline]
    pub fn run(&mut self, sources: &mut Sources, until: Ns) -> Ns {
        loop {
            let should_change = match &self.waves {
                Some(waves) if self.by_waves => waves.is_interrupted(),
                Some(_) => self.calm > self.calm_enough,
                None => false,
            };
            if should_change {
                self.hand_over(sources);
            }
            let time = self.run_on(sources, until);
            // the other possibility is that nothing has disturbed the event evaluator for a long time
            if time >= until || self.has_changed() {
                return time;
            }
        }
    }
    /// The same without looking whether the other one would do better. It may stop earlier to ask that.
    #[inline]
    pub fn run_on(&mut self, sources: &mut Sources, until: Ns) -> Ns {
        match &mut self.waves {
            Some(waves) if self.by_waves => waves.run(sources, until),
            _ => {
                let budget = self.calm_enough.saturating_sub(self.calm).max(1) + 1;
                let (time, edges) = sources.run_events(&mut self.events, until, budget);
                self.calm += edges;
                time
            }
        }
    }

    /// The other evaluator goes on from here.
    pub fn hand_over(&mut self, sources: &mut Sources) {
        let Some(waves) = &mut self.waves else { return };
        let events = &mut self.events;
        let has_changed;
        if self.by_waves {
            waves.halt(sources);
            let [least, most] = CALM_EDGES;
            self.calm_enough = if waves.was_worth_it() { least } else { (self.calm_enough * 2).min(most) };
            has_changed = waves.take_changed();
            waves.export(sources, &mut self.levels);
            swap_models(waves.models().into_iter(), events.models());
            events.adopt(&self.levels);
        } else {
            has_changed = events.take_changed();
            self.levels.clear();
            self.levels.resize(waves.signals(), false);
            events.export(&mut self.levels);
            swap_models(waves.models().into_iter(), events.models());
            waves.adopt(sources, &self.levels);
        }
        if self.by_waves {
            events.stream(waves.end_streams());
        } else {
            let streams = std::mem::take(&mut events.streams);
            let counts_falling = streams.clock.is_some_and(|clock| events.needs_falling(clock));
            waves.stream(streams, counts_falling);
        }
        self.by_waves = !self.by_waves;
        self.calm = 0;
        if has_changed {
            self.note_change();
        }
    }

    /// Before a clock of an input changes: stops looking ahead.
    pub fn halt(&mut self, sources: &mut Sources) {
        if let Some(waves) = self.waves.as_mut().filter(|_| self.by_waves) {
            waves.halt(sources);
        }
    }

    /// From now on these outputs are collected and not announced, or those of before no longer.
    pub fn stream(&mut self, sources: &mut Sources, streams: Streams) {
        self.halt(sources);
        match &mut self.waves {
            Some(waves) if self.by_waves => {
                let counts_falling = streams.clock.is_some_and(|clock| self.events.needs_falling(clock));
                waves.stream(streams, counts_falling);
            }
            _ => self.events.stream(streams),
        }
        self.note_change();
    }
    /// The bits that the streams have had since the last time.
    pub fn take_bits(&mut self) -> Option<Streams> {
        match &mut self.waves {
            Some(waves) if self.by_waves => waves.take_bits(),
            _ => self.events.streams.take(),
        }
    }
    /// Does this one of `Streams::followers` have the other level than its clock?
    pub fn is_opposite(&self, follower: usize) -> bool {
        at_work!(self, runner => runner.is_opposite(follower))
    }
    fn note_change(&mut self) {
        at_work!(mut self, runner => runner.note_change());
    }
    /// Moves an input and lets the circuit settle.
    pub fn set(&mut self, input: usize, level: bool) {
        self.calm = 0;
        at_work!(mut self, runner => runner.set(input, level));
    }
    pub fn level(&self, input: usize) -> bool {
        at_work!(self, runner => runner.level(input))
    }
    /// Level of a watched wire.
    pub fn watched(&self, index: usize) -> bool {
        at_work!(self, runner => runner.watched(index))
    }
    /// Watched wires as a bit map.
    pub fn watched_words(&self) -> &[u64] {
        at_work!(self, runner => runner.watched_words())
    }
    /// Did a watched wire change since `take_changed`?
    pub fn has_changed(&self) -> bool {
        at_work!(self, runner => runner.has_changed())
    }
    /// The same, and forgets it.
    pub fn take_changed(&mut self) -> bool {
        at_work!(mut self, runner => runner.take_changed())
    }
    /// Nothing in the circuit reads this input.
    pub fn is_unused(&self, input: usize) -> bool {
        self.events.is_unused(input)
    }
    /// Does anything listen to the falling edges of this input?
    pub fn needs_falling(&self, input: usize) -> bool {
        self.events.needs_falling(input)
    }
    /// The gates kept changing and were stopped.
    pub fn oscillates(&self) -> bool {
        self.events.oscillates || self.waves.as_ref().is_some_and(|waves| waves.oscillates())
    }
    /// It can look ahead.
    pub fn has_waves(&self) -> bool {
        self.waves.is_some()
    }
    /// Parts that look ahead separately, see `fleet`.
    pub fn parts(&self) -> usize {
        self.waves.as_ref().map_or(1, |waves| waves.parts())
    }
    /// How many clock steps it looks ahead at present.
    pub fn reach(&self) -> usize {
        self.waves.as_ref().filter(|_| self.by_waves).map_or(1, |waves| waves.length())
    }
    /// The memories and multipliers in their present state, in the order in which the circuit has them.
    pub fn models(&self) -> impl Iterator<Item = &M> {
        let list: Vec<&M> = match &self.waves {
            Some(waves) if self.by_waves => waves.blocks(),
            _ => self.events.blocks.iter().map(|block| &block.model).collect(),
        };
        list.into_iter()
    }
    /// Gates and flip-flops computed so far.
    pub fn evaluations(&self) -> u64 {
        self.events.evaluations + self.waves.as_ref().map_or(0, |waves| waves.evaluations())
    }
}

/// Memories and multipliers move over with their contents; an SPRAM is too large to copy.
fn swap_models<'a, M: 'a>(ours: impl Iterator<Item = &'a mut M>, theirs: impl Iterator<Item = &'a mut M>) {
    ours.zip(theirs).for_each(|(ours, theirs)| std::mem::swap(ours, theirs));
}
