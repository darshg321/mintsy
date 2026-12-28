//! The USB serial/JTAG controller as a real driver sees it: descriptors, control requests and packets (TRM 33.3.2, USB 2.0
//! chapter 9, CDC 1.2 with PSTN 1.2). Owner: espio.
//!
//! As long as nobody asks for descriptors, the simple computer in `usb_serial_jtag.rs` takes whatever the firmware sends. A
//! driver fetches data only while a program has the port open; until then a packet stays where it is, as on a real board. The
//! JTAG interface is there, because the device has it, but nothing behind it: it takes no data and has none.
use crate::events::NEVER;
use crate::usb_serial_jtag::{IN_TOKEN_REC_IN_EP1, PACKET, SERIAL_IN_EMPTY, USB_BUS_RESET, UsbSerialJtag};
use board::{Control, UsbFunction};

/// What `lsusb -v` shows of a real chip: 303a:1001, two interfaces of a serial port and one for JTAG.
#[rustfmt::skip]
const DEVICE: [u8; 18] = [
    18, 1, 0x00, 0x02, 0xEF, 0x02, 0x01, 64, 0x3A, 0x30, 0x01, 0x10, 0x01, 0x01, 1, 2, 3, 1,
];
#[rustfmt::skip]
const CONFIGURATION: [u8; 98] = [
    9, 2, 98, 0, 3, 1, 0, 0xC0, 250, // self powered, 500 mA
    8, 11, 0, 2, 0x02, 0x02, 0x00, 0, // the first two interfaces are one function
    9, 4, 0, 0, 1, 0x02, 0x02, 0x00, 0,
    5, 0x24, 0x00, 0x10, 0x01,
    4, 0x24, 0x02, 0x02,
    5, 0x24, 0x06, 0, 1,
    5, 0x24, 0x01, 0x03, 1,
    7, 5, 0x82, 3, 64, 0, 1,
    9, 4, 1, 0, 2, 0x0A, 0x02, 0x00, 0,
    7, 5, 0x01, 2, 64, 0, 1,
    7, 5, 0x81, 2, 64, 0, 1,
    9, 4, 2, 0, 2, 0xFF, 0xFF, 0x01, 0,
    7, 5, 0x02, 2, 64, 0, 1,
    7, 5, 0x83, 2, 64, 0, 1,
];
/// GET_LINE_CODING "always returns 9600 baud, no parity, 8 databits, 1 stopbit" (table 33.3-1).
const LINE_CODING: [u8; 7] = [0x80, 0x25, 0, 0, 0, 0, 8];

/// Endpoints of the serial data.
const TO_CHIP: u8 = 0x01;
const TO_HOST: u8 = 0x81;

