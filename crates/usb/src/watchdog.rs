//! A board that hangs, because a model of a chip never comes back, does not answer the kernel any more. Its devices would stay in the
//! computer, programs would wait for them, and the computer could not go to sleep. So somebody else looks after the lines, and
//! hangs up when nobody has worked on them for too long: for the kernel the cable is then pulled. When the board goes on, it
//! is plugged in again.
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

/// The kernel gives a request up after five seconds; loading a program into a large chip can take a few as well.
const HANGS: Duration = Duration::from_secs(10);
/// The computer waits five seconds for those who still have something to do before it sleeps (`InhibitDelayMaxSec`).
const HANGS_AT_SLEEP: Duration = Duration::from_secs(2);
const LOOK: Duration = Duration::from_millis(250);

struct Lines {
    start: Instant,
    /// Milliseconds after `start` when the board looked after them last.
    alive: AtomicU64,
    /// They belong to the devices: a line whose device has gone must close at once.
    open: Mutex<Vec<Weak<UnixStream>>>,
    sleep_comes: Arc<AtomicBool>,
    limits: [Duration; 2],
}

pub(crate) struct Watchdog(Arc<Lines>);

impl Watchdog {
    pub fn new(sleep_comes: Arc<AtomicBool>) -> Self {
        Self::with(sleep_comes, [HANGS, HANGS_AT_SLEEP])
    }
    fn with(sleep_comes: Arc<AtomicBool>, limits: [Duration; 2]) -> Self {
        let lines =
            Arc::new(Lines { start: Instant::now(), alive: AtomicU64::new(0), open: Mutex::default(), sleep_comes, limits });
        let watched = Arc::downgrade(&lines);
        std::thread::spawn(move || {
            // ends with the cables
            while let Some(lines) = watched.upgrade() {
                lines.look();
                drop(lines);
                std::thread::sleep(LOOK);
            }
        });
        Self(lines)
    }
    pub fn is_alive(&self) {
        self.0.alive.store(self.0.start.elapsed().as_millis() as u64, Ordering::Relaxed);
    }
    pub fn add(&self, line: &Arc<UnixStream>) {
        let mut open = self.0.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.retain(|line| line.strong_count() > 0);
        open.push(Arc::downgrade(line));
    }
}
impl Lines {
    fn look(&self) {
        let last = Duration::from_millis(self.alive.load(Ordering::Relaxed));
        let limit = self.limits[usize::from(self.sleep_comes.load(Ordering::Acquire))];
        if self.start.elapsed().saturating_sub(last) > limit {
            for line in self.open.lock().unwrap_or_else(PoisonError::into_inner).drain(..).filter_map(|line| line.upgrade()) {
                let _ = line.shutdown(Shutdown::Both);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn it_hangs_up_when_the_board_hangs_and_sooner_before_sleep() {
        let sleep = Arc::new(AtomicBool::new(false));
        let watchdog = Watchdog::with(sleep.clone(), [Duration::from_secs(3600), Duration::from_millis(1)]);
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let ours = Arc::new(ours);
        watchdog.add(&ours);
        theirs.set_read_timeout(Some(LOOK * 3)).unwrap();
        assert!(theirs.read(&mut [0]).is_err(), "nothing comes, and the line is open");
        sleep.store(true, Ordering::Release);
        theirs.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
        assert_eq!(theirs.read(&mut [0]).unwrap(), 0, "the end");
    }

    #[test]
    fn it_does_not_keep_a_line_open() {
        let watchdog = Watchdog::new(Arc::default());
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        let ours = Arc::new(ours);
        watchdog.add(&ours);
        drop(ours);
        theirs.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        assert_eq!(theirs.read(&mut [0]).unwrap(), 0);
    }
}
