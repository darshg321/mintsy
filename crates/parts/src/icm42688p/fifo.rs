//! The 2 KB FIFO of the ICM-42688-P, chapter 6.
use std::collections::VecDeque;

const BYTES: usize = 2048; // 6.3
/// Longest packet, with 20-bit data.
const LONGEST: usize = 20;

/// What `FIFO_CONFIG1` asks for (6.4). High resolution wins over the other settings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Layout {
    header: u8,
    pub accel: bool,
    pub gyro: bool,
    pub fine: bool,
    /// Bytes per packet.
    pub size: usize,
}

impl Layout {
    pub fn new(config: u8) -> Option<Self> {
        let layout = |header, accel, gyro, fine, size| Some(Self { header, accel, gyro, fine, size });
        match config & 0x13 {
            0 => None,
            1 => layout(0x40, true, false, false, 8),
            2 => layout(0x20, false, true, false, 8),
            3 => layout(0x68, true, true, false, 16),
            _ => layout(0x78, true, true, true, LONGEST),
        }
    }
    /// 6.3: one packet stays free so that reading and writing never meet.
    fn capacity(self) -> usize {
        (BYTES / self.size - 1) * self.size
    }
}

pub(super) struct Packet {
    /// Accel, then gyro: 16 bits each, or 20 in the fine layout.
    pub axes: [i32; 6],
    /// 8 bits, or 16 in the fine layout.
    pub temperature: i32,
    pub timestamp: u16,
}

impl Packet {
    /// 6.1. `INTF_CONFIG0` bit 4 picks the byte order, as for the sensor registers.
    fn bytes(&self, layout: Layout, big_endian: bool) -> [u8; LONGEST] {
        let word = |value: i32| if big_endian { (value as u16).to_be_bytes() } else { (value as u16).to_le_bytes() };
        let mut out = [0; LONGEST];
        let mut at = 0;
        let mut put = |bytes: &[u8]| {
            out[at..at + bytes.len()].copy_from_slice(bytes);
            at += bytes.len();
        };
        put(&[layout.header]);
        for (n, axis) in self.axes.iter().enumerate() {
            if if n < 3 { layout.accel } else { layout.gyro } {
                put(&word(if layout.fine { axis >> 4 } else { *axis }));
            }
        }
        if layout.fine {
            put(&word(self.temperature));
            put(&word(i32::from(self.timestamp)));
            for n in 0..3 {
                put(&[((self.axes[n] & 0xF) << 4 | self.axes[n + 3] & 0xF) as u8]);
            }
        } else {
            put(&[self.temperature as u8]);
            if layout.accel && layout.gyro {
                put(&word(i32::from(self.timestamp)));
            }
        }
        out
    }
}

#[derive(Default)]
pub(super) struct Fifo {
    packets: VecDeque<([u8; LONGEST], usize)>,
    /// Bytes stored, and how many of them have been read from the first packet.
    stored: usize,
    taken: usize,
    pub lost: u16,
}

pub(super) enum Stored {
    Yes,
    /// Stream mode: the oldest packet made room.
    Overwrote,
    /// Stop-on-full mode: the new packet is gone.
    Refused,
}

impl Fifo {
    /// Bytes waiting to be read.
    pub fn len(&self) -> usize {
        self.stored - self.taken
    }
    pub fn clear(&mut self) {
        self.packets.clear();
        (self.stored, self.taken) = (0, 0);
    }
    pub fn is_full(&self, layout: Layout) -> bool {
        self.stored + layout.size > layout.capacity()
    }
    pub fn push(&mut self, packet: &Packet, layout: Layout, big_endian: bool, stop_on_full: bool) -> Stored {
        let mut result = Stored::Yes;
        while self.is_full(layout) {
            self.lost = self.lost.saturating_add(1);
            if stop_on_full {
                return Stored::Refused;
            }
            result = Stored::Overwrote;
            self.drop_first();
        }
        self.packets.push_back((packet.bytes(layout, big_endian), layout.size));
        self.stored += layout.size;
        result
    }
    fn drop_first(&mut self) {
        if let Some((_, size)) = self.packets.pop_front() {
            self.stored -= size;
            self.taken = 0;
        }
    }
    /// A burst starts. Without `FIFO_RESUME_PARTIAL_RD` (14.45) a packet that was read in part starts again.
    pub fn begin_read(&mut self, resume: bool) {
        if !resume {
            self.taken = 0;
        }
    }
    /// The next byte; 0xFF is a header with the "empty" bit set (6.2).
    pub fn peek(&self) -> u8 {
        self.packets.front().map_or(0xFF, |(bytes, _)| bytes[self.taken])
    }
    /// Takes the next byte out.
    pub fn read(&mut self) -> u8 {
        let value = self.peek();
        if let Some((_, size)) = self.packets.front() {
            self.taken += 1;
            if self.taken == *size {
                self.drop_first();
            }
        }
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet_layouts() {
        let packet = Packet { axes: [0x0102, 0x0304, 0x0506, 0x0708, 0x090A, 0x0B0C], temperature: 0x11, timestamp: 0x2122 };
        let bytes = |config, big| {
            let layout = Layout::new(config).expect("packets on");
            packet.bytes(layout, big)[..layout.size].to_vec()
        };
        assert_eq!(bytes(1, true), [0x40, 1, 2, 3, 4, 5, 6, 0x11]);
        assert_eq!(bytes(2, true), [0x20, 7, 8, 9, 10, 11, 12, 0x11]);
        assert_eq!(bytes(3, true), [0x68, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 0x11, 0x21, 0x22]);
        assert_eq!(bytes(3, false), [0x68, 2, 1, 4, 3, 6, 5, 8, 7, 10, 9, 12, 11, 0x11, 0x22, 0x21]);
        assert!(Layout::new(0x04).is_none(), "temperature alone makes no packets");
        let packet = Packet { axes: [0x12344, -4, 0x54320, 0x6789A, -2, 0x0CDEE], temperature: 0x1516, timestamp: 0x2122 };
        let layout = Layout::new(0x10).expect("packets on");
        #[rustfmt::skip]
        assert_eq!(packet.bytes(layout, true), [
            0x78, 0x12, 0x34, 0xFF, 0xFF, 0x54, 0x32, 0x67, 0x89, 0xFF, 0xFF, 0x0C, 0xDE, 0x15, 0x16, 0x21, 0x22,
            0x4A, 0xCE, 0x0E,
        ]);
    }
}
