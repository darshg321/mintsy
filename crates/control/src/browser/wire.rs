//! In the place of `wire`: in a browser there are no other programs, so all boards are those of this one.
use crate::session::Session;
use host::time::Duration;
use project::Known;
pub use project::plain;
use serde_json::{Map, Value};

pub fn keep_apart() {}

pub fn known() -> Result<Known, String> {
    Known::usual()
}

pub fn running() -> Vec<String> {
    Vec::new()
}

/// Nobody could reach it.
pub struct Served;

impl Served {
    pub fn new(_: &str, _: &Session, _: Option<String>) -> Result<Self, String> {
        Err("a browser offers its boards to nobody".into())
    }
    pub fn idle(&self) -> Duration {
        Duration::ZERO
    }
}

/// There is none.
#[derive(Clone)]
pub enum Remote {}

impl Remote {
    pub fn connect(name: &str) -> Result<Self, String> {
        Err(format!("no board called {name} is running; `load` starts one"))
    }
    pub fn about(_: &str) -> Option<Value> {
        None
    }
    pub fn wait_for_the_end(&self) {
        match *self {}
    }
    pub fn call(&self, _: &str, _: &Map<String, Value>) -> Result<Value, String> {
        match *self {}
    }
}
