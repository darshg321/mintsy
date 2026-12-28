//! How far something is that takes long, for whoever wants to show it: a line of text each time.
use std::sync::OnceLock;

static LISTENER: OnceLock<fn(&str)> = OnceLock::new();

/// Once for a program. Without it such work is silent.
pub fn listen(listener: fn(&str)) {
    let _ = LISTENER.set(listener);
}

pub(crate) fn say(text: &str) {
    if let Some(listener) = LISTENER.get() {
        listener(text);
    }
}
