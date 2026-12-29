//! Runs the parts of a circuit (`split`), each of them as far ahead as its own clocks reach.
//!
//! A part is planned when what it has computed is used up, and never further than the parts that it takes something from are known.
//! What it takes is laid out for its own steps: a register sees what was there just before its clock.
use crate::circuit::{Circuit, HIGH, Signal};
use crate::edges::Sources;
use crate::model::Model;
use crate::split::{Piece, split};
use crate::streams::Streams;
use crate::waves::{self, Waves};
use board::Ns;

struct Member<M> {
    waves: Waves<M>,
    /// The clocks that it hears.
    sources: Sources,
    /// Members before it, and which of their signals are which of its own.
    feeds: Vec<(usize, Vec<(Signal, Signal)>)>,
    /// Signals of the whole circuit, what they are here, and whether nobody else has them for sure.
    names: Vec<(Signal, Signal, bool)>,
    /// Its blocks by their numbers in the whole circuit.
    blocks: Vec<usize>,
    /// Up to and including this time its waves are known.
    horizon: Ns,
}

pub struct Fleet<M> {
    members: Vec<Member<M>>,
    now: Ns,
    /// The clocks as `members` know them, see `Sources::version`.
    version: u64,
    /// Watched wires of all members, and which member has each.
    watched: Vec<u64>,
    shown_by: Vec<usize>,
    /// Signals of the inputs in the whole circuit.
    inputs: Vec<Signal>,
    signals: usize,
    /// The member with the outputs that are collected, and for each follower who has it and its number there.
    streams: usize,
    followers: Vec<(usize, usize)>,
    levels: Vec<bool>,
}

/// The wave evaluator for a circuit. `None` when it has gates in a loop, see `waves::compile`.
pub fn compile<M: Model>(circuit: &Circuit<M>, inputs: &[Signal], watched: &[Signal]) -> Option<Fleet<M>> {
    let mut members = Vec::new();
    let mut shown_by = vec![0; watched.len()];
    match split(circuit, inputs, watched) {
        None => members.push(Member {
            waves: waves::compile(circuit, inputs, watched)?,
            sources: Sources::new(std::iter::empty()),
            feeds: Vec::new(),
            names: Vec::new(),
            blocks: Vec::new(),
            horizon: 0,
        }),
        Some(pieces) => {
            for piece in pieces {
                for (index, _) in piece.watched.iter().enumerate().filter(|(_, signal)| **signal > HIGH) {
                    shown_by[index] = members.len();
                }
                let member = Member::new(piece, &members)?;
                members.push(member);
            }
        }
    }
    let mut fleet = Fleet {
        members,
        now: 0,
        version: u64::MAX,
        watched: vec![0; watched.len().div_ceil(64)],
        shown_by,
        inputs: inputs.to_vec(),
        signals: circuit.signals as usize,
        streams: 0,
        followers: Vec::new(),
        levels: Vec::new(),
    };
    fleet.look();
    Some(fleet)
}

impl<M: Model> Member<M> {
    fn new(piece: Piece<M>, before: &[Self]) -> Option<Self> {
        let Piece { circuit, inputs, watched, feeds, exports, names, blocks } = piece;
        let waves = waves::compile_part(&circuit, &inputs, &watched, &exports)?;
        let heard = (0..inputs.len()).filter(|input| !waves.is_unused(*input));
        let sources = Sources::new(heard.map(|input| (input, !waves.needs_falling(input))));
        let mut grouped: Vec<(usize, Vec<(Signal, Signal)>)> = Vec::new();
        for feed in feeds {
            let pair = (before[feed.from].waves.name(feed.theirs), waves.name(feed.ours));
            match grouped.iter_mut().find(|(from, _)| *from == feed.from) {
                Some((_, list)) => list.push(pair),
                None => grouped.push((feed.from, vec![pair])),
            }
        }
        Some(Self { waves, sources, feeds: grouped, names, blocks, horizon: 0 })
    }

