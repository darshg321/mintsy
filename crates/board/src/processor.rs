//! Chips that run a program, and the ways into a board from a computer: USB devices and serial ports.
use crate::{Fabric, Ns};
use serde_json::Value;

/// A chip that runs a program: a microcontroller, or an FPGA with its bitstream. It drives its pins through the
/// `Fabric` and hears about them through its own event queue.
///
/// A processor looks after its own supply, reset and boot pins, as the real chip does. It never reads the board file:
/// what it is wired to comes from the fabric.
pub trait Processor {
    /// Runs the chip, and the board with it, until the board clock reads `until`. `Err` means the program cannot go on
    /// (a CPU lockup); the board can still be inspected.
    ///
    /// The box is there to be swapped into the processor for the length of the call, so that peripherals reach the
    /// fabric without a detour. It must be swapped back on every way out.
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String>;
    /// Clock, resets, boot mode, load, pin map: `{"name","state","lockup","firmware",...}`.
    fn status(&self) -> Value;
    /// Its USB device port, when the chip has one.
    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        None
    }
    /// Serial ports a computer gets from this chip, counted from 0 until `None`.
    fn serial(&mut self, _index: usize) -> Option<&mut dyn SerialPort> {
        None
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// Data of the IN stage, empty for an OUT request.
    Done(Vec<u8>),
    Stall,
    /// Not answered yet; ask again after the board has run on.
    Later,
}

/// A USB device as the driver on the computer sees it: transfers, not packets. The bytes are queued; the chip works on
/// them as board time passes.
pub trait UsbFunction {
    /// The pull-up is on the bus and the bus reaches a computer (`UsbHost`) through the netlist.
    fn attached(&self) -> bool;
    fn control(&mut self, setup: [u8; 8], data: &[u8]) -> Control;
    /// Bytes accepted, 0 for NAK.
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize;
    /// `None` for NAK.
    fn bulk_in(&mut self, endpoint: u8, limit: usize) -> Option<Vec<u8>>;
}

/// A serial port as a terminal program on the computer sees it (`/dev/ttyUSB0`, `/dev/ttyACM0`).
pub trait SerialPort {
    /// What to call it, e.g. "U6 channel B".
    fn name(&self) -> String;
    /// The computer has recognised the device.
    fn ready(&self) -> bool;
    fn send(&mut self, data: &[u8]);
    fn take(&mut self) -> Vec<u8>;
    /// Opens or closes the port, or changes its settings. Ports without a real UART behind them ignore the speed.
    fn configure(&mut self, _line: Line) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub baud: u32,
    pub dtr: bool,
    pub rts: bool,
}
