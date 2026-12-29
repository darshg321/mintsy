//! What a USB device says about itself. USB 2.0, chapter 9.
use crate::FRAME;
use crate::transfer::{Transfer, Trouble};
use board::{Ns, UsbFunction};

const ENGLISH: u16 = 0x0409;
const DEVICE: u8 = 1;
const CONFIGURATION: u8 = 2;
const STRING: u8 = 3;
const INTERFACE: u8 = 4;
const ENDPOINT: u8 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Endpoint {
    /// Bit 7 set: to the computer.
    pub address: u8,
    /// 2 = bulk, 3 = interrupt.
    pub kind: u8,
    pub packet: usize,
    /// How often an interrupt endpoint is asked, in the units of the descriptor.
    pub interval: u8,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interface {
    pub number: u8,
    pub alternate: u8,
    pub class: [u8; 3],
    pub endpoints: Vec<Endpoint>,
}

/// A device that has been configured.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Description {
    pub vendor: u16,
    pub product: u16,
    pub release: u16,
    pub class: [u8; 3],
    pub configurations: u8,
    pub manufacturer: String,
    pub name: String,
    pub serial: String,
    /// The device descriptor as the device sends it.
    pub device: Vec<u8>,
    /// The first configuration, as the device sends it, and its number.
    pub configuration: Vec<u8>,
    pub active: u8,
    pub interfaces: Vec<Interface>,
}

impl Description {
    /// Bulk packets of 512 bytes exist at high speed only.
    pub fn is_high_speed(&self) -> bool {
        self.interfaces.iter().flat_map(|i| &i.endpoints).any(|e| e.kind == 2 && e.packet == 512)
    }
    fn endpoint(&self, address: u8) -> Option<&Endpoint> {
        self.interfaces.iter().flat_map(|i| &i.endpoints).find(|e| e.address == address)
    }
    /// Size of an endpoint's packets, 64 when nobody knows.
    pub fn packet(&self, endpoint: u8) -> usize {
        self.endpoint(endpoint).map_or(64, |e| e.packet)
    }
    /// Time between two packets of an interrupt endpoint, 0 for all others. USB 2.0, table 9-13: milliseconds at full speed,
    /// a power of two in microframes at high speed.
    pub fn pause(&self, endpoint: u8) -> Ns {
        match self.endpoint(endpoint) {
            Some(Endpoint { kind: 3, interval, .. }) if self.is_high_speed() => FRAME << interval.clamp(&1, &16).wrapping_sub(1),
            Some(Endpoint { kind: 3, interval, .. }) => Ns::from(*interval).max(1) * 1_000_000,
            _ => 0,
        }
    }

    fn read_device(&mut self, data: &[u8]) -> [u8; 3] {
        let byte = |at: usize| data.get(at).copied().unwrap_or(0);
        let word = |at: usize| u16::from_le_bytes([byte(at), byte(at + 1)]);
        self.class = [4, 5, 6].map(byte);
        (self.vendor, self.product, self.release) = (word(8), word(10), word(12));
        self.configurations = byte(17);
        [14, 15, 16].map(byte)
    }
    fn read_configuration(&mut self, data: Vec<u8>) {
        self.active = data.get(5).copied().unwrap_or(0);
        self.interfaces = interfaces(&data);
        self.configuration = data;
    }
}

/// The descriptors in a configuration, one after the other. Each starts with its length and kind.
pub(crate) fn descriptors(configuration: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut rest = configuration;
    std::iter::from_fn(move || {
        let length = usize::from(*rest.first()?);
        let item = rest.get(..length).filter(|_| length >= 2)?;
        rest = &rest[length..];
        Some(item)
    })
}

/// What a configuration, as the device sends it, says about interfaces and endpoints.
pub(crate) fn interfaces(configuration: &[u8]) -> Vec<Interface> {
    let mut found: Vec<Interface> = Vec::new();
    for item in descriptors(configuration) {
        match (item[1], item) {
            (INTERFACE, [_, _, number, alternate, _, class, subclass, protocol, ..]) => found.push(Interface {
                number: *number,
                alternate: *alternate,
                class: [*class, *subclass, *protocol],
                endpoints: Vec::new(),
            }),
            (ENDPOINT, [_, _, address, attributes, low, high, interval, ..]) => {
                if let Some(interface) = found.last_mut() {
                    let packet = usize::from(u16::from_le_bytes([*low, *high]) & 0x7FF);
                    interface.endpoints.push(Endpoint { address: *address, kind: attributes & 3, packet, interval: *interval });
                }
            }
            _ => {}
        }
    }
    found
}

fn get(kind: u8, index: u8, language: u16, length: u16) -> Transfer {
    let ([a, b], [c, d]) = (language.to_le_bytes(), length.to_le_bytes());
    Transfer::Control { setup: [0x80, 6, index, kind, a, b, c, d], data: Vec::new() }
}

#[derive(Debug, Clone, Copy)]
enum Question {
    Device,
    /// Its length first, then all of it.
    Header,
    Configuration,
    /// 0 to 2: manufacturer, product, serial number.
    Text(usize),
    Configure,
}

/// The questions a computer asks a new device, one after the other.
#[derive(Debug)]
pub(crate) struct Enumeration {
    question: Question,
    transfer: Transfer,
    texts: [u8; 3],
    found: Description,
}

impl Enumeration {
    pub fn new() -> Self {
        let transfer = get(DEVICE, 0, 0, 18);
        Self { question: Question::Device, transfer, texts: [0; 3], found: Description::default() }
    }
    fn ask(&mut self, question: Question, transfer: Transfer) {
        (self.question, self.transfer) = (question, transfer);
    }
    /// The next text that the device has, else the last step.
    fn ask_text(&mut self, from: usize) {
        if let Some(which) = (from..3).find(|which| self.texts[*which] != 0) {
            self.ask(Question::Text(which), get(STRING, self.texts[which], ENGLISH, 255));
        } else {
            let setup = [0x00, 9, self.found.active, 0, 0, 0, 0, 0];
            self.ask(Question::Configure, Transfer::Control { setup, data: Vec::new() });
        }
    }

    pub fn poll(&mut self, device: &mut dyn UsbFunction) -> Option<Result<Description, Trouble>> {
        loop {
            let answer = match (self.transfer.poll(device)?, self.question) {
                (Ok(data), _) => data,
                // a device without a text is no broken device
                (Err(Trouble::Stall), Question::Text(_)) => Vec::new(),
                (Err(trouble), _) => return Some(Err(trouble)),
            };
            match self.question {
                Question::Device => {
                    self.texts = self.found.read_device(&answer);
                    self.found.device = answer;
                    self.ask(Question::Header, get(CONFIGURATION, 0, 0, 9));
                }
                Question::Header => {
                    let length = answer.get(2..4).map_or(9, |total| u16::from_le_bytes([total[0], total[1]]));
                    self.ask(Question::Configuration, get(CONFIGURATION, 0, 0, length));
                }
                Question::Configuration => {
                    self.found.read_configuration(answer);
                    self.ask_text(0);
                }
                Question::Text(which) => {
                    let (units, _) = answer.get(2..).unwrap_or_default().as_chunks::<2>();
                    let units: Vec<u16> = units.iter().map(|unit| u16::from_le_bytes(*unit)).collect();
                    let text = String::from_utf16_lossy(&units);
                    match which {
                        0 => self.found.manufacturer = text,
                        1 => self.found.name = text,
                        _ => self.found.serial = text,
                    }
                    self.ask_text(which + 1);
                }
                Question::Configure => return Some(Ok(std::mem::take(&mut self.found))),
            }
        }
    }
}
