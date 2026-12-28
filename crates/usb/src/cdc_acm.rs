//! Driver for devices that are serial ports by themselves: USB class definitions for communication devices, CDC 1.2 and
//! PSTN 1.2 (abstract control model). Microcontrollers with a virtual serial port use it.
use crate::Description;
use crate::port::{Modem, Parity, Port, Settings};
use board::{Control, UsbFunction};
use std::collections::VecDeque;

/// Interface classes: communication with the abstract control model, and data.
const COMMUNICATION: [u8; 2] = [0x02, 0x02];
const DATA: u8 = 0x0A;
/// Descriptor that ties the two interfaces together.
const UNION: [u8; 2] = [0x24, 0x06];

const SET_LINE_CODING: u8 = 0x20;
const SET_CONTROL_LINE_STATE: u8 = 0x22;
const SEND_BREAK: u8 = 0x23;

#[derive(Debug)]
struct Function {
    control: u8,
    data: u8,
    /// Endpoints of the data interface, and the size of the packets that come in.
    input: u8,
    output: u8,
    packet: usize,
    settings: Option<Settings>,
    requests: VecDeque<([u8; 8], Vec<u8>)>,
}

#[derive(Debug)]
pub(crate) struct CdcAcm(Vec<Function>);

/// Data interface that belongs to a control interface: the union says it, else it is the next one.
fn data_interface(configuration: &[u8], control: u8) -> u8 {
    let mut rest = configuration;
    while let [length, ..] = *rest {
        let Some(item) = rest.get(..usize::from(length)).filter(|_| length >= 2) else { break };
        if let [_, kind, subtype, master, slave, ..] = *item
            && [kind, subtype] == UNION
            && master == control
        {
            return slave;
        }
        rest = &rest[usize::from(length)..];
    }
    control + 1
}

impl CdcAcm {
    /// `None` for devices without such a function.
    pub fn new(device: &Description) -> Option<Self> {
        let mut functions = Vec::new();
        for control in device.interfaces.iter().filter(|i| i.class[..2] == COMMUNICATION) {
            let number = data_interface(&device.configuration, control.number);
            // the first setting of some devices has no endpoints
            let data = device.interfaces.iter().find(|i| i.number == number && i.class[0] == DATA && !i.endpoints.is_empty());
            let endpoint = |to_host: bool| data?.endpoints.iter().find(|e| e.kind == 2 && (e.address & 0x80 != 0) == to_host);
            if let (Some(input), Some(output)) = (endpoint(true), endpoint(false)) {
                functions.push(Function {
                    control: control.number,
                    data: number,
                    input: input.address,
                    output: output.address,
                    packet: input.packet.max(1),
                    settings: None,
                    requests: VecDeque::new(),
                });
            }
        }
        (!functions.is_empty()).then_some(Self(functions))
    }
    pub fn count(&self) -> usize {
        self.0.len()
    }
    pub fn name(&self, index: usize) -> String {
        if self.0.len() == 1 { String::new() } else { format!(" port {}", index + 1) }
    }

    /// A request of its own is on its way.
    pub fn is_asking(&self) -> bool {
        self.0.iter().any(|function| !function.requests.is_empty())
    }
    /// The port that an interface belongs to.
    pub fn port_of(&self, interface: u8) -> Option<usize> {
        self.0.iter().position(|function| function.control == interface || function.data == interface)
    }
    /// Somebody else has used the port: nothing is known about it any more.
    pub fn forget(&mut self, index: usize) {
        if let Some(function) = self.0.get_mut(index) {
            (function.settings, function.requests) = (None, VecDeque::new());
        }
    }

    pub fn poll(&mut self, device: &mut dyn UsbFunction, index: usize, port: &mut Port) {
        let Some(function) = self.0.get_mut(index) else { return };
        if !port.open {
            if function.settings.take().is_some() {
                // the program closed the port: DTR goes away
                function.ask(SET_CONTROL_LINE_STATE, 0, Vec::new());
            }
        } else if function.settings != Some(port.settings) {
            function.plan(port.settings);
        }
        while let Some((setup, data)) = function.requests.front() {
            if device.control(*setup, data) == Control::Later {
                return;
            }
            function.requests.pop_front();
        }
        if !port.open {
            return;
        }
        port.settled = true;
        port.modem = Modem { cts: true, dsr: true, ..Modem::default() };
        while let Some(data) = device.bulk_in(function.input, 4096) {
            port.receive(&data);
            if data.is_empty() || data.len() % function.packet != 0 {
                break;
            }
        }
        if !port.to_board.is_empty() {
            let sent = device.bulk_out(function.output, port.to_board.make_contiguous());
            port.to_board.drain(..sent.min(port.to_board.len()));
        }
    }
}

impl Function {
    fn ask(&mut self, request: u8, value: u16, data: Vec<u8>) {
        let ([a, b], [c, d]) = (value.to_le_bytes(), (data.len() as u16).to_le_bytes());
        self.requests.push_back(([0x21, request, a, b, self.control, 0, c, d], data));
    }
    fn plan(&mut self, new: Settings) {
        let old = self.settings.replace(new);
        let coding = |s: &Settings| (s.baud, s.bits, s.parity, s.two_stop);
        if old.is_none_or(|old| coding(&old) != coding(&new)) {
            let parity = match new.parity {
                Parity::None => 0,
                Parity::Odd => 1,
                Parity::Even => 2,
                Parity::Mark => 3,
                Parity::Space => 4,
            };
            let [a, b, c, d] = new.baud.to_le_bytes();
            self.ask(SET_LINE_CODING, 0, vec![a, b, c, d, if new.two_stop { 2 } else { 0 }, parity, new.bits]);
        }
        if old.is_none_or(|old| (old.dtr, old.rts) != (new.dtr, new.rts)) {
            self.ask(SET_CONTROL_LINE_STATE, u16::from(new.rts) << 1 | u16::from(new.dtr), Vec::new());
        }
        if old.is_some_and(|old| old.sends_break != new.sends_break) || (old.is_none() && new.sends_break) {
            self.ask(SEND_BREAK, if new.sends_break { 0xFFFF } else { 0 }, Vec::new());
        }
    }
}
