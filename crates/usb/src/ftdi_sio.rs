//! Driver for FTDI chips: a serial port for each of their channels. The requests are those Linux, libftdi and pyftdi
//! send.
use crate::Description;
use crate::port::{Flow, Modem, Parity, Port, Settings};
use board::{Control, UsbFunction};
use std::collections::VecDeque;

/// Vendor and products that Linux takes for this kind of chip without being told.
const VENDOR: u16 = 0x0403;
const PRODUCTS: [u16; 5] = [0x6001, 0x6010, 0x6011, 0x6014, 0x6015];

const RESET: u8 = 0;
const MODEM_CONTROL: u8 = 1;
const FLOW_CONTROL: u8 = 2;
const BAUD_RATE: u8 = 3;
const DATA_FORMAT: u8 = 4;

/// Bytes asked for at a time.
const READ: usize = 4096;

#[derive(Debug)]
struct Channel {
    packet: usize,
    /// As the chip has them, once it was opened.
    settings: Option<Settings>,
    /// Requests that are still to be sent: request, value, index without the port.
    requests: VecDeque<(u8, u16, u8)>,
}

#[derive(Debug)]
pub(crate) struct FtdiSio {
    release: u16,
    channels: Vec<Channel>,
}

/// Value and high half of the index for a speed: `clock / (n + x / 8)`, FT232R datasheet, "Baud Rate Generator". The H
/// series also has a clock of 12 MHz, chosen by bit 17.
pub(crate) fn divisor(baud: u32, high_speed: bool) -> (u16, u16) {
    /// Codes of the eighths.
    const CODES: [u32; 8] = [0, 3, 2, 4, 1, 5, 6, 7];
    let baud = baud.max(1);
    let fast = high_speed && baud >= 1200;
    let clock = if fast { 12_000_000_u32 } else { 3_000_000 };
    let eighths = ((clock * 8 + baud / 2) / baud).clamp(8, 0x3FFF * 8 + 7);
    let (whole, eighth) = (eighths / 8, eighths % 8);
    let code = match (whole, eighth) {
        // these two have codes of their own; nothing else lies between 1 and 2
        (1, 0..=2) => 0,
        (1, 3..=5) => 1,
        (1, _) => 2,
        _ => whole | CODES[eighth as usize] << 14,
    };
    let code = if fast { code | 1 << 17 } else { code };
    (code as u16, (code >> 16) as u16)
}

impl FtdiSio {
    /// `None` for other devices.
    pub fn new(device: &Description) -> Option<Self> {
        if device.vendor != VENDOR || !PRODUCTS.contains(&device.product) {
            return None;
        }
        let channel = |packet| Channel { packet, settings: None, requests: VecDeque::new() };
        let channels = device.interfaces.iter().map(|i| channel(i.endpoints.first().map_or(64, |e| e.packet))).collect();
        Some(Self { release: device.release, channels })
    }
    pub fn count(&self) -> usize {
        self.channels.len()
    }
    /// How the chip's ports are called: a single one has no letter.
    pub fn name(&self, index: usize) -> String {
        if self.channels.len() == 1 { String::new() } else { format!(" channel {}", char::from(b'A' + index as u8)) }
    }

    /// A request of its own is on its way.
    pub fn is_asking(&self) -> bool {
        self.channels.iter().any(|channel| !channel.requests.is_empty())
    }
    /// The port of an interface.
    pub fn port_of(&self, interface: u8) -> Option<usize> {
        Some(usize::from(interface)).filter(|index| *index < self.channels.len())
    }
    /// Somebody else has used the channel: nothing is known about it any more.
    pub fn forget(&mut self, index: usize) {
        if let Some(channel) = self.channels.get_mut(index) {
            (channel.settings, channel.requests) = (None, VecDeque::new());
        }
    }

