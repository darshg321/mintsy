//! Probes on a running board: a logic analyser, an oscilloscope and a microphone.
mod logic;
mod scope;
mod sound;
mod vcd;
mod waveform;

use board::{Fabric, Ns, TraceEvent};
pub use logic::Logic;
pub use scope::Scope;
pub use sound::Microphone;

pub enum Probe {
    Logic(Box<Logic>),
    Scope(Scope),
    Sound(Microphone),
}

impl Probe {
    /// When it wants to look next, if it does so at times of its own.
    pub fn next_look(&self, now: Ns) -> Option<Ns> {
        match self {
            Self::Scope(scope) => scope.next_look().map(|at| at.max(now + 1)),
            _ => None,
        }
    }
    /// Time has passed up to `now`, with these events.
    pub fn look(&mut self, events: &[TraceEvent], board: &mut Fabric, now: Ns) {
        match self {
            Self::Logic(logic) => logic.feed(events),
            Self::Scope(scope) => scope.look(board, now),
            Self::Sound(microphone) => microphone.look(board),
        }
    }
}
