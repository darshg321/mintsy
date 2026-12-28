//! The flash of a module that has the chip and its flash in one part: a common 25-series memory with 4 KB sectors, quad reads
//! and the "continuous read" mode that boot programs switch on. Numbers from the W25Q16JV datasheet, which the Raspberry Pi Pico
//! carries. On a board with a flash chip of its own, that chip is used instead.
use board::Ns;

const PAGE: usize = 256;
/// tPP, tSE, tBE1, tBE2 and tCE, typical (W25Q16JV, 9.6).
const PROGRAM: Ns = 400_000;
const SECTOR: Ns = 45_000_000;
const HALF_BLOCK: Ns = 120_000_000;
const BLOCK: Ns = 150_000_000;
const CHIP: Ns = 5_000_000_000;

#[derive(Debug, Default)]
pub(crate) struct Nor {
    pub bytes: Vec<u8>,
    id: [u8; 8],
    status: [u8; 3],
    write_enabled: bool,
    busy_until: Ns,
    /// Bytes since the select line went low, and the command.
    count: usize,
    code: u8,
    /// The command before this selection.
    last: u8,
    address: usize,
    /// Reads go on without a command after the mode bits asked for it.
    continuous: bool,
    page: Vec<(usize, u8)>,
    data: Vec<u8>,
}

impl Nor {
    pub fn new(bytes: Vec<u8>, seed: u64) -> Self {
        // QE is set at the factory in the "IQ" version, which is what these modules have
        Self { bytes, id: (0xE661_0000_0000_0000 | seed).to_be_bytes(), status: [0, 2, 0], ..Self::default() }
    }
    pub fn select(&mut self) {
        (self.count, self.code) = if self.continuous { (1, 0xEB) } else { (0, 0) };
        self.address = 0;
        self.page.clear();
        self.data.clear();
    }
    /// Until when the last question, asked again, has the same answer; 0 if it was not one for the state.
    pub fn same_until(&self, now: Ns) -> Ns {
        match if self.count == 0 { self.last } else { self.code } {
            0x05 | 0x35 | 0x15 if self.is_busy(now) => self.busy_until,
            0x05 | 0x35 | 0x15 => Ns::MAX,
            _ => 0,
        }
    }
    fn is_busy(&self, now: Ns) -> bool {
        now < self.busy_until
    }
    /// Bytes between the address and the data.
    fn gap(&self) -> usize {
        match self.code {
            0x0B | 0x3B | 0x6B | 0xBB => 1,
            0xEB => 3,
            _ => 0,
        }
    }

    pub fn exchange(&mut self, value: u8, now: Ns) -> u8 {
        let n = self.count;
        self.count += 1;
        if n == 0 {
            self.code = value;
            return 0xFF;
        }
        let answer = match self.code {
            0x9F => [0xEF, 0x40, self.bytes.len().trailing_zeros() as u8][(n - 1) % 3],
            0x90 if n > 3 => [0xEF, self.bytes.len().trailing_zeros() as u8 - 1][n % 2],
            0xAB if n > 3 => self.bytes.len().trailing_zeros() as u8 - 1,
            0x4B if n > 4 => self.id[(n - 5) % 8],
            0x05 => self.status[0] | u8::from(self.is_busy(now)) | u8::from(self.write_enabled) << 1,
            0x35 => self.status[1],
            0x15 => self.status[2],
            0x01 | 0x31 | 0x11 => {
                self.data.push(value);
                0xFF
            }
            0x03 | 0x0B | 0x3B | 0x6B | 0xBB | 0xEB if n > 3 + self.gap() && !self.is_busy(now) => {
                let at = self.address % self.bytes.len();
                self.address += 1;
                self.bytes[at]
            }
            0x02 | 0x32 if n > 3 => {
                self.page.push((self.address, value));
                self.address = self.address & !(PAGE - 1) | (self.address + 1) & (PAGE - 1);
                0xFF
            }
            _ => 0xFF,
        };
        if (1..=3).contains(&n) && !matches!(self.code, 0x01 | 0x31 | 0x11 | 0x9F | 0x05 | 0x35 | 0x15) {
            self.address = self.address << 8 | usize::from(value);
        }
        if n == 4 && matches!(self.code, 0xEB | 0xBB) {
            self.continuous = value & 0x30 == 0x20; // M5-4 = 1, 0
        }
        answer
    }

