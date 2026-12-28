//! A serial port of the computer, `/dev/ttyUSB0` or `/dev/ttyACM0`: what programs see of it, and what its driver works on.
use crate::Description;
use board::{Line, SerialPort};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Parity {
    #[default]
    None,
    Odd,
    Even,
    Mark,
    Space,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Flow {
    #[default]
    None,
    RtsCts,
    DtrDsr,
    XonXoff,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    pub baud: u32,
    /// 7 or 8.
    pub bits: u8,
    pub parity: Parity,
    pub two_stop: bool,
    pub flow: Flow,
    pub dtr: bool,
    pub rts: bool,
    pub sends_break: bool,
}

impl Default for Settings {
    fn default() -> Self {
        let (parity, flow) = (Parity::None, Flow::None);
        Self { baud: 9600, bits: 8, parity, two_stop: false, flow, dtr: true, rts: true, sends_break: false }
    }
}

/// Lines from the other side, true when active. All false for ports that do not tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modem {
    pub cts: bool,
    pub dsr: bool,
    pub ri: bool,
    pub dcd: bool,
}

#[derive(Debug)]
pub struct Port {
    /// "U6 channel B"
    pub name: String,
    /// "/dev/ttyUSB1"
    pub path: String,
    /// The part it belongs to, and which of its ports this is.
    pub part: String,
    pub index: usize,
    /// The USB device behind it, if that is known.
    pub device: Option<Description>,
    /// The device is there and its driver runs.
    pub ready: bool,
    pub settings: Settings,
    /// The chip has the settings. Whoever changes them clears this.
    pub settled: bool,
    /// A program uses it. A closed port hears nothing.
    pub open: bool,
    pub modem: Modem,
    pub to_board: VecDeque<u8>,
    pub from_board: VecDeque<u8>,
}

/// What a closed eye misses: a port keeps this much for a program that does not read.
const KEPT: usize = 1 << 20;

impl Port {
    pub(crate) fn new(name: String, path: String, part: &str, index: usize) -> Self {
        Self {
            name,
            path,
            part: part.to_owned(),
            index,
            device: None,
            ready: false,
            settings: Settings::default(),
            settled: false,
            open: false,
            modem: Modem::default(),
            to_board: VecDeque::new(),
            from_board: VecDeque::new(),
        }
    }
    /// Data for the program, from the driver.
    pub(crate) fn receive(&mut self, data: &[u8]) {
        self.from_board.extend(data);
        let surplus = self.from_board.len().saturating_sub(KEPT);
        self.from_board.drain(..surplus);
    }
}

impl SerialPort for Port {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn ready(&self) -> bool {
        self.ready
    }
    fn send(&mut self, data: &[u8]) {
        self.open = true;
        self.to_board.extend(data);
    }
    fn take(&mut self) -> Vec<u8> {
        self.from_board.drain(..).collect()
    }
    fn configure(&mut self, line: Line) {
        self.open = true;
        (self.settings.baud, self.settings.dtr, self.settings.rts) = (line.baud, line.dtr, line.rts);
    }
}
