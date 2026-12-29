//! What is over. A finding is about something that was so when it was told. When somebody changes the board (a plug, a supply, a
//! program), it has to show itself again: the engine looks at the voltages once more, and chips that start anew get as long as it
//! took them before. What does not come back was true until then. It stays readable, and is no open problem any more.
//!
//! Nothing ends by itself: a program that crashed once and started again has crashed, as long as nobody has changed anything.
use crate::finding::Finding;
use crate::solver::NONE;
use crate::state::{Core, PartInfo};
use crate::{Fabric, Kind, Ns, PartId};

/// Shortest time that something gets to show itself again.
const AGAIN: Ns = 1_000_000_000;
/// For what comes with the traffic between chips.
const AGAIN_BUS: Ns = 2_000_000_000;

/// The life of a part, or of the whole board: since when it is on, and how many changes there had been then.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Life {
    pub at: Ns,
    pub changes: u32,
}

/// How a finding shows itself.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Habit {
    /// Its first time, counted from the start of what it is about.
    after: Ns,
    /// The longest pause between two times.
    pause: Ns,
    /// How many changes there had been when it showed itself at last.
    changes: u32,
    /// It came while the engine asked the parts and nets, which it does for all of them after a change.
    asked: bool,
    /// And it was there right before the last change.
    steady: bool,
    /// It was there before the board was switched on: how it is built.
    built: bool,
    /// Somebody else says when it ends.
    watched: bool,
}

/// Changes by hand, as far as findings have to know of them.
#[derive(Debug, Default)]
pub(crate) struct Hand {
    /// How many there have been, and when the last one was.
    pub changes: u32,
    last: Ns,
    /// The last one at each plug.
    plugs: Vec<(PartId, Ns, u32)>,
    /// Nothing supplies the board.
    dark: bool,
    /// The board as a whole, for what has no supply of its own to go by.
    board: Life,
    /// The parts and nets are being asked.
    pub asking: bool,
    /// Because something is about to change.
    pub before: bool,
}

impl Fabric {
    /// Somebody is about to move a plug, or to set something at it: what is wrong until now?
    pub(crate) fn before_change(&mut self) {
        if self.core.now == 0 {
            return;
        }
        self.core.habits.iter_mut().for_each(|habit| habit.steady = false);
        self.core.hand.before = true;
        self.ask_all();
        for net in 0..self.core.nets.len() as u32 {
            self.judge_fight(net);
        }
        self.core.hand.before = false;
        self.settle();
    }
    /// He has done it. What was said about the board has to show itself again.
    pub(crate) fn changed(&mut self, part: PartId) {
        if self.core.now > 0 {
            let hand = &mut self.core.hand;
            (hand.changes, hand.last) = (hand.changes + 1, self.core.now);
            hand.plugs.retain(|(plug, ..)| *plug != part);
            hand.plugs.push((part, hand.last, hand.changes));
            self.tell_again();
        }
        self.settle();
        if self.core.now > 0 {
            self.ask_all();
            self.settle();
        }
        self.look_for_supply();
    }
    fn ask_all(&mut self) {
        for net in 0..self.core.nets.len() as u32 {
            self.core.suspect(net);
        }
        self.check_suspects();
    }
    /// Whoever tells something only once, or when it has come so many times, does so again after a change.
    fn tell_again(&mut self) {
        self.unrest.told.clear();
        self.core.wires.tell_again();
        self.core.nets.iter_mut().for_each(|net| net.calm = Default::default());
        self.core.judged_pulls.clear();
        self.core.ears.iter_mut().for_each(crate::ears::Ear::tell_again);
        self.i2s.iter_mut().for_each(|link| link.told = false);
        self.pdm.iter_mut().for_each(|link| link.told = false);
        self.i2c.iter_mut().for_each(|link| link.bits.tell_again());
        for link in &mut self.spi {
            link.way = NONE;
            link.bits.tell_again();
        }
    }
    /// After a change, and now and then.
    pub(crate) fn look_for_supply(&mut self) {
        let is_dark = self.core.sources().is_empty();
        if std::mem::replace(&mut self.core.hand.dark, is_dark) && !is_dark {
            self.core.hand.board = Life { at: self.core.now, changes: self.core.hand.changes };
        }
    }
    /// A computer writes the program of this processor, or has done so: the boot loader in its ROM runs, or something holds it while
    /// its memory is written. Afterwards it is another program for all that anybody knows.
    pub fn loads(&mut self, part: PartId, now_it_does: bool) {
        let now = self.core.now;
        let info = &mut self.core.part_info[part.0 as usize];
        if std::mem::replace(&mut info.loads, now_it_does) && !now_it_does {
            let hand = &mut self.core.hand;
            (hand.changes, hand.last) = (hand.changes + 1, now);
            (info.life, info.loaded) = (Life { at: now, changes: hand.changes }, info.loaded + 1);
            self.tell_again();
        }
    }
    /// Whether a computer writes its program right now, and how often that has happened.
    pub fn loaded(&self, part: PartId) -> (bool, u32) {
        let info = &self.core.part_info[part.0 as usize];
        (info.loads, info.loaded)
    }
}

