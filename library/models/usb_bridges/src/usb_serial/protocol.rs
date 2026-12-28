//! How the computer talks to a USB to serial converter: descriptors and requests, for the drivers of any system.
//!
//! - `cp210x`: Silicon Labs, application note AN571.
//! - `ch34x`: WCH publishes nothing; these are the requests that the drivers of Linux and of the BSDs make.
//! - `cdc_acm`: the standard class for serial ports, USB PSTN 1.2.
use board::{Control, Figures};
use serde_json::Value;

const ENGLISH: u16 = 0x0409;

/// Clock of the baud rate generators: AN571, `SET_BAUDDIV`, and the one that makes the `CH34x` divisors come out right.
const CP210X_CLOCK: u32 = 3_686_400;
const CH34X_CLOCK: u32 = 48_000_000;

const BULK: u8 = 2;
const INTERRUPT: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Cp210x,
    Ch34x,
    CdcAcm,
}

/// What a request changes in the chip, once it has its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Order {
    /// The computer uses the port, or not.
    Open(bool),
    Baud(u32),
    Dtr(bool),
    Rts(bool),
    Break(bool),
    PurgeToBoard,
    PurgeToComputer,
}

pub(super) struct Protocol {
    kind: Kind,
    device: Vec<u8>,
    configuration: Vec<u8>,
    /// Manufacturer, product, serial number. An empty one does not exist.
    texts: [String; 3],
    /// Endpoints for data, and the one that tells about the modem lines (0 for none).
    pub input: u8,
    pub output: u8,
    pub status: u8,
    pub packet: usize,
    part_number: u8,

    pub orders: Vec<Order>,
    // what the computer has set and can ask for
    baud: u32,
    /// `CP210x`: `SET_LINE_CTL`. CDC: the last three bytes of the line coding.
    format: [u8; 3],
    lines: [bool; 2],
    flow: [u8; 16],
    /// `CH34x`
    registers: [u8; 256],
}

fn interface(number: u8, class: [u8; 3], endpoints: &[(u8, u8, u8)]) -> Vec<u8> {
    let mut out = vec![9, 4, number, 0, endpoints.len() as u8, class[0], class[1], class[2], 0];
    for (address, kind, packet) in endpoints {
        // an interrupt endpoint is asked every millisecond
        out.extend([7, 5, *address, *kind, *packet, 0, u8::from(*kind == INTERRUPT)]);
    }
    out
}