fn string(text: &str) -> Vec<u8> {
    let mut bytes = vec![2 + 2 * text.len() as u8, 3];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

impl UsbSerialJtag {
    fn descriptor(&self, kind: u8, index: u8) -> Option<Vec<u8>> {
        Some(match (kind, index) {
            (1, 0) => DEVICE.to_vec(),
            (2, 0) => CONFIGURATION.to_vec(),
            (3, 0) => vec![4, 3, 0x09, 0x04], // English
            (3, 1) => string("Espressif"),
            (3, 2) => string("USB JTAG/serial debug unit"),
            // the MAC address
            (3, 3) => string(&self.mac.map(|byte| format!("{byte:02X}")).join(":")),
            _ => return None,
        })
    }
}

impl UsbFunction for UsbSerialJtag {
    fn attached(&self) -> bool {
        self.frames_from != NEVER
    }

    fn control(&mut self, setup: [u8; 8], _data: &[u8]) -> Control {
        let [kind, request, low, high, ..] = setup;
        let length = usize::from(u16::from_le_bytes([setup[6], setup[7]]));
        if !std::mem::replace(&mut self.has_driver, true) {
            // a real computer has taken over; it resets the bus before it asks anything
            (self.ready, self.configuration, self.tx_at) = (false, 0, NEVER);
            self.raw |= USB_BUS_RESET;
        }
        self.touched = true;
        let answer = match (kind, request) {
            // GET_STATUS, GET_DESCRIPTOR, GET_CONFIGURATION, GET_INTERFACE
            (0x80, 0) => vec![1, 0], // self powered
            (0x81 | 0x82, 0) => vec![0, 0],
            (0x80, 6) => match self.descriptor(high, low) {
                Some(bytes) => bytes,
                None => return Control::Stall,
            },
            (0x80, 8) => vec![self.configuration],
            (0x81, 10) => vec![0],
            // SET_ADDRESS, CLEAR_FEATURE and SET_FEATURE, SET_INTERFACE
            (0x00, 5) | (0x00..=0x02, 1 | 3) | (0x01, 11) => Vec::new(),
            (0x00, 9) if low <= 1 => {
                (self.configuration, self.ready) = (low, low == 1);
                Vec::new()
            }
            // SET_LINE_CODING, GET_LINE_CODING, SEND_BREAK
            (0x21, 0x20 | 0x23) => Vec::new(),
            (0xA1, 0x21) => LINE_CODING.to_vec(),
            // SET_CONTROL_LINE_STATE: DTR is bit 0, RTS bit 1
            (0x21, 0x22) => {
                self.lines.push_back([low & 2 != 0, low & 1 != 0]);
                Vec::new()
            }
            _ => return Control::Stall,
        };
        Control::Done(answer.into_iter().take(length).collect())
    }

    /// One packet at a time, and the next one only after the firmware has read it all.
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize {
        if endpoint != TO_CHIP || !self.ready || !self.rx.is_empty() || !self.outgoing.is_empty() {
            return 0;
        }
        let taken = data.len().min(PACKET);
        self.outgoing.extend(&data[..taken]);
        self.touched = true;
        taken
    }

    fn bulk_in(&mut self, endpoint: u8, _limit: usize) -> Option<Vec<u8>> {
        if endpoint != TO_HOST || !self.ready {
            return None;
        }
        self.touched = true;
        self.raw |= IN_TOKEN_REC_IN_EP1;
        if !std::mem::take(&mut self.flushed) {
            return None;
        }
        self.raw |= SERIAL_IN_EMPTY;
        Some(std::mem::take(&mut self.tx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device() -> UsbSerialJtag {
        UsbSerialJtag::new("U1", [0x34, 0x85, 0x18, 0x6D, 0x48, 0x75])
    }
    fn get(device: &mut UsbSerialJtag, setup: [u8; 8]) -> Vec<u8> {
        match device.control(setup, &[]) {
            Control::Done(bytes) => bytes,
            other => panic!("{setup:02X?}: {other:?}"),
        }
    }

    /// The lengths that a driver relies on when it walks through the descriptors.
    #[test]
    fn descriptors_add_up() {
        let mut device = device();
        let head = get(&mut device, [0x80, 6, 0, 2, 0, 0, 9, 0]);
        assert_eq!(head.len(), 9);
        let whole = get(&mut device, [0x80, 6, 0, 2, 0, 0, 255, 0]);
        assert_eq!(whole.len(), usize::from(u16::from_le_bytes([head[2], head[3]])));
        let (mut rest, mut endpoints, mut interfaces) = (&whole[..], Vec::new(), 0);
        while let [length, kind, ..] = *rest {
            match kind {
                4 => interfaces += 1,
                5 => endpoints.push(rest[2]),
                _ => {}
            }
            rest = &rest[usize::from(length)..];
        }
        assert_eq!((rest.len(), interfaces, whole[4]), (0, 3, 3));
        assert_eq!(endpoints, [0x82, 0x01, 0x81, 0x02, 0x83]);
        let serial = get(&mut device, [0x80, 6, 3, 3, 9, 4, 255, 0]);
        let text: Vec<u16> = serial[2..].as_chunks::<2>().0.iter().map(|pair| u16::from_le_bytes(*pair)).collect();
        assert_eq!(String::from_utf16(&text).unwrap(), "34:85:18:6D:48:75");
        assert_eq!(device.control([0x80, 6, 0, 6, 0, 0, 10, 0], &[]), Control::Stall, "no high speed");
    }

    #[test]
    fn a_packet_waits_until_the_driver_asks() {
        let mut device = device();
        assert_eq!(device.bulk_out(TO_CHIP, b"x"), 0, "not configured");
        get(&mut device, [0x00, 9, 1, 0, 0, 0, 0, 0]);
        device.tx.extend(b"hello");
        assert_eq!(device.bulk_in(TO_HOST, 512), None, "the firmware has not flushed it");
        device.flushed = true;
        assert_eq!(device.bulk_in(TO_HOST, 512).as_deref(), Some(&b"hello"[..]));
        assert_eq!(device.bulk_in(TO_HOST, 512), None);
        assert_eq!((device.bulk_out(TO_CHIP, &[7; 100]), device.bulk_out(TO_CHIP, &[7; 36])), (64, 0));
        assert_eq!(get(&mut device, [0xA1, 0x21, 0, 0, 0, 0, 7, 0]), LINE_CODING);
    }
}
