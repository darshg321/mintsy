//! The FIFO of the ICM-42688-P, chapter 6. The ICM-456xx use it too: their packets look the same.
use std::collections::VecDeque;

const BYTES: usize = 2048; // 6.3
/// 6.2: a header with the "empty" bit set.
const EMPTY: u8 = 0xFF;
/// Longest packet, with 20-bit data.
const LONGEST: usize = 20;

/// What `FIFO_CONFIG1` asks for (6.4). High resolution wins over the other settings.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Layout {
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
    /// 8 bytes for one sensor, 16 for both, 20 with high resolution, as the ICM-456xx choose them.
    pub fn of_sensors([accel, gyro]: [bool; 2], fine: bool, timestamp: bool) -> Option<Self> {
        let size = match (accel, gyro) {
            _ if fine => LONGEST,
            (true, true) => 16,
            (false, false) => return None,
            _ => 8,
        };
        let flag = |on: bool, bit: u8| u8::from(on) * bit;
        let header = flag(accel || fine, 0x40) | flag(gyro || fine, 0x20) | flag(fine, 0x10) | flag(timestamp && size > 8, 0x08);
        Some(Self { header, accel: accel || fine, gyro: gyro || fine, fine, size })
    }
    /// The header bits that say "the rate changed since the last packet", for accelerometer and gyro.
    pub fn with_flags(self, [accel, gyro]: [bool; 2]) -> Self {
        Self { header: self.header | u8::from(accel) << 1 | u8::from(gyro), ..self }
    }
}

pub(crate) struct Packet {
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

pub(crate) struct Fifo {
    /// Room in bytes, and packets of it that stay free.
    bytes: usize,
    spare: usize,
    /// What reading an empty FIFO gives.
    empty: u8,
    packets: VecDeque<([u8; LONGEST], usize)>,
    /// Bytes stored, and how many of them have been read from the first packet.
    stored: usize,
    taken: usize,
    pub lost: u16,
}

impl Default for Fifo {
    /// 6.3: one packet stays free so that reading and writing never meet.
    fn default() -> Self {
        Self::new(BYTES, 1, EMPTY)
    }
}

pub(crate) enum Stored {
    Yes,
    /// Stream mode: the oldest packet made room.
    Overwrote,
    /// Stop-on-full mode: the new packet is gone.
    Refused,
}

impl Fifo {
    pub fn new(bytes: usize, spare: usize, empty: u8) -> Self {
        Self { bytes, spare, empty, packets: VecDeque::new(), stored: 0, taken: 0, lost: 0 }
    }
    /// Another depth. Drops what is in it.
    pub fn resize(&mut self, bytes: usize) {
        self.bytes = bytes;
        self.clear();
    }
    /// Bytes waiting to be read.
    pub fn len(&self) -> usize {
        self.stored - self.taken
    }
    pub fn clear(&mut self) {
        self.packets.clear();
        (self.stored, self.taken) = (0, 0);
    }
    pub fn is_full(&self, layout: Layout) -> bool {
        self.stored + layout.size > (self.bytes / layout.size - self.spare) * layout.size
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
    /// The byte that `read` is going to return.
    pub fn peek(&self) -> u8 {
        self.packets.front().map_or(self.empty, |(bytes, _)| bytes[self.taken])
    }
    pub fn read(&mut self) -> u8 {
        let Some((bytes, size)) = self.packets.front() else { return self.empty };
        let (value, size) = (bytes[self.taken], *size);
        self.taken += 1;
        if self.taken == size {
            self.drop_first();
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
