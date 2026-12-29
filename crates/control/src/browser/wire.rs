//! In the place of `wire`: in a browser there are no other programs, so the boards that can be reached are those of this one.
use crate::session::{Session, Watch};
use host::time::Duration;
use project::Known;
pub use project::plain;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

static NAMES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn names() -> MutexGuard<'static, BTreeSet<String>> {
    NAMES.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn keep_apart() {}

pub fn known() -> Result<Known, String> {
    Known::usual()
}

pub fn running() -> Vec<String> {
    names().iter().cloned().collect()
}

/// A board of this program, for as long as it runs.
pub struct Served(String);

impl Served {
    pub fn new(name: &str, _: &Session, _: Option<String>) -> Result<Self, String> {
        names().insert(name.to_owned());
        Ok(Self(name.to_owned()))
    }
    pub fn idle(&self) -> Duration {
        Duration::ZERO
    }
}
impl Drop for Served {
    fn drop(&mut self) {
        names().remove(&self.0);
    }
}

pub fn follow(name: &str) -> Result<Arc<Watch>, String> {
    Err(format!("no other program runs {name}"))
}

/// `Desk` asks its own boards itself, so this only knows whether there is one.
#[derive(Clone)]
pub struct Remote(String);

impl Remote {
    pub fn connect(name: &str) -> Result<Self, String> {
        let is_there = names().contains(name);
        is_there.then(|| Self(name.to_owned())).ok_or_else(|| format!("no board called {name} is running; `load` starts one"))
    }
    pub fn about(name: &str) -> Option<Value> {
        Self::connect(name).ok().map(|remote| json!({ "board": remote.0, "page": null }))
    }
    pub fn wait_for_the_end(&self) {}
    pub fn call(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
        Err(format!("{} does not answer any more", self.0))
    }
}
