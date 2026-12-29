//! The SPI NOR flash chip inside a module, seen as commands. Owner: espsoc.
//!
//! Modules come with flash of several makers; this one behaves like a Winbond W25Q-JV of the module's size, with the
//! command set, status registers and typical times of the W25Q128JV datasheet (revision F, section 9.6).
use crate::clock::{TICK_HZ, Ticks};
use crate::memory::Memory;
use corekit::BlockId;

const fn us(time: u64) -> Ticks {
    time * (TICK_HZ / 1_000_000)
}
const PAGE_PROGRAM: Ticks = us(400);
const ERASE_4K: Ticks = us(45_000);
const ERASE_32K: Ticks = us(120_000);
const ERASE_64K: Ticks = us(150_000);
/// 40 s for the 16 MB of the W25Q128JV.
const ERASE_MEGABYTE: Ticks = us(2_500_000);
const WRITE_STATUS: Ticks = us(10_000);

const PAGE: usize = 256;

/// Status register 1.
const BUSY: u8 = 1 << 0;
const ENABLED: u8 = 1 << 1;
/// Status register 2: quad mode, suspended.
const QUAD: u8 = 1 << 1;
const SUSPENDED: u8 = 1 << 7;

/// What a memory chip hears while its chip select is low.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Command<'a> {
    pub code: u16,
    pub address: u32,
    /// Follows the address.
    pub sent: &'a [u8],
    /// Data lines that carry the command itself.
    pub lanes: u32,
    /// Data travels on four lines.
    pub quad: bool,
    /// Length of the address and of the pause behind it, for a chip that hears bytes one by one.
    pub address_bytes: u32,
    pub dummy_bytes: u32,
}

impl Command<'_> {
    pub fn plain(code: u8) -> Self {
        Self { code: u16::from(code), lanes: 1, ..Self::default() }
    }
    /// The chip only sees bytes. ESP-IDF erases with 16 address bits from the address register and the last 8 from the data
    /// buffer, which is the same to the chip.
    pub fn with_whole_address(mut self) -> Self {
        while let (1..=2, [first, rest @ ..]) = (self.address_bytes, self.sent) {
            self.address = self.address << 8 | u32::from(*first);
            self.address_bytes += 1;
            self.sent = rest;
        }
        self
    }
}

#[derive(Debug)]
pub(crate) struct Nor {
    block: BlockId,
    /// Bytes, a power of two.
    size: usize,
    status: [u8; 3],
    busy_until: Ticks,
    /// What is left of an operation that was suspended.
    rest: Option<Ticks>,
    asleep: bool,
    reset_enabled: bool,
    unique: u64,
}

impl Nor {
    pub fn new(block: BlockId, size: usize, unique: u64) -> Self {
        Self { block, size, status: [0, 0, 0x60], busy_until: 0, rest: None, asleep: false, reset_enabled: false, unique }
    }

    pub fn busy(&self, now: Ticks) -> bool {
        now < self.busy_until
    }
    pub fn busy_until(&self) -> Ticks {
        self.busy_until
    }
    /// A change of the contents is under way or has been allowed.
    fn writable(&self, now: Ticks) -> bool {
        self.status[0] & ENABLED != 0 && !self.busy(now)
    }
    fn start(&mut self, now: Ticks, time: Ticks) {
        self.status[0] &= !ENABLED;
        self.busy_until = now + time;
    }

    fn erase(&mut self, mem: &mut Memory, now: Ticks, address: usize, length: usize, time: Ticks) {
        if !self.writable(now) {
            return;
        }
        let from = (address % self.size) & !(length - 1);
        if let Some(bytes) = mem.block_mut(self.block, from..from + length) {
            bytes.fill(0xFF);
        }
        self.start(now, time);
    }

