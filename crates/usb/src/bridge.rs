//! Drivers for serial chips with requests of their own: `CP210x` by Silicon Labs and `CH34x` by WCH. The requests are those
//! that AN571 describes, and those that the drivers of Linux and the BSDs make.
use crate::Description;
use crate::port::{Flow, Modem, Parity, Port, Settings};
use board::{Control, UsbFunction};
use std::collections::VecDeque;

const SILICON_LABS: u16 = 0x10C4;
const WCH: u16 = 0x1A86;
/// Products that Linux takes for a CH340 or CH341.
const CH34X: [u16; 3] = [0x5523, 0x7522, 0x7523];
/// The class of an interface that no standard describes.
const VENDOR_CLASS: u8 = 0xFF;

const CH34X_CLOCK: u32 = 48_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Cp210x,
    Ch34x,
}

#[derive(Debug)]
pub(crate) struct Bridge {
    kind: Kind,
    input: u8,
    output: u8,
    /// Tells when a modem line has moved, 0 for none.
    status: u8,
    packet: usize,
    settings: Option<Settings>,
    requests: VecDeque<([u8; 8], Vec<u8>)>,
}

/// Prescaler and divisor of a `CH34x` for a speed: 48 MHz / 2^(12 - 3 ps - fact) / div.
fn divisor(baud: u32) -> [u8; 2] {
    let mut best = (u32::MAX, [0; 2]);
    for prescaler in 0..4_u32 {
        for half in 0..2_u32 {
            let clock = CH34X_CLOCK >> (12 - 3 * prescaler - half);
            let divisor = ((clock + baud / 2) / baud.max(1)).clamp(if half == 1 { 9 } else { 2 }, 255);
            let error = (clock / divisor).abs_diff(baud);
            if error < best.0 {
                // bit 7: do not wait for a full packet
                best = (error, [0x80 | (half << 2 | prescaler) as u8, (0x100 - divisor) as u8]);
            }
        }
    }
    best.1
}