impl Core {
    /// A part has got its supply.
    pub(crate) fn lives(&mut self, part: usize) {
        self.part_info[part].life = Life { at: self.now, changes: self.hand.changes };
    }
    /// The last start of what a finding is about.
    fn life_of(&self, finding: &Finding) -> Life {
        let parts = self.part_info.iter().filter(|part| finding.parts.contains(&part.reference));
        // processors look after their supply themselves, and many parts have none
        let lives = parts
            .map(|part| if part.rails.is_empty() && part.life.at < self.hand.board.at { self.hand.board } else { part.life });
        lives.max_by_key(|life| life.at).unwrap_or(self.hand.board)
    }

    pub(crate) fn note_first(&mut self, finding: &Finding, is_built: bool) {
        let after = self.now.saturating_sub(self.life_of(finding).at);
        let (changes, asked) = (self.hand.changes, self.hand.asking);
        self.habits.push(Habit { after, pause: 0, changes, asked, steady: self.hand.before, built: is_built, watched: false });
    }
    /// It has shown itself again.
    pub(crate) fn note_again(&mut self, index: usize) {
        let now = self.now;
        let (Some(finding), Some(habit)) = (self.findings.get_mut(index), self.habits.get_mut(index)) else { return };
        if finding.over_ns.take().is_none() {
            habit.pause = habit.pause.max(now - finding.last_ns);
        }
        habit.asked |= self.hand.asking;
        habit.steady |= self.hand.before;
        habit.changes = self.hand.changes;
        finding.last_ns = now;
        finding.count += 1;
    }
    /// It has not shown itself since the last change.
    pub(crate) fn is_from_before(&self, index: usize) -> bool {
        self.habits.get(index).is_some_and(|habit| habit.changes < self.hand.changes)
    }
    /// Whoever found this says too when it has ended.
    pub(crate) fn watch(&mut self, index: usize) {
        if let Some(habit) = self.habits.get_mut(index) {
            habit.watched = true;
        }
    }
    /// It is not so any more.
    pub(crate) fn settled(&mut self, kind: Kind, refs: &[&str]) {
        let now = self.now;
        if let Some(finding) = self.index_of(kind, refs).map(|index| &mut self.findings[index])
            && finding.over_ns.is_none()
        {
            finding.over_ns = Some(now);
            self.find_causes();
        }
    }

    /// Goes through everything that has not shown itself since something was changed.
    pub(crate) fn look_for_what_is_over(&mut self) {
        if self.hand.changes == 0 {
            return;
        }
        let mut ended = Vec::new();
        for (index, (finding, habit)) in self.findings.iter().zip(&self.habits).enumerate() {
            let is_open = finding.is_open() && habit.changes < self.hand.changes;
            if is_open
                && !habit.built
                && !habit.watched
                && let Some(end) = self.end_of(finding, *habit)
            {
                ended.push((index, end));
            }
        }
        for (index, end) in &ended {
            self.findings[*index].over_ns = Some((*end).max(self.findings[*index].last_ns));
        }
        if !ended.is_empty() {
            self.find_causes();
        }
    }
    /// Since when it is over, once it has had the time to come back.
    fn end_of(&self, finding: &Finding, habit: Habit) -> Option<Ns> {
        let is_new = |changes: u32| changes > habit.changes;
        let own = || self.part_info.iter().enumerate().filter(|(_, part)| finding.parts.contains(&part.reference));
        let pulled = |(index, part): (usize, &PartInfo)| {
            let moved = self.hand.plugs.iter().find(|(plug, ..)| plug.0 as usize == index)?;
            (is_new(moved.2) && part.out).then_some(moved.1)
        };
        if let Some(at) = own().find_map(pulled) {
            return Some(at); // what it is about is not there
        }
        // without a supply nothing can show itself
        if self.hand.dark || own().any(|(_, part)| !part.powered && !part.rails.is_empty()) {
            return None;
        }
        let life = self.life_of(finding);
        let started = is_new(life.changes).then(|| (life.at, AGAIN.max(2 * habit.after)));
        // something that was not there at every look may take as long as before
        let rare = if habit.pause > 0 { 4 * habit.pause } else { 2 * habit.after };
        let asked = habit.asked.then(|| (self.hand.last, AGAIN.max(if habit.steady { 0 } else { rare })));
        let met = || {
            let plugs = self.hand.plugs.iter().filter(|(plug, _, changes)| is_new(*changes) && self.meets(*plug, finding));
            let at = plugs.map(|(_, at, _)| *at).max()?;
            (habit.pause > 0).then_some((at, AGAIN_BUS.max(4 * habit.pause)))
        };
        let ends = [started, asked, met()];
        ends.into_iter().flatten().filter(|(at, wait)| self.now >= at + wait).map(|(at, _)| at).min()
    }
    /// A plug has a contact on one of the nets of a finding or of its parts, ground aside.
    fn meets(&self, plug: PartId, finding: &Finding) -> bool {
        let nets: Vec<u32> = self.part_info[plug.0 as usize].pins.iter().map(|pin| self.home(*pin)).collect();
        let is_shared = |net: u32| net != NONE && !self.solver.is_ground(net) && nets.contains(&net);
        let parts = self.part_info.iter().filter(|part| finding.parts.contains(&part.reference));
        finding.nets.iter().filter_map(|name| self.net_named(name)).any(is_shared)
            || parts.flat_map(|part| &part.pins).any(|pin| is_shared(self.net(*pin)))
    }
}