    pub fn poll(&mut self, device: &mut dyn UsbFunction, index: usize, port: &mut Port) {
        let (high_speed, several) = (matches!(self.release, 0x0700..=0x09FF), self.channels.len() > 1);
        let Some(channel) = self.channels.get_mut(index) else { return };
        let number = index as u8;
        if port.open {
            channel.plan(port.settings, high_speed);
        } else if channel.settings.take().is_some() {
            // the program closed the port: DTR and RTS go away
            channel.requests.push_back((MODEM_CONTROL, 0x0300, 0));
        }
        while let Some((request, value, high)) = channel.requests.front().copied() {
            let [a, b] = value.to_le_bytes();
            // The port goes into the low half of the index. The one speed request of a chip with one channel at full
            // speed has the rest of the divisor there instead.
            let (low, high) = if request == BAUD_RATE && !high_speed && !several { (high, 0) } else { (number + 1, high) };
            if device.control([0x40, request, a, b, low, high, 0, 0], &[]) == Control::Later {
                return;
            }
            channel.requests.pop_front();
        }
        if !port.open {
            return;
        }
        port.settled = true;
        while let Some(packets) = device.bulk_in(0x81 + 2 * number, READ) {
            for packet in packets.chunks(channel.packet) {
                if let [modem, _, data @ ..] = packet {
                    let on = |bit: u8| modem & bit != 0;
                    port.modem = Modem { cts: on(0x10), dsr: on(0x20), ri: on(0x40), dcd: on(0x80) };
                    port.receive(data);
                }
            }
            if packets.len() % channel.packet != 0 {
                break;
            }
        }
        if !port.to_board.is_empty() {
            let sent = device.bulk_out(0x02 + 2 * number, port.to_board.make_contiguous());
            port.to_board.drain(..sent.min(port.to_board.len()));
        }
    }
}

impl Channel {
    /// Requests that bring the chip from the settings it has to these.
    fn plan(&mut self, new: Settings, high_speed: bool) {
        if self.settings == Some(new) {
            return;
        }
        let old = self.settings.replace(new);
        let changed = |same: fn(&Settings, &Settings) -> bool| old.is_none_or(|old| !same(&old, &new));
        let mut ask = |request, value, high| self.requests.push_back((request, value, high));
        if old.is_none() {
            ask(RESET, 0, 0);
        }
        if changed(|a, b| a.baud == b.baud) {
            let (value, high) = divisor(new.baud, high_speed);
            ask(BAUD_RATE, value, high as u8);
        }
        let format = |s: &Settings| (s.bits, s.parity, s.two_stop, s.sends_break);
        if old.is_none_or(|old| format(&old) != format(&new)) {
            let parity = match new.parity {
                Parity::None => 0,
                Parity::Odd => 1,
                Parity::Even => 2,
                Parity::Mark => 3,
                Parity::Space => 4,
            };
            let stop = if new.two_stop { 2 } else { 0 };
            ask(DATA_FORMAT, u16::from(new.bits) | parity << 8 | stop << 11 | u16::from(new.sends_break) << 14, 0);
        }
        if changed(|a, b| a.flow == b.flow) {
            let flow = match new.flow {
                Flow::None => 0,
                Flow::RtsCts => 1,
                Flow::DtrDsr => 2,
                Flow::XonXoff => 4,
            };
            ask(FLOW_CONTROL, if new.flow == Flow::XonXoff { 0x1311 } else { 0 }, flow);
        }
        if changed(|a, b| (a.dtr, a.rts) == (b.dtr, b.rts)) {
            ask(MODEM_CONTROL, 0x0300 | u16::from(new.rts) << 1 | u16::from(new.dtr), 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FT232R datasheet: 3 MHz / (n + x). Values as pyftdi computes them for the same speeds.
    #[test]
    fn divisors() {
        for (baud, high_speed, code) in [
            (9600, false, 0x4138),
            (115_200, false, 0x001A),
            (3_000_000, false, 0),
            (2_000_000, false, 1),
            (1_000_000, false, 3),
            (460_800, false, 0x4006),
            (300, false, 0x2710),
            (12_000_000, true, 0x2_0000),
            (8_000_000, true, 0x2_0001),
            (3_000_000, true, 0x2_0004),
            (115_200, true, 0x2_C068),
            (600, true, 0x1388),
        ] {
            let (value, high) = divisor(baud, high_speed);
            assert_eq!(u32::from(high) << 16 | u32::from(value), code, "{baud}");
        }
        for baud in 1..400 {
            let (value, high) = divisor(baud * 10_000, true);
            assert!(high >= 2 && value > 0);
        }
    }
}