    /// One command. `out` is what the controller clocks in.
    pub fn command(&mut self, mem: &mut Memory, now: Ticks, command: Command, out: &mut [u8]) {
        out.fill(0xFF);
        let Command { code, address, sent, lanes, quad, .. } = command;
        if lanes != 1 {
            return; // the firmware speaks to the PSRAM, or in a mode this chip does not have
        }
        let at = address as usize;
        // busy or asleep, a chip hears only a few commands
        let heard = match code {
            0x05 | 0x15 | 0x35 | 0x66 | 0x75 | 0x99 => !self.asleep,
            0xAB => true,
            _ => !self.busy(now) && !self.asleep,
        };
        if !heard || quad && self.status[1] & QUAD == 0 {
            return;
        }
        let reset_enabled = std::mem::replace(&mut self.reset_enabled, code == 0x66);
        match code {
            // read, fast read, dual, quad, each also with a 4-byte address
            0x03 | 0x0B | 0x3B | 0xBB | 0x6B | 0xEB | 0x13 | 0x0C | 0x3C | 0xBC | 0x6C | 0xEC => {
                let contents = mem.block(self.block);
                for (n, byte) in out.iter_mut().enumerate() {
                    *byte = contents.get((at + n) % self.size).copied().unwrap_or(0xFF);
                }
            }
            0x05 => {
                let busy = if self.busy(now) { BUSY } else { 0 };
                out.fill(self.status[0] | busy);
            }
            0x35 => out.fill(self.status[1] | if self.rest.is_some() { SUSPENDED } else { 0 }),
            0x15 => out.fill(self.status[2]),
            0x06 | 0x50 => self.status[0] |= ENABLED,
            0x04 => self.status[0] &= !ENABLED,
            0x01 | 0x31 | 0x11 if self.writable(now) => {
                let first = match code {
                    0x01 => 0,
                    0x31 => 1,
                    _ => 2,
                };
                for (register, value) in self.status.iter_mut().skip(first).zip(sent) {
                    *register = *value;
                }
                self.status[0] &= !(BUSY | ENABLED);
                self.status[1] &= !SUSPENDED;
                self.start(now, WRITE_STATUS);
            }
            0x02 | 0x32 | 0x12 | 0x34 if self.writable(now) => {
                // bits only fall, and the address wraps inside its page
                let page = (at % self.size) & !(PAGE - 1);
                let skipped = sent.len().saturating_sub(PAGE); // more than a page: the last bytes count
                for (n, value) in sent.iter().enumerate().skip(skipped) {
                    let to = page + (at + n) % PAGE;
                    if let Some([byte]) = mem.block_mut(self.block, to..to + 1) {
                        *byte &= value;
                    }
                }
                self.start(now, PAGE_PROGRAM);
            }
            0x20 | 0x21 => self.erase(mem, now, at, 0x1000, ERASE_4K),
            0x52 => self.erase(mem, now, at, 0x8000, ERASE_32K),
            0xD8 | 0xDC => self.erase(mem, now, at, 0x1_0000, ERASE_64K),
            0x60 | 0xC7 => self.erase(mem, now, 0, self.size, ERASE_MEGABYTE * (self.size as Ticks >> 20)),
            0x75 if self.busy(now) && self.rest.is_none() => {
                self.rest = Some(self.busy_until - now);
                self.busy_until = now + us(20);
            }
            0x7A => {
                if let Some(rest) = self.rest.take() {
                    self.busy_until = now + rest;
                }
            }
            0xB9 => self.asleep = true,
            0xAB => {
                self.asleep = false;
                out.fill(self.size.trailing_zeros() as u8 - 1);
            }
            0x99 if reset_enabled => {
                self.status[0] &= !ENABLED;
                self.rest = None;
                self.busy_until = now + us(30);
            }
            // maker Winbond, type SPI, capacity as a power of two
            0x9F => copy(out, &[0xEF, 0x40, self.size.trailing_zeros() as u8]),
            0x90 => copy(out, &[0xEF, self.size.trailing_zeros() as u8 - 1]),
            0x4B => copy(out, &self.unique.to_be_bytes()),
            _ => {}
        }
    }
}

