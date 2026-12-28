//! What the Sensirion sensors share: words with a checksum, answers that can be read once, and what is said to programs in a
//! hurry.
use super::shell::Io;
use board::{Kind, Ns, Severity, Story};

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

/// How a program waits for a result. The models take the typical time, a real chip up to the longest one of the datasheet. A
/// program may ask until it gets an answer, or wait for the longest time; less, without asking again, fails on some chips.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Wait {
    since: Ns,
    /// 0 after commands that nobody has to wait for.
    longest: Ns,
    /// The first time it asked in vain.
    refused: Option<Ns>,
    served: bool,
}

impl Wait {
    /// A measurement begins. Says so if nobody got the result of the last one, because it was asked for too early.
    pub fn begin(&mut self, io: &mut Io, longest: Ns) {
        if let (Some(at), false) = (self.refused, self.served) {
            let (waited, needed) = (ms(at - self.since), ms(self.longest));
            io.tell(Severity::Warning, Kind::Silent, |name| {
                Story::new(format!("{name} is asked for its result before it is ready, and not again: it gives none"))
                    .shows("asked after", format!("{waited} ms"))
                    .shows("may measure for", format!("{needed} ms"))
            });
        }
        *self = Self { since: io.now(), longest, refused: None, served: false };
    }

    /// Somebody asks for the result.
    pub fn asked(&mut self, io: &mut Io, ready: bool) {
        if self.longest == 0 || self.served {
            return;
        }
        let waited = io.now() - self.since;
        if !ready {
            self.refused.get_or_insert(io.now());
            return;
        }
        self.served = true;
        if self.refused.is_none() && waited < self.longest {
            let (waited, needed) = (ms(waited), ms(self.longest));
            io.tell(Severity::Warning, Kind::Silent, |name| {
                Story::new(format!("{name} is read before every chip of its type is ready"))
                    .shows("asked after", format!("{waited} ms"))
                    .shows("may measure for", format!("{needed} ms"))
            });
        }
    }
}

fn ms(time: Ns) -> f64 {
    (time as f64 / 1e5).round() / 10.0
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