    /// What it takes from others is as they have it now.
    fn refresh(&mut self, before: &[Self]) {
        self.waves.finish();
        for (from, list) in &self.feeds {
            let theirs = &before[*from].waves;
            self.waves.refresh(list.iter().map(|(there, here)| (*here, theirs.now(*there))));
        }
    }

    /// Computes the next block, if there is one.
    fn plan(&mut self, before: &[Self], now: Ns) {
        let known = self.feeds.iter().map(|(from, _)| before[*from].horizon).min().unwrap_or(Ns::MAX);
        let waves = &self.waves;
        let is_moved = self.feeds.iter().any(|(from, list)| before[*from].waves.has_news_for(waves, list));
        self.sources.pass(now);
        let feeds = &self.feeds;
        let planned = self.sources.plan_ahead(&mut self.waves, known, is_moved, |waves| {
            if is_moved {
                feeds.iter().for_each(|(from, list)| waves.take(&before[*from].waves, list));
            }
        });
        self.horizon = planned.unwrap_or(known);
    }
}

impl<M: Model> Fleet<M> {
    /// Lets the clocks run until `until` or the first change of a watched wire, and returns that time.
    #[inline]
    pub fn run(&mut self, sources: &mut Sources, until: Ns) -> Ns {
        if let [only] = &mut self.members[..] {
            return sources.run_waves(&mut only.waves, until);
        }
        self.run_all(sources, until)
    }
    fn run_all(&mut self, sources: &mut Sources, until: Ns) -> Ns {
        if self.version != sources.version {
            self.follow(sources, false);
        }
        loop {
            let mut next = until;
            for index in 0..self.members.len() {
                let (before, rest) = self.members.split_at_mut(index);
                let member = &mut rest[0];
                if member.horizon <= self.now {
                    member.plan(before, self.now);
                }
                next = next.min(member.waves.next_event().unwrap_or(member.horizon));
            }
            let mut has_changed = false;
            for member in &mut self.members {
                member.waves.advance(next);
                has_changed |= member.waves.has_changed();
            }
            self.now = self.now.max(next);
            if has_changed || next >= until {
                if has_changed {
                    self.look();
                }
                sources.pass(self.now);
                return self.now;
            }
        }
    }
    /// The clocks have changed, or run on with the other evaluator (`all`).
    fn follow(&mut self, sources: &Sources, all: bool) {
        self.version = sources.version;
        self.now = self.now.max(sources.past());
        for member in &mut self.members {
            member.sources.follow(sources, all);
            member.horizon = self.now;
        }
    }
    /// Puts the watched wires of all together.
    fn look(&mut self) {
        for (index, word) in self.watched.iter_mut().enumerate() {
            *word = self.members.iter().fold(0, |word, member| word | member.waves.watched_words()[index]);
        }
    }

    /// Moves an input and lets the circuit settle. The parts that it does not reach go on as planned.
    pub fn set(&mut self, input: usize, level: bool) {
        if let [only] = &mut self.members[..] {
            return only.waves.set(input, level);
        }
        let is_new = |member: &Member<M>| !member.waves.is_unused(input) && member.waves.level(input) != level;
        if !self.members.iter().any(is_new) {
            return;
        }
        // what hangs on a clock takes what the others had before it moved
        let is_clock = self.members.iter().any(|member| member.waves.is_clock(input));
        let mut reached = 0_u64;
        for index in 0..self.members.len() {
            let (before, rest) = self.members.split_at_mut(index);
            let member = &mut rest[0];
            let is_behind = member.feeds.iter().any(|(from, _)| reached >> from & 1 == 1);
            let is_new = is_new(member);
            if !is_behind && !is_new {
                continue;
            }
            if is_behind || is_clock || !member.waves.can_turn(input) {
                member.refresh(before);
            }
            if !is_clock && is_new {
                member.waves.set(input, level);
            }
            // what is left of its block, if it goes on with it
            let horizon = member.waves.next_event().and(member.waves.last_time()).unwrap_or(self.now);
            // others have counted on what it had until its horizon
            let is_shorter = std::mem::replace(&mut member.horizon, horizon) > horizon;
            reached |= u64::from(is_clock || is_behind || is_shorter || member.waves.is_taken()) << index;
        }
        for member in self.members.iter_mut().filter(|member| is_clock && !member.waves.is_unused(input)) {
            member.waves.set(input, level);
        }
        self.look();
    }