impl Protocol {
    /// `None` when the entry names no protocol.
    pub fn new(figures: &Figures) -> Option<Self> {
        let kind = match figures.value("protocol").and_then(Value::as_str)? {
            "cp210x" => Kind::Cp210x,
            "ch34x" => Kind::Ch34x,
            "cdc_acm" => Kind::CdcAcm,
            _ => return None,
        };
        let text = |key: &str| figures.value(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let texts = ["manufacturer", "product", "serial_number"].map(text);
        let [vendor, product] = figures.range("usb_id").map(|id| (id as u16).to_le_bytes());
        let release = (figures.number("release") as u16).to_le_bytes();
        let (class, input, output, status, packet, interfaces) = match kind {
            Kind::Cp210x => {
                let ends = [(0x81, BULK, 64), (0x01, BULK, 64)];
                ([0; 3], 0x81, 0x01, 0, 64, vec![interface(0, [0xFF, 0, 0], &ends)])
            }
            Kind::Ch34x => {
                let ends = [(0x82, BULK, 32), (0x02, BULK, 32), (0x81, INTERRUPT, 8)];
                ([0xFF, 0, 0], 0x82, 0x02, 0x81, 32, vec![interface(0, [0xFF, 1, 2], &ends)])
            }
            Kind::CdcAcm => {
                // CDC 1.2, 5.2.3: header, call management, abstract control, union
                let functions = vec![5, 0x24, 0, 0x10, 0x01, 5, 0x24, 1, 0, 1, 4, 0x24, 2, 6, 5, 0x24, 6, 0, 1];
                let mut control = interface(0, [2, 2, 1], &[(0x83, INTERRUPT, 16)]);
                control.splice(9..9, functions);
                let data = interface(1, [0x0A, 0, 0], &[(0x02, BULK, 64), (0x82, BULK, 64)]);
                ([2, 0, 0], 0x82, 0x02, 0x83, 64, vec![control, data])
            }
        };
        let index = |which: usize| if texts[which].is_empty() { 0 } else { which as u8 + 1 };
        let head = [&[18, 1, 0x10, 0x01][..], &class, &[64], &vendor, &product, &release];
        let device = [head.concat(), vec![index(0), index(1), index(2), 1]].concat();
        let rest = interfaces.concat();
        let [low, high] = (rest.len() as u16 + 9).to_le_bytes();
        // powered from the bus, 100 mA
        let configuration = [vec![9, 2, low, high, interfaces.len() as u8, 1, 0, 0x80, 50], rest].concat();
        let part_number = figures.number("part_number") as u8;
        Some(Self {
            kind,
            device,
            configuration,
            texts,
            input,
            output,
            status,
            packet,
            part_number,
            orders: Vec::new(),
            baud: 115_200,
            format: [0, 0, 8],
            lines: [false; 2],
            flow: [0; 16],
            registers: [0; 256],
        })
    }

    fn descriptor(&self, kind: u8, index: u8) -> Option<Vec<u8>> {
        match (kind, index) {
            (1, 0) => Some(self.device.clone()),
            (2, 0) => Some(self.configuration.clone()),
            (3, 0) => Some([vec![4, 3], ENGLISH.to_le_bytes().to_vec()].concat()),
            (3, 1..=3) => self.texts.get(usize::from(index) - 1).filter(|text| !text.is_empty()).map(|text| {
                let units: Vec<u8> = text.encode_utf16().take(126).flat_map(u16::to_le_bytes).collect();
                [vec![units.len() as u8 + 2, 3], units].concat()
            }),
            _ => None,
        }
    }

    fn set_line(&mut self, which: usize, on: bool) {
        self.lines[which] = on;
        self.orders.push(if which == 0 { Order::Dtr(on) } else { Order::Rts(on) });
    }
    fn set_baud(&mut self, baud: u32) {
        if baud > 0 {
            self.baud = baud;
            self.orders.push(Order::Baud(baud));
        }
    }

    /// `modem`: the lines from the other side, CTS, DSR, RI and DCD, true when active. `queued`: characters on their way to the computer and to the board.
    pub fn control(&mut self, setup: [u8; 8], data: &[u8], modem: [bool; 4], queued: [usize; 2]) -> Control {
        let [kind, request, a, b, c, d, e, f] = setup;
        let [value, index, length] = [[a, b], [c, d], [e, f]].map(u16::from_le_bytes);
        let answer = match (kind & 0x60 != 0, self.kind) {
            (false, _) => match (kind, request) {
                (0x80..=0x82, 0) => Some(vec![0, 0]),
                (0x00..=0x02, 1 | 3) | (0x00, 5) | (0x01, 11) => Some(Vec::new()),
                (0x80, 6) => self.descriptor(b, a),
                (0x80, 8) => Some(vec![1]),
                (0x81, 10) => Some(vec![0]),
                (0x00, 9) => {
                    // a CP210x has a request that opens the port
                    self.orders.push(Order::Open(value != 0 && self.kind != Kind::Cp210x));
                    Some(Vec::new())
                }
                _ => None,
            },
            (true, Kind::Cp210x) => self.cp210x(request, value, data, modem, queued),
            (true, Kind::Ch34x) => self.ch34x(request, value, index, modem),
            (true, Kind::CdcAcm) => self.cdc_acm(request, value, data),
        };
        match answer {
            Some(mut data) => {
                data.truncate(usize::from(length));
                Control::Done(data)
            }
            None => Control::Stall,
        }
    }

    fn cp210x(&mut self, request: u8, value: u16, data: &[u8], modem: [bool; 4], queued: [usize; 2]) -> Option<Vec<u8>> {
        let word = |at: usize| data.get(at..at + 4).and_then(|bytes| bytes.try_into().ok()).map(u32::from_le_bytes);
        match request {
            0x00 => self.orders.push(Order::Open(value & 1 != 0)), // IFC_ENABLE
            0x01 => self.set_baud(CP210X_CLOCK / u32::from(value.max(1))),
            0x03 => [self.format[0], self.format[1]] = value.to_le_bytes(), // SET_LINE_CTL
            0x04 => return Some(self.format[..2].to_vec()),
            0x05 => self.orders.push(Order::Break(value & 1 != 0)),
            0x07 => {
                // SET_MHS: levels in the low byte, which of them count in the high one
                for line in 0..2 {
                    if value >> (8 + line) & 1 != 0 {
                        self.set_line(line, value >> line & 1 != 0);
                    }
                }
            }
            0x08 => {
                let [cts, dsr, ri, dcd] = modem;
                let bits = [(self.lines[0], 0), (self.lines[1], 1), (cts, 4), (dsr, 5), (ri, 6), (dcd, 7)];
                return Some(vec![bits.iter().fold(0, |byte, (on, bit)| byte | u8::from(*on) << bit)]);
            }
            0x10 => {
                // GET_COMM_STATUS: errors, reasons to hold, characters to the computer and from it, three flags
                let mut status = vec![0; 19];
                status[8..12].copy_from_slice(&(queued[0] as u32).to_le_bytes());
                status[12..16].copy_from_slice(&(queued[1] as u32).to_le_bytes());
                return Some(status);
            }
            0x12 => {
                if value & 0b0101 != 0 {
                    self.orders.push(Order::PurgeToBoard);
                }
                if value & 0b1010 != 0 {
                    self.orders.push(Order::PurgeToComputer);
                }
                // the CP2102N forgets its flow control too, AN571 5.27
                if (0x20..=0x22).contains(&self.part_number) {
                    self.flow = [0; 16];
                }
            }
            0x13 => {
                self.flow = data.try_into().ok()?;
                // what DTR and RTS do: 0 off, 1 on, 2 flow control, for which there is always room here
                self.set_line(0, word(0)? & 3 != 0);
                self.set_line(1, word(4)? >> 6 & 3 != 0);
            }
            0x14 => return Some(self.flow.to_vec()),
            0x1D => return Some(self.baud.to_le_bytes().to_vec()),
            0x1E => self.set_baud(word(0)?),
            0x09 | 0x0A | 0x0B | 0x0D | 0x19 => {} // special characters and events
            0x11 => {}                             // RESET, "the device will ignore this command"
            0xFF => {
                return match value {
                    0x370B => Some(vec![self.part_number, 0]),
                    0x0010 => Some(vec![1, 0, 8]), // firmware of a CP2102N
                    _ => None,
                };
            }
            _ => return None,
        }
        Some(Vec::new())
    }

    fn ch34x(&mut self, request: u8, value: u16, index: u16, modem: [bool; 4]) -> Option<Vec<u8>> {
        // lines from the other side are low when active, here too
        let status = 0x90 | (0..4).fold(0, |byte, line| byte | u8::from(!modem[line]) << line);
        match request {
            0x5F => return Some(vec![0x31, 0]), // version of the chip
            0xA1 => {}
            0xA4 => {
                for (line, bit) in [(0, 5), (1, 6)] {
                    self.set_line(line, value >> bit & 1 == 0);
                }
            }
            0x95 => {
                let read = |register: u8| if register == 0x06 { status } else { self.registers[usize::from(register)] };
                return Some(value.to_le_bytes().map(read).to_vec());
            }
            0x9A => {
                let registers = value.to_le_bytes();
                for (register, value) in registers.into_iter().zip(index.to_le_bytes()) {
                    self.registers[usize::from(register)] = value;
                }
                if registers.contains(&0x12) {
                    // prescaler: 48 MHz / 2^(12 - 3 ps - fact) / divisor
                    let (prescaler, divisor) = (self.registers[0x12], 0x100 - u32::from(self.registers[0x13]));
                    let shift = 12 - 3 * u32::from(prescaler & 3) - u32::from(prescaler >> 2 & 1);
                    self.set_baud((CH34X_CLOCK >> shift) / divisor);
                }
                if registers.contains(&0x05) {
                    self.orders.push(Order::Break(self.registers[0x05] & 1 == 0));
                }
            }
            _ => return None,
        }
        Some(Vec::new())
    }
    /// What the status endpoint says when a line from the other side has moved.
    pub fn status_message(&self, modem: [bool; 4]) -> Vec<u8> {
        if self.kind == Kind::Ch34x {
            let lines = (0..4).fold(0, |byte, line| byte | u8::from(!modem[line]) << line);
            return vec![0x08, 0x7D, 0x90 | lines, 0xEE];
        }
        // PSTN 1.2, 6.5.4, SERIAL_STATE: DCD, DSR, ring
        let [_, dsr, ri, dcd] = modem;
        let lines = u8::from(dcd) | u8::from(dsr) << 1 | u8::from(ri) << 3;
        vec![0xA1, 0x20, 0, 0, 0, 0, 2, 0, lines, 0]
    }

    fn cdc_acm(&mut self, request: u8, value: u16, data: &[u8]) -> Option<Vec<u8>> {
        match request {
            0x20 => {
                let coding: [u8; 7] = data.try_into().ok()?;
                self.format = [coding[4], coding[5], coding[6]];
                self.set_baud(u32::from_le_bytes([coding[0], coding[1], coding[2], coding[3]]));
            }
            0x21 => return Some([&self.baud.to_le_bytes()[..], &self.format].concat()),
            0x22 => {
                self.set_line(0, value & 1 != 0);
                self.set_line(1, value & 2 != 0);
            }
            0x23 => self.orders.push(Order::Break(value != 0)),
            _ => return None,
        }
        Some(Vec::new())
    }
}
