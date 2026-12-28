//! In the place of `vhci` where there is none, as in a browser: no device gets out of this program.
use crate::{Acts, Board};
use std::path::PathBuf;

const WHY: &str = "only the installed BoardSim on Linux can plug the USB devices of a board into the computer";

/// There is none, so nobody ever gets one.
pub struct Hub(());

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
    pub acts: Option<Acts>,
}

pub struct Cables(());

impl Cables {
    pub fn new<'a>(_: Hub, _: &mut dyn Board, _: impl IntoIterator<Item = &'a str>) -> Self {
        Self(())
    }
    pub fn poll(&mut self, _: &mut dyn Board) -> bool {
        false
    }
    pub fn connections(&self) -> Vec<Connection> {
        Vec::new()
    }
    #[must_use]
    pub fn only_quiet(self) -> Self {
        self
    }
    pub fn let_all_in(&mut self) {}
    pub fn kept_out(&self) -> impl Iterator<Item = (&str, Acts)> {
        std::iter::empty()
    }
    pub fn take_change(&mut self) -> bool {
        false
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