fn copy(out: &mut [u8], from: &[u8]) {
    for (to, from) in out.iter_mut().zip(from.iter().cycle()) {
        *to = *from;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory;

    fn chip() -> (Nor, Memory) {
        let (mem, blocks) = memory::build(&crate::S3, &vec![0xFF; 0x10_0000], 0).unwrap();
        (Nor::new(blocks.flash, 0x10_0000, 1), mem)
    }

    #[test]
    fn programming_needs_permission_time_and_an_erased_page() {
        let (mut nor, mut mem) = chip();
        let mut two = [0; 2];
        nor.command(&mut mem, 0, Command { address: 0x1000, sent: &[0x55, 0xAA], ..Command::plain(0x02) }, &mut []); // no write enable
        nor.command(&mut mem, 0, Command { address: 0x1000, ..Command::plain(0x03) }, &mut two);
        assert_eq!(two, [0xFF, 0xFF]);
        nor.command(&mut mem, 0, Command::plain(0x06), &mut []);
        nor.command(&mut mem, 0, Command { address: 0x10FF, sent: &[0x55, 0xAA], ..Command::plain(0x02) }, &mut []); // wraps to the start of the page
        nor.command(&mut mem, us(399), Command::plain(0x05), &mut two);
        assert_eq!(two[0] & 3, 1);
        nor.command(&mut mem, us(399), Command { address: 0x1000, ..Command::plain(0x03) }, &mut two);
        assert_eq!(two, [0xFF, 0xFF]); // deaf while busy
        nor.command(&mut mem, us(400), Command { address: 0x1000, ..Command::plain(0x03) }, &mut two);
        assert_eq!(two, [0xAA, 0xFF]);
        nor.command(&mut mem, us(400), Command::plain(0x06), &mut []);
        nor.command(&mut mem, us(400), Command { address: 0x1000, sent: &[0x0F], ..Command::plain(0x02) }, &mut []);
        assert_eq!(mem.block(nor.block)[0x1000], 0x0A); // only clears bits
        nor.command(&mut mem, us(1000), Command::plain(0x06), &mut []);
        nor.command(&mut mem, us(1000), Command { address: 0x1234, ..Command::plain(0x20) }, &mut []);
        assert_eq!(mem.block(nor.block)[0x1000], 0xFF);
    }

    #[test]
    fn an_address_may_be_split_between_two_registers() {
        let command = Command { address: 0x2910, address_bytes: 2, sent: &[0x07, 0xAA], ..Command::plain(0x20) };
        let whole = command.with_whole_address();
        assert_eq!((whole.address, whole.address_bytes, whole.sent), (0x29_1007, 3, &[0xAA][..]));
        let plain = Command { sent: &[2], ..Command::plain(0x31) }; // no address at all
        assert_eq!(plain.with_whole_address().sent, [2]);
    }

    #[test]
    fn identifies_itself_and_reads_on_four_lines_only_when_told_to() {
        let (mut nor, mut mem) = chip();
        mem.block_mut(nor.block, 0..1).unwrap()[0] = 0xE9;
        let mut id = [0; 3];
        nor.command(&mut mem, 0, Command::plain(0x9F), &mut id);
        assert_eq!(id, [0xEF, 0x40, 20]); // 2^20 = 1 MB
        let mut byte = [0];
        nor.command(&mut mem, 0, Command { quad: true, ..Command::plain(0xEB) }, &mut byte);
        assert_eq!(byte, [0xFF]);
        nor.command(&mut mem, 0, Command::plain(0x06), &mut []);
        nor.command(&mut mem, 0, Command { sent: &[QUAD], ..Command::plain(0x31) }, &mut []);
        nor.command(&mut mem, us(10_000), Command { quad: true, ..Command::plain(0xEB) }, &mut byte);
        assert_eq!(byte, [0xE9]);
    }
}
