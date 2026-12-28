//! The USB serial/JTAG controller as the computer sees it: a device with the standard class for serial ports, and an
//! interface for JTAG debuggers, which has no model. Descriptors as `lsusb -v` shows them for `303a:1001`; the control
//! lines as in TRM 33.3.2.
use crate::usb_serial_jtag::{PACKET, UsbSerialJtag};
use board::{Control, Line, UsbFunction};

const SERIAL_OUT: u8 = 0x01;
const SERIAL_IN: u8 = 0x81;
/// What the chip keeps of data that the firmware has not asked for: one packet. The next one is refused until then.
const ROOM: usize = PACKET;

/// Everything from the configuration descriptor on.
const CONFIGURATION: [&[u8]; 14] = [
    &[9, 2, 98, 0, 3, 1, 0, 0xC0, 250],
    &[8, 11, 0, 2, 2, 2, 0, 0], // the first two interfaces belong together
    &[9, 4, 0, 0, 1, 2, 2, 0, 0],
    &[5, 0x24, 0, 0x10, 0x01],
    &[5, 0x24, 1, 0, 1],
    &[4, 0x24, 2, 2],
    &[5, 0x24, 6, 0, 1],
    &[7, 5, 0x82, 3, 64, 0, 1],
    &[9, 4, 1, 0, 2, 10, 2, 0, 0],
    &[7, 5, SERIAL_OUT, 2, 64, 0, 1],
    &[7, 5, SERIAL_IN, 2, 64, 0, 1],
    &[9, 4, 2, 0, 2, 0xFF, 0xFF, 1, 0],
    &[7, 5, 0x02, 2, 64, 0, 1],
    &[7, 5, 0x83, 2, 64, 0, 1],
];
/// Version 1.01, three texts, one configuration.
const DEVICE: [u8; 18] = [18, 1, 0, 2, 0xEF, 2, 1, 64, 0x3A, 0x30, 0x01, 0x10, 0x01, 0x01, 1, 2, 3, 1];

fn text(text: &str) -> Vec<u8> {
    let units = text.encode_utf16().flat_map(u16::to_le_bytes);
    [text.len() as u8 * 2 + 2, 3].into_iter().chain(units).collect()
}

impl UsbSerialJtag {
    fn descriptor(&self, kind: u8, index: u8) -> Option<Vec<u8>> {
        match (kind, index) {
            (1, 0) => Some(DEVICE.to_vec()),
            (2, 0) => Some(CONFIGURATION.concat()),
            (3, 0) => Some(vec![4, 3, 0x09, 0x04]),
            (3, 1) => Some(text("Espressif")),
            (3, 2) => Some(text("USB JTAG/serial debug unit")),
            (3, 3) => {
                let pairs = self.mac.map(|byte| format!("{byte:02X}"));
                Some(text(&pairs.join(":")))
            }
            _ => None,
        }
    }
}

impl UsbFunction for UsbSerialJtag {
    fn attached(&self) -> bool {
        self.is_plugged()
    }
    fn control(&mut self, setup: [u8; 8], data: &[u8]) -> Control {
        let [kind, request, low, high, _, _, a, b] = setup;
        let length = usize::from(u16::from_le_bytes([a, b]));
        let give = |mut data: Vec<u8>| {
            data.truncate(length);
            Control::Done(data)
        };
        match (kind, request) {
            // standard requests: status, features, descriptors, configuration, interface
            (0x80..=0x82, 0) => give(vec![0, 0]),
            // and the class request for a break, on a line that is not there (PSTN 1.2, 6.3.13)
            (0x00..=0x02, 1 | 3) | (0x00, 5) | (0x01, 11) | (0x21, 0x23) => Control::Done(Vec::new()),
            (0x80, 6) => self.descriptor(high, low).map_or(Control::Stall, give),
            (0x80, 8) => give(vec![1]),
            (0x00, 9) => {
                self.transfers = true;
                Control::Done(Vec::new())
            }
            (0x81, 10) => give(vec![0]),
            // PSTN 1.2, 6.3: line coding and control lines. There is no wire that the speed would matter to.
            (0x21, 0x20) => {
                if let Ok(coding) = <[u8; 7]>::try_from(data) {
                    self.coding = coding;
                }
                Control::Done(Vec::new())
            }
            (0xA1, 0x21) => give(self.coding.to_vec()),
            (0x21, 0x22) => {
                let baud = u32::from_le_bytes([self.coding[0], self.coding[1], self.coding[2], self.coding[3]]);
                self.set_lines(Line { baud, dtr: low & 1 != 0, rts: low & 2 != 0 });
                Control::Done(Vec::new())
            }
            _ => Control::Stall,
        }
    }
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize {
        if endpoint != SERIAL_OUT || data.is_empty() {
            return 0;
        }
        let room = ROOM.saturating_sub(self.outgoing.len());
        // whole packets: one that does not fit is refused and comes again
        let taken = if data.len() <= room { data.len() } else { room - room % PACKET };
        self.outgoing.extend(&data[..taken]);
        taken
    }
    fn bulk_in(&mut self, endpoint: u8, limit: usize) -> Option<Vec<u8>> {
        if endpoint != SERIAL_IN {
            return None;
        }
        self.asked = true;
        let packet = self.packets.pop_front()?;
        let count = packet.min(limit).min(self.incoming.len());
        Some(self.incoming.drain(..count).collect())
    }
}