impl Bridge {
    /// `None` for other devices.
    pub fn new(device: &Description) -> Option<Self> {
        let interface = device.interfaces.iter().find(|interface| interface.class[0] == VENDOR_CLASS)?;
        let kind = match device.vendor {
            SILICON_LABS => Kind::Cp210x,
            WCH if CH34X.contains(&device.product) => Kind::Ch34x,
            _ => return None,
        };
        let find =
            |kind: u8, input: bool| interface.endpoints.iter().find(|end| end.kind == kind && (end.address & 0x80 != 0) == input);
        let (input, output) = (find(2, true)?, find(2, false)?);
        Some(Self {
            kind,
            input: input.address,
            output: output.address,
            status: find(3, true).map_or(0, |end| end.address),
            packet: input.packet.max(1),
            settings: None,
            requests: VecDeque::new(),
        })
    }
    pub fn driver(&self) -> &'static str {
        match self.kind {
            Kind::Cp210x => "cp210x",
            Kind::Ch34x => "ch341",
        }
    }
    pub fn is_asking(&self) -> bool {
        !self.requests.is_empty()
    }
    /// Somebody else has used the port: nothing is known about it any more.
    pub fn forget(&mut self) {
        (self.settings, self.requests) = (None, VecDeque::new());
    }

    pub fn poll(&mut self, device: &mut dyn UsbFunction, port: &mut Port) {
        if port.open {
            if self.settings != Some(port.settings) {
                self.plan(port.settings);
            }
        } else if self.settings.take().is_some() {
            // the program closed the port: DTR and RTS go away
            self.set_lines(false, false);
            if self.kind == Kind::Cp210x {
                self.write(0x00, 0, 0, Vec::new());
            }
        }
        while let Some((setup, data)) = self.requests.front() {
            if device.control(*setup, data) == Control::Later {
                return;
            }
            self.requests.pop_front();
        }
        if !port.open {
            return;
        }
        port.settled = true;
        self.look(device, port);
        while let Some(data) = device.bulk_in(self.input, 4096) {
            port.receive(&data);
            if data.is_empty() || !data.len().is_multiple_of(self.packet) {
                break;
            }
        }
        if !port.to_board.is_empty() {
            let sent = device.bulk_out(self.output, port.to_board.make_contiguous());
            port.to_board.drain(..sent.min(port.to_board.len()));
        }
    }
    /// The lines from the other side.
    fn look(&self, device: &mut dyn UsbFunction, port: &mut Port) {
        match self.kind {
            // GET_MDMSTS
            Kind::Cp210x => {
                if let Control::Done(answer) = device.control([0xC1, 0x08, 0, 0, 0, 0, 1, 0], &[]) {
                    let on = |bit: u8| answer.first().is_some_and(|lines| lines >> bit & 1 == 1);
                    port.modem = Modem { cts: on(4), dsr: on(5), ri: on(6), dcd: on(7) };
                }
            }
            Kind::Ch34x => {
                while let Some(message) = device.bulk_in(self.status, 8) {
                    let on = |bit: u8| message.get(2).is_some_and(|lines| lines >> bit & 1 == 0);
                    port.modem = Modem { cts: on(0), dsr: on(1), ri: on(2), dcd: on(3) };
                }
            }
        }
    }

    fn write(&mut self, request: u8, value: u16, index: u16, data: Vec<u8>) {
        // to the interface for the one, to the device for the other
        let kind = if self.kind == Kind::Cp210x { 0x41 } else { 0x40 };
        let ([a, b], [c, d], [e, f]) = (value.to_le_bytes(), index.to_le_bytes(), (data.len() as u16).to_le_bytes());
        self.requests.push_back(([kind, request, a, b, c, d, e, f], data));
    }
    fn set_lines(&mut self, dtr: bool, rts: bool) {
        match self.kind {
            Kind::Cp210x => self.write(0x07, 0x0300 | u16::from(rts) << 1 | u16::from(dtr), 0, Vec::new()),
            Kind::Ch34x => self.write(0xA4, !(u16::from(dtr) << 5 | u16::from(rts) << 6), 0, Vec::new()),
        }
    }
    /// Requests that bring the chip from the settings it has to these.
    fn plan(&mut self, new: Settings) {
        let old = self.settings.replace(new);
        let changed = |part: fn(&Settings) -> (u32, u8, Parity, bool)| old.is_none_or(|old| part(&old) != part(&new));
        if old.is_none() {
            match self.kind {
                Kind::Cp210x => self.write(0x00, 1, 0, Vec::new()),
                Kind::Ch34x => self.write(0xA1, 0, 0, Vec::new()),
            }
        }
        if changed(|s| (s.baud, 0, Parity::None, false)) {
            match self.kind {
                Kind::Cp210x => self.write(0x1E, 0, 0, new.baud.to_le_bytes().to_vec()),
                Kind::Ch34x => self.write(0x9A, 0x1312, u16::from_le_bytes(divisor(new.baud)), Vec::new()),
            }
        }
        if changed(|s| (0, s.bits, s.parity, s.two_stop)) {
            let parity = match new.parity {
                Parity::None => 0,
                Parity::Odd => 1,
                Parity::Even => 2,
                Parity::Mark => 3,
                Parity::Space => 4,
            };
            match self.kind {
                Kind::Cp210x => {
                    let format = u16::from(new.bits) << 8 | parity << 4 | if new.two_stop { 2 } else { 0 };
                    self.write(0x03, format, 0, Vec::new());
                }
                Kind::Ch34x => {
                    // receiver and transmitter on, parity, stop bits, 5 bits and more
                    let parity = [0x00, 0x08, 0x18, 0x28, 0x38][usize::from(parity)];
                    let format = 0xC0 | parity | u16::from(new.two_stop) << 2 | u16::from(new.bits - 5);
                    self.write(0x9A, 0x2518, format, Vec::new());
                }
            }
        }
        if old.map_or(Flow::None, |old| old.flow) != new.flow && self.kind == Kind::Ch34x {
            self.write(0x9A, 0x2727, if new.flow == Flow::RtsCts { 0x0101 } else { 0 }, Vec::new());
        }
        if old.is_none_or(|old| (old.dtr, old.rts) != (new.dtr, new.rts)) {
            self.set_lines(new.dtr, new.rts);
        }
        if old.map_or(new.sends_break, |old| old.sends_break != new.sends_break) {
            match self.kind {
                Kind::Cp210x => self.write(0x05, u16::from(new.sends_break), 0, Vec::new()),
                Kind::Ch34x => self.write(0x9A, 0x0505, if new.sends_break { 0 } else { 0x0101 }, Vec::new()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the Linux driver writes for these speeds, worked out by hand from 48 MHz: 115200 is 48 MHz / 8 / 52.
    #[test]
    fn divisors_of_a_ch340() {
        let speed = |[prescaler, divisor]: [u8; 2]| {
            let shift = 12 - 3 * u32::from(prescaler & 3) - u32::from(prescaler >> 2 & 1);
            (CH34X_CLOCK >> shift) / (0x100 - u32::from(divisor))
        };
        assert_eq!(speed([0x83, 0x100_u16.wrapping_sub(52) as u8]), 115_384);
        for baud in [300, 1200, 9600, 57_600, 115_200, 230_400, 460_800, 921_600, 2_000_000] {
            let got = speed(divisor(baud));
            assert!(got.abs_diff(baud) * 1000 <= baud * 25, "{baud}: {got}");
        }
    }
}
