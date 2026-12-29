//! What the pins of every programmable chip have in common: supplies, levels between low and high, and events that come too early.
use board::{Fabric, Level, Ns, PartId, PinEvent, PinId};
use std::collections::VecDeque;

/// The supplies of a chip, by their numbers in the list of their roles.
pub struct Supplies {
    roles: &'static [&'static str],
    feeds: Vec<(usize, PinId)>,
    volts: Vec<f64>,
}

impl Supplies {
    pub fn new(board: &Fabric, part: PartId, roles: &'static [&'static str]) -> Self {
        let pins = |(index, role): (usize, &&str)| board.pins_of(part, role).into_iter().map(move |pin| (index, pin));
        Self { roles, feeds: roles.iter().enumerate().flat_map(pins).collect(), volts: vec![0.0; roles.len()] }
    }
    pub fn name(&self, supply: usize) -> &'static str {
        self.roles[supply]
    }
    /// Volts at a supply; the lowest when it has several pins. 0 when it is not there.
    pub fn volts(&self, supply: usize) -> f64 {
        self.volts[supply]
    }
    pub fn pins(&self, supply: usize) -> impl Iterator<Item = PinId> {
        self.feeds.iter().filter(move |(index, _)| *index == supply).map(|(_, pin)| *pin)
    }
    pub fn has(&self, supply: usize) -> bool {
        self.pins(supply).next().is_some()
    }
    pub fn is_one(&self, pin: PinId) -> bool {
        self.feeds.iter().any(|(_, feed)| *feed == pin)
    }
    /// Measures them all, and says which have changed.
    pub fn measure(&mut self, board: &Fabric) -> Vec<bool> {
        let mut volts = vec![f64::INFINITY; self.roles.len()];
        for (index, pin) in &self.feeds {
            volts[*index] = volts[*index].min(board.volts(*pin).unwrap_or(0.0));
        }
        volts.iter_mut().filter(|volts| !volts.is_finite()).for_each(|volts| *volts = 0.0);
        let old = std::mem::replace(&mut self.volts, volts);
        old.iter().zip(&self.volts).map(|(old, new)| (old - new).abs() > 0.02).collect()
    }
    /// The first of these supplies that is below its voltage.
    pub fn first_below(&self, wanted: impl Iterator<Item = (usize, f64)>) -> Option<usize> {
        wanted
            .map(|(supply, volts)| (supply, self.volts[supply] < volts))
            .find(|(_, is_below)| *is_below)
            .map(|(supply, _)| supply)
    }
    /// For the status: those that are there.
    pub fn status(&self) -> serde_json::Value {
        let known = (0..self.roles.len()).filter(|supply| self.has(*supply));
        known
            .map(|supply| (self.roles[supply].to_string(), serde_json::json!((self.volts[supply] * 1e3).round() / 1e3)))
            .collect()
    }
    /// What an input in this bank makes of a voltage between low and high. The data sheets leave that open, but the buffer does choose,
    /// near the middle of its limits (0.8 V and 2.0 V at 3.3 V). A wire that two outputs fight over ends up there. One that really
    /// floats has no voltage and stays undecided.
    pub fn decide(&self, board: &Fabric, pin: PinId, bank: usize, level: Level) -> Level {
        if level != Level::Floating {
            return level;
        }
        let middle = (self.volts[bank] / 2.0).min(1.4);
        match board.volts(pin) {
            Some(volts) if volts > middle => Level::High,
            Some(_) => Level::Low,
            None => Level::Floating,
        }
    }
}

/// The events of a chip. Some come before their time: another processor is ahead, or bytes that somebody handed over in one piece
/// arrive bit by bit. They wait here, in the order of their time.
#[derive(Default)]
pub struct Inbox {
    later: VecDeque<PinEvent>,
    /// Kept to avoid allocating.
    events: Vec<PinEvent>,
}

impl Inbox {
    /// Goes through what the board has for a chip that is at this time, and returns what has happened by then, if there was anything.
    /// `give_back` the list afterwards, and ask again, as new events may have come of it.
    pub fn read(&mut self, board: &mut Fabric, part: PartId, now: Ns) -> Option<Vec<PinEvent>> {
        if !board.has_events(part) {
            return None;
        }
        let mut events = std::mem::take(&mut self.events);
        board.swap_events(part, &mut events);
        events.retain(|event| {
            let is_early = event.at() > now;
            if is_early {
                let place = self.later.partition_point(|other| other.at() <= event.at());
                self.later.insert(place, *event);
            }
            !is_early
        });
        Some(events)
    }
    pub fn give_back(&mut self, events: Vec<PinEvent>) {
        self.events = events;
    }
    /// The time of the first one that waits.
    pub fn next(&self) -> Option<Ns> {
        self.later.front().map(PinEvent::at)
    }
    /// The first one that waits, if its time has come.
    pub fn due(&mut self, now: Ns) -> Option<PinEvent> {
        self.later.pop_front_if(|event| event.at() <= now)
    }
}
