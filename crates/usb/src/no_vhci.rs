//! In the place of `vhci` where there is none, as in a browser: no device gets out of this program.
use crate::Board;
use std::path::PathBuf;

const WHY: &str = "only the installed BoardSim on Linux can plug the USB devices of a board into the computer";

/// There is none.
pub enum Hub {}

impl Hub {
    pub fn open() -> Result<Self, String> {
        Err(WHY.into())
    }
}

/// A device and what the computer has made of it.
#[derive(Debug, Clone)]
pub struct Connection {
    pub reference: String,
    pub plugged: bool,
    pub files: Vec<PathBuf>,
    pub trouble: Option<String>,
}

/// None either.
pub enum Cables {}

impl Cables {
    pub fn new<'a>(hub: Hub, _: &mut dyn Board, _: impl IntoIterator<Item = &'a str>) -> Self {
        match hub {}
    }
    pub fn poll(&mut self, _: &mut dyn Board) -> bool {
        match *self {}
    }
    pub fn connections(&self) -> Vec<Connection> {
        match *self {}
    }
}

/// What an administrator has to do once.
pub struct Setup {
    pub steps: Vec<(String, String)>,
    pub undo: String,
}

pub fn setup(_: &str) -> Setup {
    Setup { steps: vec![(WHY.into(), String::new())], undo: String::new() }
}