    /// The select line goes up: what was asked for begins.
    pub fn deselect(&mut self, now: Ns) {
        self.last = self.code;
        let complete = self.count == 4;
        // two bytes of ones end the continuous mode, whatever they were meant to be (8.2.36)
        if self.count > 0 && self.count < 4 && self.code == 0xEB {
            self.continuous = false;
        }
        if self.is_busy(now) {
            return;
        }
        let size = self.bytes.len();
        let block = |address: usize, length: usize| (address % size) & !(length - 1);
        let may_write = std::mem::take(&mut self.write_enabled);
        let mut erase = |from: usize, length: usize, time: Ns| {
            self.bytes[from..from + length].fill(0xFF);
            self.busy_until = now + time;
        };
        match self.code {
            0x06 => self.write_enabled = true,
            0x04 | 0x05 | 0x35 | 0x15 => self.write_enabled = may_write && self.code != 0x04,
            0x20 if may_write && complete => erase(block(self.address, 0x1000), 0x1000, SECTOR),
            0x52 if may_write && complete => erase(block(self.address, 0x8000), 0x8000, HALF_BLOCK),
            0xD8 if may_write && complete => erase(block(self.address, 0x1_0000), 0x1_0000, BLOCK),
            0x60 | 0xC7 if may_write => erase(0, size, CHIP),
            0x02 | 0x32 if may_write && !self.page.is_empty() => {
                for (at, value) in self.page.drain(..) {
                    self.bytes[at % size] &= value;
                }
                self.busy_until = now + PROGRAM;
            }
            0x01 | 0x31 | 0x11 if may_write => {
                let first = [0x01, 0x31, 0x11].iter().position(|code| *code == self.code).unwrap_or(0);
                for (index, value) in self.data.drain(..).enumerate() {
                    if let Some(status) = self.status.get_mut(first + index) {
                        *status = value;
                    }
                }
                self.status[0] &= 0xFC; // BUSY and WEL are not for writing
                self.busy_until = now + 10_000_000;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(nor: &mut Nor, now: Ns, bytes: &[u8], answers: usize) -> Vec<u8> {
        nor.select();
        for byte in bytes {
            nor.exchange(*byte, now);
        }
        let answer = (0..answers).map(|_| nor.exchange(0xFF, now)).collect();
        nor.deselect(now);
        answer
    }

    #[test]
    fn erase_program_read() {
        let mut nor = Nor::new(vec![0; 2 << 20], 1);
        assert_eq!(command(&mut nor, 0, &[0x9F], 3), [0xEF, 0x40, 0x15]);
        command(&mut nor, 0, &[0x20, 0, 0x10, 0], 0);
        assert_eq!(nor.bytes[0x1000], 0, "without write enable");
        command(&mut nor, 0, &[0x06], 0);
        command(&mut nor, 0, &[0x20, 0, 0x10, 0], 0);
        assert_eq!(command(&mut nor, 1_000, &[0x05], 1)[0] & 3, 1);
        let later = SECTOR + 1;
        command(&mut nor, later, &[0x06], 0);
        // wraps inside of the page
        command(&mut nor, later, &[0x02, 0, 0x10, 0xFF, 0x12, 0x34], 0);
        let at = later + PROGRAM + 1;
        assert_eq!(command(&mut nor, at, &[0x03, 0, 0x10, 0xFF], 1), [0x12]);
        assert_eq!(command(&mut nor, at, &[0x03, 0, 0x10, 0x00], 2), [0x34, 0xFF]);
        assert_eq!(command(&mut nor, at, &[0xEB, 0, 0x10, 0xFF, 0xA0, 0, 0], 1), [0x12]);
        // the command is left out now, until the mode bits say otherwise
        assert_eq!(command(&mut nor, at, &[0, 0x10, 0x00, 0, 0, 0], 1), [0x34]);
        assert_eq!(command(&mut nor, at, &[0x9F], 3), [0xEF, 0x40, 0x15]);
    }
}
