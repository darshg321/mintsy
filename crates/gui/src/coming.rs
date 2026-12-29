//! What is on its way between the window and the boards. The installed app (`link.rs`) and the one in a browser (`link/web.rs`) have the same.
use crate::live::{Board, Now};
use eframe::egui::ColorImage;
use serde_json::Value;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

pub type Answer = Result<Value, String>;
/// Has the window drawn again. Works from any thread.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Something that will be there later.
#[derive(Debug)]
pub struct Coming<T>(Arc<Mutex<Option<T>>>);

impl<T> Default for Coming<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}
impl<T> Clone for Coming<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<T> Coming<T> {
    /// It, once.
    pub fn take(&self) -> Option<T> {
        lock(&self.0).take()
    }
    pub fn is_there(&self) -> bool {
        lock(&self.0).is_some()
    }
    pub fn put(&self, value: T) {
        *lock(&self.0) = Some(value);
    }
}
/// A command on its way.
pub type Asked = Coming<Answer>;
/// A small picture that is being made.
pub type Drawn = Coming<ColorImage>;

/// A thread that panicked while holding the lock leaves a complete value behind.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What was seen of the board last.
#[derive(Debug, Default, Clone)]
pub struct Seen {
    pub board: Option<Arc<Board>>,
    pub now: Arc<Now>,
    /// Why the board cannot be shown.
    pub trouble: Option<String>,
}

/// What `control` says while something takes long, like "Working out the copper of the board, 40 %", and how much of it is done if the
/// words say so.
pub fn how_far(says: String) -> Option<(String, Option<f32>)> {
    let done = says.strip_suffix('%').and_then(|says| says.trim_end().rsplit(' ').next()?.parse::<f32>().ok());
    (!says.is_empty()).then_some((says, done.map(|percent| percent / 100.0)))
}