    /// Stops at the present moment, because a clock is going to change.
    pub fn halt(&mut self, sources: &mut Sources) {
        if let [only] = &mut self.members[..] {
            return sources.halt(&mut only.waves);
        }
        for member in &mut self.members {
            member.sources.pass(self.now);
            member.sources.halt(&mut member.waves);
            member.horizon = self.now;
        }
        // what they take from each other may have moved since their last step
        for index in 1..self.members.len() {
            let (before, rest) = self.members.split_at_mut(index);
            rest[0].refresh(before);
        }
        sources.pass(self.now);
        sources.start_over();
    }

    // ---- handing over ----------------------------------------------------------------------------------------
    /// Inputs move so often that most of what is computed in advance is thrown away.
    pub(crate) fn is_interrupted(&self) -> bool {
        if let [only] = &self.members[..] {
            return only.waves.is_interrupted();
        }
        let sizes = self.members.iter().map(|member| (member.waves.size(), member.waves.is_interrupted()));
        let (all, lost) = sizes.fold((0, 0), |(all, lost), (size, is_lost)| (all + size, lost + if is_lost { size } else { 0 }));
        2 * lost > all
    }
    pub(crate) fn was_worth_it(&self) -> bool {
        self.members.iter().any(|member| member.waves.was_worth_it())
    }
    pub(crate) fn signals(&self) -> usize {
        self.signals
    }
    /// Writes down the levels of all signals. After `halt`.
    pub(crate) fn export(&mut self, sources: &Sources, levels: &mut Vec<bool>) {
        if let [only] = &self.members[..] {
            return only.waves.export(levels);
        }
        levels.clear();
        levels.resize(self.signals, false);
        levels[HIGH as usize] = true;
        for member in &self.members {
            member.waves.export(&mut self.levels);
            for (whole, here, _) in member.names.iter().filter(|(.., is_own)| *is_own) {
                levels[*whole as usize] = self.levels[*here as usize];
            }
        }
        // a member does not know the level of a clock of which it hears only the rising edges
        for (input, level) in sources.levels() {
            levels[self.inputs[input] as usize] = level;
        }
    }
    /// Goes on from these levels, which must be settled.
    pub(crate) fn adopt(&mut self, sources: &mut Sources, levels: &[bool]) {
        if let [only] = &mut self.members[..] {
            return only.waves.adopt(levels);
        }
        self.now = sources.past();
        sources.settle();
        for member in &mut self.members {
            self.levels.clear();
            self.levels.resize(member.waves.signals(), false);
            self.levels[HIGH as usize] = true;
            for (whole, here, _) in &member.names {
                self.levels[*here as usize] = levels[*whole as usize];
            }
            member.waves.adopt(&self.levels);
        }
        self.look();
        self.follow(sources, true);
    }
    /// The memories and multipliers in the order of the whole circuit.
    pub(crate) fn models(&mut self) -> Vec<&mut M> {
        if self.members.len() == 1 {
            return self.members[0].waves.models().collect();
        }
        let list = self.members.iter_mut().flat_map(|member| member.blocks.iter().copied().zip(member.waves.models()));
        in_order(list.collect())
    }
    pub(crate) fn blocks(&self) -> Vec<&M> {
        if let [only] = &self.members[..] {
            return only.waves.blocks().collect();
        }
        let list = self.members.iter().flat_map(|member| member.blocks.iter().copied().zip(member.waves.blocks()));
        in_order(list.collect())
    }

