//! What all USB devices have in common: endpoint 0 with the standard requests, data toggles and halts.
use board::{Ns, UsbPacket, UsbReply, UsbToken};

/// 9.3
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Setup {
    pub kind: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl Setup {
    fn parse(data: &[u8]) -> Option<Self> {
        let [kind, request, v0, v1, i0, i1, l0, l1] = *<&[u8; 8]>::try_from(data).ok()?;
        let (value, index) = (u16::from_le_bytes([v0, v1]), u16::from_le_bytes([i0, i1]));
        Some(Self { kind, request, value, index, length: u16::from_le_bytes([l0, l1]) })
    }
    fn is_in(self) -> bool {
        self.kind & 0x80 != 0
    }
}

/// The part of a device that makes it a keyboard or a disk.
pub(crate) trait Function {
    /// The descriptors, 9.6: device, configuration with everything in it, and what the interface has (HID, report).
    fn descriptor(&self, kind: u8, interface: bool) -> Option<Vec<u8>>;
    /// String descriptors from number 1 on.
    fn string(&self, index: u8) -> Option<String>;
    fn reset(&mut self);
    /// A class request. `Some` with the data to send, empty for a request without; `None` for a stall.
    fn request(&mut self, setup: Setup, data: &[u8], now: Ns) -> Option<Vec<u8>>;
    /// What an endpoint has to send, `None` for a NAK.
    fn offer(&mut self, endpoint: u8, now: Ns) -> Option<Vec<u8>>;
    /// False for a stall.
    fn accept(&mut self, _endpoint: u8, _data: &[u8], _now: Ns) -> bool {
        false
    }
}

/// Where a control transfer stands, 8.5.3.
enum Control {
    Idle,
    /// Data to the host; how much has gone, and whether a short packet ended it.
    Send {
        data: Vec<u8>,
        sent: usize,
        over: bool,
    },
    /// Data from the host.
    Receive {
        setup: Setup,
        data: Vec<u8>,
    },
    /// The empty packet that ends a transfer without data to the host. An address counts only after it.
    Finish {
        address: Option<u8>,
    },
    Stalled,
}

pub(crate) struct Engine {
    /// Largest packet of endpoint 0.
    packet: usize,
    low_speed: bool,
    /// It hears nothing before the first bus reset.
    awake: bool,
    address: u8,
    pub configuration: u8,
    control: Control,
    /// DATA1 comes next, one bit per endpoint.
    next_in: u16,
    next_out: u16,
    halted_in: u16,
    halted_out: u16,
    remote_wakeup: bool,
    pub transactions: u64,
}

const GET_STATUS: u8 = 0;
const CLEAR_FEATURE: u8 = 1;
const SET_FEATURE: u8 = 3;
const SET_ADDRESS: u8 = 5;
const GET_DESCRIPTOR: u8 = 6;
const GET_CONFIGURATION: u8 = 8;
const SET_CONFIGURATION: u8 = 9;
const GET_INTERFACE: u8 = 10;
const SET_INTERFACE: u8 = 11;

impl Engine {
    pub fn new(low_speed: bool) -> Self {
        Self {
            packet: if low_speed { 8 } else { 64 },
            low_speed,
            awake: false,
            address: 0,
            configuration: 0,
            control: Control::Idle,
            next_in: 0,
            next_out: 0,
            halted_in: 0,
            halted_out: 0,
            remote_wakeup: false,
            transactions: 0,
        }
    }
    /// Plugged in or unplugged: deaf until the bus reset.
    pub fn power_on(&mut self) {
        *self = Self { transactions: self.transactions, ..Self::new(self.low_speed) };
    }
    pub fn bus_reset(&mut self) {
        self.power_on();
        self.awake = true;
    }
    pub fn state(&self) -> &'static str {
        match (self.awake, self.address, self.configuration) {
            (false, ..) => "attached",
            (_, 0, _) => "default",
            (.., 0) => "address",
            _ => "configured",
        }
    }

    pub fn transaction(&mut self, function: &mut dyn Function, now: Ns, packet: &UsbPacket) -> UsbReply {
        if !self.awake || packet.address != self.address || packet.low_speed != self.low_speed {
            return UsbReply::Silence;
        }
        self.transactions += 1;
        if packet.endpoint == 0 {
            return self.control(function, now, packet);
        }
        let bit = 1 << packet.endpoint;
        match packet.token {
            _ if self.configuration == 0 => UsbReply::Silence,
            UsbToken::Setup => UsbReply::Silence,
            UsbToken::In if self.halted_in & bit != 0 => UsbReply::Stall,
            UsbToken::Out if self.halted_out & bit != 0 => UsbReply::Stall,
            UsbToken::In => function.offer(packet.endpoint, now).map_or(UsbReply::Nak, |data| {
                let toggle = self.next_in & bit != 0;
                self.next_in ^= bit;
                UsbReply::Data { toggle, data }
            }),
            UsbToken::Out => {
                // 8.6.2: the host did not hear the last ACK and repeats itself
                if packet.toggle != (self.next_out & bit != 0) {
                    return UsbReply::Ack;
                }
                self.next_out ^= bit;
                if function.accept(packet.endpoint, &packet.data, now) {
                    UsbReply::Ack
                } else {
                    self.halted_out |= bit;
                    UsbReply::Stall
                }
            }
        }
    }

    fn control(&mut self, function: &mut dyn Function, now: Ns, packet: &UsbPacket) -> UsbReply {
        if packet.token == UsbToken::Setup {
            let Some(setup) = Setup::parse(&packet.data) else { return UsbReply::Silence };
            self.next_in |= 1; // the data and status stages start with DATA1
            self.next_out |= 1;
            self.control = if !setup.is_in() && setup.length > 0 {
                Control::Receive { setup, data: Vec::new() }
            } else {
                self.carry_out(function, setup, &[], now)
            };
            return UsbReply::Ack; // a SETUP is never refused
        }
        match (&mut self.control, packet.token) {
            (Control::Send { data, sent, over }, UsbToken::In) if !*over => {
                let piece = data[*sent..data.len().min(*sent + self.packet)].to_vec();
                *sent += piece.len();
                *over = piece.len() < self.packet;
                let toggle = self.next_in & 1 != 0;
                self.next_in ^= 1;
                UsbReply::Data { toggle, data: piece }
            }
            // the host has all it asked for
            (Control::Send { .. }, UsbToken::Out) => {
                self.control = Control::Idle;
                UsbReply::Ack
            }
            (Control::Receive { setup, data }, UsbToken::Out) => {
                if packet.toggle != (self.next_out & 1 != 0) {
                    return UsbReply::Ack;
                }
                self.next_out ^= 1;
                data.extend(&packet.data);
                if data.len() >= usize::from(setup.length) {
                    let (setup, data) = (*setup, std::mem::take(data));
                    self.control = self.carry_out(function, setup, &data, now);
                }
                UsbReply::Ack
            }
            (Control::Finish { address }, UsbToken::In) => {
                self.address = address.unwrap_or(self.address);
                self.control = Control::Idle;
                UsbReply::Data { toggle: true, data: Vec::new() }
            }
            // refused, or out of turn
            _ => UsbReply::Stall,
        }
    }

    fn carry_out(&mut self, function: &mut dyn Function, setup: Setup, data: &[u8], now: Ns) -> Control {
        let address = (setup.kind == 0 && setup.request == SET_ADDRESS).then_some(setup.value as u8 & 0x7F);
        let answer = match setup.kind & 0x60 {
            0 => self.standard(function, setup),
            _ => function.request(setup, data, now),
        };
        match answer {
            None => Control::Stalled,
            Some(mut data) if setup.is_in() => {
                data.truncate(usize::from(setup.length));
                // the packet that fills the request exactly is the last one, however long it is
                let over = data.is_empty() && setup.length == 0;
                Control::Send { data, sent: 0, over }
            }
            Some(_) => Control::Finish { address },
        }
    }

    /// 9.4
    fn standard(&mut self, function: &mut dyn Function, setup: Setup) -> Option<Vec<u8>> {
        let bit = 1u16 << (setup.index & 0xF);
        let inward = setup.index & 0x80 != 0;
        match (setup.kind & 0x1F, setup.request) {
            (0, GET_STATUS) => Some(vec![if self.remote_wakeup { 2 } else { 0 }, 0]),
            (1, GET_STATUS) => Some(vec![0, 0]),
            (2, GET_STATUS) => Some(vec![u8::from((if inward { self.halted_in } else { self.halted_out }) & bit != 0), 0]),
            (0, CLEAR_FEATURE | SET_FEATURE) if setup.value == 1 => {
                self.remote_wakeup = setup.request == SET_FEATURE;
                Some(Vec::new())
            }
            (2, CLEAR_FEATURE | SET_FEATURE) if setup.value == 0 => {
                let (halted, next) =
                    if inward { (&mut self.halted_in, &mut self.next_in) } else { (&mut self.halted_out, &mut self.next_out) };
                if setup.request == SET_FEATURE {
                    *halted |= bit;
                } else {
                    *halted &= !bit;
                    *next &= !bit;
                }
                Some(Vec::new())
            }
            (0, SET_ADDRESS) => Some(Vec::new()),
            (0, GET_DESCRIPTOR) if setup.value >> 8 == 3 => match setup.value as u8 {
                0 => Some(vec![4, 3, 0x09, 0x04]), // US English
                index => {
                    let letters: Vec<u8> = function.string(index)?.encode_utf16().flat_map(u16::to_le_bytes).collect();
                    let mut data = vec![2 + letters.len() as u8, 3];
                    data.extend(letters);
                    Some(data)
                }
            },
            (kind @ (0 | 1), GET_DESCRIPTOR) => function.descriptor((setup.value >> 8) as u8, kind == 1),
            (0, GET_CONFIGURATION) => Some(vec![self.configuration]),
            (0, SET_CONFIGURATION) if setup.value <= 1 => {
                self.configuration = setup.value as u8;
                (self.next_in, self.next_out, self.halted_in, self.halted_out) = (1, 1, 0, 0);
                function.reset();
                Some(Vec::new())
            }
            (1, GET_INTERFACE) => Some(vec![0]),
            (1, SET_INTERFACE) if setup.value == 0 => Some(Vec::new()),
            _ => None,
        }
    }
}

/// 9.6.1. Vendor 0x1209 is pid.codes, whose products 0001 to 000F are for tests.
pub(crate) fn device_descriptor(packet: usize, product: u16) -> Vec<u8> {
    let mut data = vec![18, 1, 0x00, 0x02, 0, 0, 0, packet as u8, 0x09, 0x12];
    data.extend(product.to_le_bytes());
    data.extend([0x00, 0x01, 1, 2, 3, 1]);
    data
}
/// 9.6.3: one configuration with one interface, bus powered. `inside` is all that follows.
pub(crate) fn configuration_descriptor(milliamps: u16, inside: &[u8]) -> Vec<u8> {
    let mut data = vec![9, 2];
    data.extend((9 + inside.len() as u16).to_le_bytes());
    data.extend([1, 1, 0, 0x80, (milliamps / 2) as u8]);
    data.extend(inside);
    data
}
