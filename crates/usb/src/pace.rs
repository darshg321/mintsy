//! Keeps a board from running ahead of the clock on the wall.
use board::Ns;
use std::time::{Duration, Instant};

/// The board may be this much ahead before it waits.
pub(crate) const AHEAD: Duration = Duration::from_millis(1);
/// When it is further behind than this, the lost time is given up.
pub(crate) const BEHIND: Duration = Duration::from_millis(20);

#[derive(Debug)]
pub(crate) struct Pace {
    start: Instant,
    start_ns: Ns,
}

impl Pace {
    pub fn new(now: Ns) -> Self {
        Self { start: Instant::now(), start_ns: now }
    }
    /// How long to wait, if at all. `hurry`: the board may run ahead now, and that is not made up for later.
    pub fn ahead(&mut self, now: Ns, hurry: bool) -> Option<Duration> {
        let (board, wall) = (Duration::from_nanos(now - self.start_ns), self.start.elapsed());
        if (hurry && board > wall) || wall > board + BEHIND {
            *self = Self::new(now);
            return None;
        }
        board.checked_sub(wall).filter(|ahead| *ahead > AHEAD)
    }
}
