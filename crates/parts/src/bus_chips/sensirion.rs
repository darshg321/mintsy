//! What the Sensirion sensors share: words with a checksum, and answers that can be read once.

/// CRC-8, polynomial 0x31, start 0xFF (SHT40 datasheet, table 7).
pub(super) fn crc(bytes: &[u8]) -> u8 {
    bytes
        .iter()
        .fold(0xFF, |crc, byte| (0..8).fold(crc ^ byte, |crc: u8, _| if crc & 0x80 != 0 { crc << 1 ^ 0x31 } else { crc << 1 }))
}

/// `value` as a share of a 16-bit word.
pub(super) fn ticks(value: f64, zero: f64, span: f64) -> u16 {
    ((value - zero) / span * 65535.0).round().clamp(0.0, 65535.0) as u16
}

/// Up to six words with their checksums, waiting to be read.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Answer {
    bytes: [u8; 18],
    length: usize,
    at: usize,
    opened: bool,
}

impl Answer {
    pub fn new(words: &[u16]) -> Self {
        let mut answer = Self::default();
        for (chunk, word) in answer.bytes.as_chunks_mut::<3>().0.iter_mut().zip(words) {
            let [high, low] = word.to_be_bytes();
            *chunk = [high, low, crc(&[high, low])];
            answer.length += 3;
        }
        answer
    }
    /// A read header: true once, and only if there is something to read.
    pub fn open(&mut self) -> bool {
        self.length > 0 && !std::mem::replace(&mut self.opened, true)
    }
    /// The next byte; high bits when there is no more.
    pub fn next(&mut self) -> u8 {
        let value = if self.at < self.length { self.bytes[self.at] } else { 0xFF };
        self.at += 1;
        value
    }
}

/// A serial number for the part called `reference`, the same in every run.
pub(super) fn serial(reference: &str) -> [u16; 3] {
    let hash = reference.bytes().fold(0xCBF2_9CE4_8422_2325, |h: u64, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3));
    [(hash >> 32) as u16, (hash >> 16) as u16, hash as u16]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SHT40 datasheet table 7, SGP40 datasheet table 10.
    #[test]
    fn checksum_examples() {
        for (word, wanted) in [(0xBEEF_u16, 0x92), (0x8000, 0xA2), (0x6666, 0x93), (0x0000, 0x81), (0xFFFF, 0xAC)] {
            assert_eq!(crc(&word.to_be_bytes()), wanted, "{word:04X}");
        }
    }
}
