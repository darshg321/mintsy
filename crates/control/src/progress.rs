//! How far something is that takes long, for whoever wants to show it: a line of text each time.
use std::sync::{Mutex, OnceLock, PoisonError};

static LISTENER: OnceLock<fn(&str)> = OnceLock::new();
static NOW: Mutex<Option<String>> = Mutex::new(None);

/// Once for a program. Without it such work is silent.
pub fn listen(listener: fn(&str)) {
    let _ = LISTENER.set(listener);
}

/// The last line since `forget`, for a window that looks by itself.
pub fn now() -> Option<String> {
    NOW.lock().unwrap_or_else(PoisonError::into_inner).clone()
}
/// Something new begins, or what took long is done.
pub fn forget() {
    *NOW.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

pub fn say(text: &str) {
    *NOW.lock().unwrap_or_else(PoisonError::into_inner) = Some(text.to_owned());
    if let Some(listener) = LISTENER.get() {
        listener(text);
    }
}
