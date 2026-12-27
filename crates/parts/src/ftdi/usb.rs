//! The USB side: descriptors of a chip without configuration EEPROM, the standard requests and those of FTDI. What the
//! requests mean is known from the drivers that send them: Linux `ftdi_sio.h`, libftdi and pyftdi.
use board::Control;
use library::Figures;
use serde_json::Value;

/// Standard requests, USB 2.0 table 9-4.
const GET_STATUS: u8 = 0;
const CLEAR_FEATURE: u8 = 1;
const SET_FEATURE: u8 = 3;
const SET_ADDRESS: u8 = 5;
const GET_DESCRIPTOR: u8 = 6;
const GET_CONFIGURATION: u8 = 8;
const SET_CONFIGURATION: u8 = 9;
const GET_INTERFACE: u8 = 10;
const SET_INTERFACE: u8 = 11;

const ENGLISH: u16 = 0x0409;

pub(super) struct Identity {
    vendor: u16,
    product: u16,
    release: u16,
    /// Manufacturer, product, serial number. An empty one does not exist.
    strings: [String; 3],
    max_milliamps: u16,
    remote_wakeup: bool,
    /// Of a bulk endpoint; 512 means high speed.
    pub packet: usize,
    interfaces: u8,
}

/// What a request changes in the chip, once it has its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Order {
    Configure(bool),
    Reset(u8),
    PurgeToChip(u8),
    PurgeToHost(u8),
    Lines(u8, u16),
    Flow(u8, u8, u16),
    /// Low half of the divisor, then the index as sent.
    Baud(u8, u16, u16),
    Format(u8, u16),
    Event(u8, u16),
    Latency(u8, u8),
    Mode(u8, u8, u8),
}
/// An answer that depends on the chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Question {
    Status(u8),
    Latency(u8),
    Pins(u8),
}
pub(super) enum Reply {
    Now(Control),
    Do(Order),
    Ask(Question),
}

fn string(text: &str) -> Vec<u8> {
    let units: Vec<u8> = text.encode_utf16().take(126).flat_map(u16::to_le_bytes).collect();
    let mut out = vec![units.len() as u8 + 2, 3];
    out.extend(units);
    out
}