    /// From now on these outputs are collected, see `Runner::stream`. `counts_falling`: also the falling edges of their clock count.
    /// After `halt`.
    pub(crate) fn stream(&mut self, streams: Streams, counts_falling: bool) {
        if let [only] = &mut self.members[..] {
            return only.waves.stream(streams);
        }
        // they hang on one clock, so one member has them all
        self.streams = streams.wires.first().map_or(0, |wire| self.shown_by[*wire as usize]);
        self.followers.clear();
        let mut lists: Vec<Vec<(u32, usize)>> = vec![Vec::new(); self.members.len()];
        for follower in &streams.followers {
            let list = &mut lists[self.shown_by[follower.0 as usize]];
            self.followers.push((self.shown_by[follower.0 as usize], list.len()));
            list.push(*follower);
        }
        let clock = streams.clock;
        for (index, (member, followers)) in self.members.iter_mut().zip(lists).enumerate() {
            let own = if index == self.streams { streams.clone() } else { Streams::default() };
            member.waves.stream(Streams { followers, ..own });
            if let Some(clock) = clock.filter(|_| index == self.streams) {
                member.sources.count_falling(clock, counts_falling);
            }
        }
        // the clocks begin anew
        self.version = u64::MAX;
    }
    pub(crate) fn take_bits(&mut self) -> Option<Streams> {
        let streams = if self.members.len() == 1 { 0 } else { self.streams };
        self.members[streams].waves.streams.take()
    }
    /// All that was asked of `stream`, for the other evaluator.
    pub(crate) fn end_streams(&mut self) -> Streams {
        if let [only] = &mut self.members[..] {
            return std::mem::take(&mut only.waves.streams);
        }
        let mut lists: Vec<Vec<(u32, usize)>> = Vec::new();
        let mut streams = Streams::default();
        for (index, member) in self.members.iter_mut().enumerate() {
            let mut own = std::mem::take(&mut member.waves.streams);
            lists.push(std::mem::take(&mut own.followers));
            if index == self.streams {
                streams = own;
            }
        }
        streams.followers = self.followers.iter().map(|(member, number)| lists[*member][*number]).collect();
        streams
    }
    pub(crate) fn is_opposite(&self, follower: usize) -> bool {
        let (member, number) = if self.members.len() == 1 { (0, follower) } else { self.followers[follower] };
        self.members[member].waves.is_opposite(number)
    }

    // ---- the rest for all members ----------------------------------------------------------------------------
    pub fn watched(&self, index: usize) -> bool {
        self.watched_words()[index >> 6] >> (index & 63) & 1 == 1
    }
    pub fn watched_words(&self) -> &[u64] {
        if let [only] = &self.members[..] { only.waves.watched_words() } else { &self.watched }
    }
    pub fn has_changed(&self) -> bool {
        self.members.iter().any(|member| member.waves.has_changed())
    }
    pub fn take_changed(&mut self) -> bool {
        self.members.iter_mut().fold(false, |changed, member| member.waves.take_changed() | changed)
    }
    pub(crate) fn note_change(&mut self) {
        self.members[0].waves.note_change();
    }
    pub fn level(&self, input: usize) -> bool {
        let member = self.members.iter().find(|member| !member.waves.is_unused(input)).unwrap_or(&self.members[0]);
        member.waves.level(input)
    }
    /// Steps of the longest block at present.
    pub fn length(&self) -> usize {
        self.members.iter().map(|member| member.waves.length()).max().unwrap_or(0)
    }
    pub fn oscillates(&self) -> bool {
        self.members.iter().any(|member| member.waves.oscillates)
    }
    pub fn evaluations(&self) -> u64 {
        self.members.iter().map(|member| member.waves.evaluations).sum()
    }
    pub fn parts(&self) -> usize {
        self.members.len()
    }
    pub fn never_track(&mut self) {
        self.members.iter_mut().for_each(|member| member.waves.never_track());
    }
    pub fn tried_loops(&self) -> usize {
        self.members.iter().map(|member| member.waves.tried_loops()).sum()
    }
}

fn in_order<T>(mut list: Vec<(usize, T)>) -> Vec<T> {
    list.sort_by_key(|(number, _)| *number);
    list.into_iter().map(|(_, item)| item).collect()
}
