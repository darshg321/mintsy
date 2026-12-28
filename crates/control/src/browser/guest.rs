//! In the place of `guest`: a browser cannot start a program that has the board plugged in.
use crate::world::World;
use board::Ns;
use usb::{Board, Computer};

/// There is none.
pub enum Program {}

impl Program {
    pub fn is_running(&self) -> bool {
        match *self {}
    }
    pub fn step(&mut self, _: &mut dyn Board, _: Ns, _: bool) -> Option<Computer> {
        match *self {}
    }
}

impl World {
    pub fn has_program(&self) -> bool {
        self.program.is_some()
    }
    pub fn program_name(&self) -> &'static str {
        "no program"
    }
    pub fn computer_now(&self) -> &Computer {
        &self.computer
    }
    pub fn end_program(&mut self, _: &str) {}
}
