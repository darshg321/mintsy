//! How far something is that takes long, for whoever wants to show it: a line of text each time, and none when it is over.
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

static LISTENER: OnceLock<fn(&str)> = OnceLock::new();

/// Once for a program. Without it such work is silent.
pub fn listen(listener: fn(&str)) {
    let _ = LISTENER.set(listener);
}

pub(crate) fn say(text: &str) {
    SAID.store(!text.is_empty(), Ordering::Relaxed);
    if let Some(listener) = LISTENER.get() {
        listener(text);
    }
}

static SKIPPED: AtomicBool = AtomicBool::new(false);
/// Something was said since `begin`.
static SAID: AtomicBool = AtomicBool::new(false);

/// Nobody wants to wait for what is being told about, if the board can run without it.
pub fn skip() {
    SKIPPED.store(true, Ordering::Relaxed);
}
/// Something new begins, which nobody has skipped yet.
pub(crate) fn begin() {
    SKIPPED.store(false, Ordering::Relaxed);
    SAID.store(false, Ordering::Relaxed);
}
/// It is over, for whoever has heard of it.
pub(crate) fn end() {
    if SAID.swap(false, Ordering::Relaxed) {
        say("");
    }
}
pub(crate) fn is_skipped() -> bool {
    SKIPPED.load(Ordering::Relaxed)
}