impl Identity {
    pub fn new(figures: &Figures, interfaces: u8) -> Self {
        let text = |key: &str| figures.value(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let [vendor, product] = figures.range("usb_id").map(|id| id as u16);
        Self {
            vendor,
            product,
            release: figures.number("release") as u16,
            strings: ["manufacturer", "product", "serial_number"].map(text),
            max_milliamps: figures.number("max_milliamps") as u16,
            remote_wakeup: figures.value("remote_wakeup").and_then(Value::as_bool) == Some(true),
            packet: figures.number("packet") as usize,
            interfaces,
        }
    }
    pub fn is_high_speed(&self) -> bool {
        self.packet > 64
    }
    /// Index of a string, 0 when there is none.
    fn index(&self, which: usize) -> u8 {
        if self.strings[which].is_empty() { 0 } else { which as u8 + 1 }
    }

    fn device(&self) -> Vec<u8> {
        let mut out = vec![18, 1, 0x00, 0x02, 0, 0, 0, 64];
        for word in [self.vendor, self.product, self.release] {
            out.extend(word.to_le_bytes());
        }
        out.extend([self.index(0), self.index(1), self.index(2), 1]);
        out
    }
    /// USB 2.0, 9.6.2: what the device would be at the other speed.
    fn qualifier(&self) -> Option<Vec<u8>> {
        self.is_high_speed().then(|| vec![10, 6, 0x00, 0x02, 0, 0, 0, 64, 1, 0])
    }
    fn configuration(&self) -> Vec<u8> {
        let total = 9 + 23 * u16::from(self.interfaces);
        let [low, high] = total.to_le_bytes();
        // always powered from the bus, as a new chip says it is
        let attributes = 0x80 | u8::from(self.remote_wakeup) << 5;
        let mut out = vec![9, 2, low, high, self.interfaces, 1, 0, attributes, (self.max_milliamps / 2) as u8];
        let [low, high] = (self.packet as u16).to_le_bytes();
        for interface in 0..self.interfaces {
            out.extend([9, 4, interface, 0, 2, 0xFF, 0xFF, 0xFF, self.index(1)]);
            out.extend([7, 5, 0x81 + 2 * interface, 2, low, high, 0]);
            out.extend([7, 5, 0x02 + 2 * interface, 2, low, high, 0]);
        }
        out
    }
    fn descriptor(&self, kind: u8, index: u8) -> Option<Vec<u8>> {
        match (kind, index) {
            (1, 0) => Some(self.device()),
            (2, 0) => Some(self.configuration()),
            (3, 0) => Some([vec![4, 3], ENGLISH.to_le_bytes().to_vec()].concat()),
            (3, 1..=3) => self.strings.get(usize::from(index) - 1).filter(|text| !text.is_empty()).map(|text| string(text)),
            (6, 0) => self.qualifier(),
            _ => None,
        }
    }

    /// Whom a request is for: ports count from 1, and 0 stands for the first.
    fn port(&self, index: u16) -> Option<u8> {
        let port = (index as u8).saturating_sub(1);
        (port < self.interfaces).then_some(port)
    }

    pub fn answer(&self, setup: [u8; 8], configured: bool) -> Reply {
        let [kind, request, ..] = setup;
        let [value, index, length] = [2, 4, 6].map(|at| u16::from_le_bytes([setup[at], setup[at + 1]]));
        let done = |mut data: Vec<u8>| {
            data.truncate(usize::from(length));
            Reply::Now(Control::Done(data))
        };
        let stall = Reply::Now(Control::Stall);
        let known = if kind & 0x60 == 0 {
            match request {
                GET_DESCRIPTOR => {
                    let [index, kind] = value.to_le_bytes();
                    self.descriptor(kind, index).map(done)
                }
                SET_CONFIGURATION => (value <= 1).then_some(Reply::Do(Order::Configure(value == 1))),
                GET_CONFIGURATION => Some(done(vec![u8::from(configured)])),
                GET_STATUS => Some(done(vec![0, 0])),
                GET_INTERFACE => Some(done(vec![0])),
                SET_INTERFACE => (value == 0).then(|| done(Vec::new())),
                CLEAR_FEATURE | SET_FEATURE | SET_ADDRESS => Some(done(Vec::new())),
                _ => None,
            }
        } else if kind & 0x60 == 0x40 {
            self.vendor(kind & 0x80 != 0, request, value, index)
        } else {
            None
        };
        known.unwrap_or(stall)
    }

    fn vendor(&self, reads: bool, request: u8, value: u16, index: u16) -> Option<Reply> {
        let port = self.port(index);
        let [low, high] = value.to_le_bytes();
        let nothing = || Reply::Now(Control::Done(Vec::new()));
        if reads {
            return Some(Reply::Ask(match request {
                0x05 => Question::Status(port?),
                0x0A => Question::Latency(port?),
                0x0C => Question::Pins(port?),
                // no EEPROM: its data line is pulled up, so every word reads as ones, like a blank one
                0x90 => return Some(Reply::Now(Control::Done(vec![0xFF, 0xFF]))),
                _ => return None,
            }));
        }
        Some(Reply::Do(match request {
            0x00 => match value {
                0 => Order::Reset(port?),
                1 => Order::PurgeToChip(port?),
                2 => Order::PurgeToHost(port?),
                _ => return None,
            },
            0x01 => Order::Lines(port?, value),
            0x02 => Order::Flow(port?, (index >> 8) as u8, value),
            0x03 => Order::Baud(port?, value, index),
            0x04 => Order::Format(port?, value),
            0x06 => Order::Event(port?, value),
            0x09 => Order::Latency(port?, low),
            0x0B => Order::Mode(port?, high, low),
            // error character, and writing to an EEPROM that is not there
            0x07 | 0x91 | 0x92 => return Some(nothing()),
            _ => return None,
        }))
    }
}

/// Speed of the UART behind a divisor. Its fraction is in eighths, in an order of its own.
///
/// The low 14 bits divide 3 MHz, or 12 MHz when bit 17 says so (H series only). Bits 14, 15 and 16 are the fraction;
/// 0 and 1 stand for 1 and 1.5. The FT232R datasheet has the formula and the eighths; their codes and the 12 MHz clock
/// are as pyftdi and Linux `ftdi_sio` send them.
pub(super) fn baud(value: u16, high: u16, high_speed: bool) -> u32 {
    const EIGHTHS: [u32; 8] = [0, 4, 2, 1, 3, 5, 6, 7];
    let clock = if high_speed && high & 2 != 0 { 12_000_000 } else { 3_000_000 };
    let eighths = match (value, high & 1) {
        (0, 0) => 8,
        (1, 0) => 12,
        _ => u32::from(value & 0x3FFF) * 8 + EIGHTHS[usize::from(value >> 14 | (high & 1) << 2)],
    };
    (clock * 8 + eighths / 2) / eighths.max(1)
}
