//! A serial port of the computer, `/dev/ttyUSB0` or `/dev/ttyACM0`: what programs see of it, and what its driver works on.
use crate::Description;
use board::{Control, Line, SerialPort, UsbFunction};
use std::collections::VecDeque;

/// In the order in which all chips and drivers number them, from 0 on.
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
/// Bytes that a driver asks a device for at a time.
pub(crate) const READ: usize = 4096;

/// What a driver wants from the control endpoint, one after the other.
#[derive(Debug, Default)]
pub(crate) struct Requests(VecDeque<([u8; 8], Vec<u8>)>);

impl Requests {
    pub fn ask(&mut self, kind: u8, request: u8, value: u16, index: u16, data: Vec<u8>) {
        let ([a, b], [c, d], [e, f]) = (value.to_le_bytes(), index.to_le_bytes(), (data.len() as u16).to_le_bytes());
        self.0.push_back(([kind, request, a, b, c, d, e, f], data));
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// True once the device has answered all of them.
    pub fn send(&mut self, device: &mut dyn UsbFunction) -> bool {
        while let Some((setup, data)) = self.0.front() {
            if device.control(*setup, data) == Control::Later {
                return false;
            }
            self.0.pop_front();
        }
        true
    }
}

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
    /// What the device has for the program, from an endpoint with packets of this size.
    pub(crate) fn read_from(&mut self, device: &mut dyn UsbFunction, endpoint: u8, packet: usize) {
        while let Some(data) = device.bulk_in(endpoint, READ) {
            self.receive(&data);
            if data.is_empty() || !data.len().is_multiple_of(packet) {
                break;
            }
        }
    }
    /// What the program wrote, as much of it as the device takes.
    pub(crate) fn write_to(&mut self, device: &mut dyn UsbFunction, endpoint: u8) {
        if !self.to_board.is_empty() {
            let sent = device.bulk_out(endpoint, self.to_board.make_contiguous());
            self.to_board.drain(..sent.min(self.to_board.len()));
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
