//! What the computer at the other end of the cable does: it finds USB devices, drives serial chips and programmers, and
//! lets real programs use the simulated devices.
//!
//! Everything here happens in board time. Nothing waits for the clock on the wall.
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod acts;
mod bridge;
mod cdc_acm;
mod computer;
mod descriptors;
#[cfg(all(target_os = "linux", target_endian = "little", target_pointer_width = "64"))]
pub mod exec;
mod ftdi_sio;
mod jobs;
#[cfg(target_os = "linux")]
mod pace;
mod port;
mod program;
#[cfg(target_os = "linux")]
mod sleep;
mod transfer;
pub mod usbip;
#[cfg(target_os = "linux")]
pub mod vhci;
#[cfg(not(target_os = "linux"))]
#[path = "no_vhci.rs"]
pub mod vhci;
#[cfg(target_os = "linux")]
mod watchdog;

pub use acts::Acts;
pub use computer::Computer;
pub use descriptors::{Description, Endpoint, Interface};
pub use jobs::Ending;
pub use port::{Flow, Modem, Parity, Port, Settings};
pub use program::{Pins, Programmer, load_programs};
pub use transfer::{Transfer, Trouble, control, find, read, write};

use board::{Fabric, Ns, SerialPort, UsbFunction};
use machine::Machine;

/// How often a computer looks after its transfers: a microframe of high-speed USB.
pub const FRAME: Ns = 125_000;
/// And how long the board runs at a time while nobody uses its devices.
const QUIET: Ns = 1_000_000;

/// A board that computers can be plugged into, and the only way for them to let time pass.
pub trait Board {
    fn now(&self) -> Ns;
    /// `Err` when nothing on the board can go on.
    fn run_for(&mut self, ns: Ns) -> Result<(), String>;
    /// Uses the USB device port of a part. False when it has none.
    fn usb(&mut self, reference: &str, action: &mut dyn FnMut(&mut dyn UsbFunction)) -> bool;
    /// Uses a serial port that a part offers without a USB side of its own. False when there is none.
    fn serial(&mut self, reference: &str, index: usize, action: &mut dyn FnMut(&mut dyn SerialPort)) -> bool;
}

impl Board for Machine {
    fn now(&self) -> Ns {
        Self::now(self)
    }
    fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        Self::run_for(self, ns)
    }
    fn usb(&mut self, reference: &str, action: &mut dyn FnMut(&mut dyn UsbFunction)) -> bool {
        Self::usb(self, reference, action).is_some()
    }
    fn serial(&mut self, reference: &str, index: usize, action: &mut dyn FnMut(&mut dyn SerialPort)) -> bool {
        Self::serial(self, reference, index, action).is_some()
    }
}

/// Parts without a processor, for tests.
impl Board for Fabric {
    fn now(&self) -> Ns {
        Self::now(self)
    }
    fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        self.advance_to(Self::now(self) + ns);
        Ok(())
    }
    fn usb(&mut self, reference: &str, action: &mut dyn FnMut(&mut dyn UsbFunction)) -> bool {
        Self::usb(self, reference, action).is_some()
    }
    fn serial(&mut self, reference: &str, index: usize, action: &mut dyn FnMut(&mut dyn SerialPort)) -> bool {
        Self::serial(self, reference, index, action).is_some()
    }
}
