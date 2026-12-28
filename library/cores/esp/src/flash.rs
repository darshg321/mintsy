//! SPI0 and SPI1, the memory controllers of the flash and the PSRAM (TRM 4.3.3 names them; the manual does not describe their
//! registers, `soc/spi_mem_reg.h` and `hal/spimem_flash_ll.h` of ESP-IDF do). Owner: espsoc.
//!
//! SPI0 serves the cache, which reads memory directly here (`cache.rs`), so its registers only keep their values. SPI1 sends
//! the commands of the firmware: single bits of `SPI_MEM_CMD` for the usual ones, `USR` for any.
use crate::clock::{TICK_HZ, Ticks};
use crate::events::NEVER;
use crate::interrupt::source;
use crate::memory::Memory;
use crate::nor::{Command, Nor};
use crate::outside::Outside;
use crate::psram::Psram;
use crate::soc::Soc;

/// Reset values that are not zero.
const RESET: [(usize, u32); 25] = [
    (0x08, 0x2C_A000),
    (0x0C, 0xFFC),
    (0x10, 0x2C21),
    (0x14, 0x3_0103),
    (0x18, 0x8000_0000),
    (0x1C, 0x5C00_0007),
    (0x20, 0x7000_0000),
    (0x34, 0x2),
    (0x38, 0xFFFF_FFFF),
    (0x40, 0x55_C070),
    (0x50, 0x3_0103),
    (0x98, 0x14),
    (0xA0, 0xEAF4),
    (0xCC, 0xA),
    (0xDC, 0xB084),
    (0xE0, 0x3020),
    (0xE4, 0x3020),
    (0xE8, 0x1),
    (0x3FC, 0x210_1040),
    (0x44, 0),
    (0x48, 0),
    (0x4C, 0),
    (0x54, 0),
    (0x9C, 0),
    (0xA4, 0),
];

const CMD: usize = 0x00;
const ADDR: usize = 0x04;
const CTRL: usize = 0x08;
const CLOCK: usize = 0x14;
const USER: usize = 0x18;
const USER1: usize = 0x1C;
const USER2: usize = 0x20;
const MOSI_DLEN: usize = 0x24;
const MISO_DLEN: usize = 0x28;
const RD_STATUS: usize = 0x2C;
const MISC: usize = 0x34;
const BUFFER: usize = 0x58;
const SUS_CMD: usize = 0x9C;
const SUS_CTRL: usize = 0xA0;
const SUS_STATUS: usize = 0xA4;
const CORE_CLK_SEL: usize = 0xEC;
const INT_ENA: usize = 0xF0;
const INT_CLR: usize = 0xF4;
const INT_RAW: usize = 0xF8;
const INT_ST: usize = 0xFC;

/// Bits of `SPI_MEM_CMD`.
const USR: u32 = 1 << 18;
/// "Program or erase follows": only matters for automatic suspend.
const PE: u32 = 1 << 17;

#[derive(Debug)]
pub(crate) struct FlashSpi {
    regs: [u32; 0x100],
    /// The command bits stay set until then.
    pub done_at: Ticks,
}

/// How the controllers were when a loop last came round, with the time that was left in place of `done_at`.
#[derive(Debug, Default)]
pub(crate) struct Rounds {
    spi: Option<Box<[FlashSpi; 2]>>,
    /// Something else has been going on since.
    pub others: bool,
    /// The latest `done_at`.
    over: Ticks,
}

impl FlashSpi {
    pub fn new() -> Self {
        let mut regs = [0; 0x100];
        for (offset, value) in RESET {
            regs[offset / 4] = value;
        }
        Self { regs, done_at: 0 }
    }
    fn reg(&self, offset: usize) -> u32 {
        self.regs[offset / 4]
    }
    fn on(&self, offset: usize, bit: u32) -> bool {
        self.reg(offset) >> bit & 1 != 0
    }

    /// The data buffer, 64 bytes, from byte `from` on.
    fn sent(&self, from: usize, count: usize) -> [u8; 64] {
        let mut bytes = [0; 64];
        for (n, byte) in bytes.iter_mut().enumerate().take(count) {
            let at = (from + n) % 64;
            *byte = (self.regs[BUFFER / 4 + at / 4] >> (8 * (at % 4))) as u8;
        }
        bytes
    }
    fn received(&mut self, from: usize, bytes: &[u8]) {
        for (n, byte) in bytes.iter().enumerate() {
            let at = (from + n) % 64;
            let (word, shift) = (&mut self.regs[BUFFER / 4 + at / 4], 8 * (at % 4));
            *word = *word & !(0xFF << shift) | u32::from(*byte) << shift;
        }
    }

    /// Ticks per clock on the wire. `CORE_CLK_SEL`: 80, 120, 160, 240 MHz while the PLL runs, the APB clock otherwise.
    fn clock(&self, apb: Ticks, pll: bool) -> Ticks {
        let core = if pll { [6, 4, 3, 2][(self.reg(CORE_CLK_SEL) & 3) as usize] } else { apb };
        if self.on(CLOCK, 31) { core } else { core * (Ticks::from(self.reg(CLOCK) >> 16 & 0xFF) + 1) }
    }
}

/// The chips behind the controllers.
#[derive(Debug)]
pub(crate) struct Memories {
    /// Inside the module or the package.
    pub flash: Nor,
    pub psram: Option<Psram>,
    /// Set when the flash is a chip on the board. `flash` is not used then.
    pub outside: Option<Outside>,
}

impl Soc {
    /// Both controllers. The chips behind them keep their state, as they have no reset line.
    pub(crate) fn flash_reset(&mut self, mem: &mut Memory) {
        self.flash_spi = [FlashSpi::new(), FlashSpi::new()];
        self.set_source(source::SPI1, false);
        if self.memories.outside.is_some() {
            self.outside_idle(mem);
        }
    }

    /// One command to the flash, wherever it is.
    fn flash_chip(&mut self, mem: &mut Memory, n: usize, command: Command, out: &mut [u8]) {
        // questions about its state change nothing
        self.rounds.others |= !matches!(command.code, 0x05 | 0x15 | 0x35);
        if self.memories.outside.is_none() {
            self.memories.flash.command(mem, self.now, command, out);
        } else {
            let hz = TICK_HZ / self.flash_clock(n);
            self.outside_command(mem, command, out, hz as u32);
        }
    }
    /// When the command that is under way is over. Nothing is to be done then, so it is no event, but whoever waits looks again.
    #[inline]
    pub(crate) fn flash_done(&self) -> Ticks {
        // asked after every access of a core, and nearly always there is nothing under way
        if self.now >= self.rounds.over {
            return NEVER;
        }
        let after = |at: Ticks| if at > self.now { at } else { NEVER };
        after(self.flash_spi[0].done_at).min(after(self.flash_spi[1].done_at))
    }

    /// See `Bus::again`: code that waits for the flash asks for its state again and again, some microseconds each time, while an
    /// erase takes many milliseconds.
    pub(crate) fn flash_again(&mut self) -> Option<Ticks> {
        let others = std::mem::replace(&mut self.rounds.others, false);
        let left = |spi: &FlashSpi| spi.done_at.saturating_sub(self.now);
        let same = |(before, now): (&FlashSpi, &FlashSpi)| before.done_at == left(now) && before.regs == now.regs;
        if self.rounds.spi.as_ref().is_some_and(|before| before.iter().zip(&self.flash_spi).all(same)) {
            let end = self.memories.flash.busy_until().min(self.events.next());
            return Some(end).filter(|end| !others && self.memories.outside.is_none() && *end > self.now);
        }
        let after = self.flash_spi.each_ref().map(|spi| FlashSpi { regs: spi.regs, done_at: left(spi) });
        match &mut self.rounds.spi {
            Some(before) => **before = after,
            None => self.rounds.spi = Some(Box::new(after)),
        }
        None
    }

    /// See `Bus::pass`.
    pub(crate) fn flash_pass(&mut self, time: Ticks) {
        for spi in self.flash_spi.iter_mut().filter(|spi| spi.done_at > self.now) {
            spi.done_at += time;
        }
        self.rounds.over += time;
        self.now += time;
    }

    fn flash_clock(&self, n: usize) -> Ticks {
        self.flash_spi[n].clock(self.clocks.apb, self.clocks.source == crate::clock::Source::Pll)
    }

    pub(crate) fn flash_read(&mut self, n: usize, offset: u32) -> u32 {
        let (spi, offset) = (&self.flash_spi[n], offset as usize);
        match offset {
            CMD if self.now >= spi.done_at => 0,
            INT_ST => spi.reg(INT_RAW) & spi.reg(INT_ENA),
            _ => spi.regs.get(offset / 4).copied().unwrap_or(0),
        }
    }

    pub(crate) fn flash_write(&mut self, mem: &mut Memory, n: usize, offset: u32, value: u32) {
        let offset = offset as usize;
        match offset {
            CMD => {
                self.flash_spi[n].regs[0] = value;
                self.flash_command(mem, n, value);
            }
            INT_CLR => self.flash_spi[n].regs[INT_RAW / 4] &= !value,
            INT_RAW | INT_ST => {}
            SUS_CMD => {
                // PER in bit 0 resumes, PES in bit 1 suspends; both clear themselves
                let spi = &mut self.flash_spi[n];
                spi.regs[offset / 4] = value & !3;
                let codes = spi.reg(SUS_CTRL);
                if value & 2 != 0 {
                    spi.regs[SUS_STATUS / 4] |= 1;
                    spi.regs[INT_RAW / 4] |= 2;
                    self.flash_chip(mem, n, Command::plain((codes >> 9) as u8), &mut []);
                } else if value & 1 != 0 {
                    spi.regs[SUS_STATUS / 4] &= !1;
                    spi.regs[INT_RAW / 4] |= 1;
                    self.flash_chip(mem, n, Command::plain((codes >> 1) as u8), &mut []);
                }
            }
            _ => {
                if let Some(register) = self.flash_spi[n].regs.get_mut(offset / 4) {
                    *register = value;
                }
            }
        }
        let spi = &self.flash_spi[1];
        self.set_source(source::SPI1, spi.reg(INT_RAW) & spi.reg(INT_ENA) != 0);
    }

    fn flash_command(&mut self, mem: &mut Memory, n: usize, bits: u32) {
        if bits & !PE == 0 {
            return;
        }
        let clocks = if bits & USR != 0 { self.flash_user(mem, n) } else { self.flash_fixed(mem, n, bits) };
        let clock = self.flash_clock(n);
        let spi = &mut self.flash_spi[n];
        spi.done_at = self.now + clock * Ticks::from(clocks);
        self.rounds.over = self.rounds.over.max(spi.done_at);
        spi.regs[INT_RAW / 4] |= 1 << 2; // TOTAL_TRANS_END
    }

    /// Commands with a bit of their own. Returns the clocks they take.
    fn flash_fixed(&mut self, mem: &mut Memory, n: usize, bits: u32) -> u32 {
        let spi = &self.flash_spi[n];
        // for these the top byte of the address register is the length
        let (address, length) = (spi.reg(ADDR) & 0xFF_FFFF, (spi.reg(ADDR) >> 24) as usize);
        let at = |code: u8| Command { address, address_bytes: 3, ..Command::plain(code) };
        let simple = match bits.leading_zeros() {
            0 => {
                let count = if length == 0 { 64 } else { length.min(64) };
                let mut bytes = [0; 64];
                self.flash_chip(mem, n, at(0x03), &mut bytes[..count]);
                self.flash_spi[n].received(0, &bytes[..count]);
                return 32 + 8 * count as u32;
            }
            3 => {
                let mut id = [0; 3];
                self.flash_chip(mem, n, Command::plain(0x9F), &mut id);
                self.flash_spi[n].received(0, &id);
                return 32;
            }
            4 => {
                let mut status = [0];
                self.flash_chip(mem, n, Command::plain(0x05), &mut status);
                let register = &mut self.flash_spi[n].regs[RD_STATUS / 4];
                *register = *register & !0xFF | u32::from(status[0]);
                return 16;
            }
            5 => {
                let status = (spi.reg(RD_STATUS) as u16).to_le_bytes();
                let count = if spi.on(CTRL, 22) { 2 } else { 1 };
                self.flash_chip(mem, n, Command { sent: &status[..count], ..Command::plain(0x01) }, &mut []);
                return 24;
            }
            6 => {
                let length = length.min(64);
                let bytes = spi.sent(0, length);
                self.flash_chip(mem, n, Command { sent: &bytes[..length], ..at(0x02) }, &mut []);
                return 32 + 8 * length as u32;
            }
            11 => {
                let mut id = [0];
                self.flash_chip(mem, n, Command { dummy_bytes: 3, ..Command::plain(0xAB) }, &mut id);
                self.flash_spi[n].regs[RD_STATUS / 4] = u32::from(id[0]);
                return 40;
            }
            7 => at(0x20),
            8 => at(0xD8),
            1 => Command::plain(0x06),
            2 => Command::plain(0x04),
            9 => Command::plain(0x60),
            10 => Command::plain(0xB9),
            _ => return 8,
        };
        self.flash_chip(mem, n, simple, &mut []);
        8 + 8 * simple.address_bytes
    }

    /// A command the firmware put together itself. Returns the clocks it takes.
    fn flash_user(&mut self, mem: &mut Memory, n: usize) -> u32 {
        let spi = &self.flash_spi[n];
        let (user, ctrl) = (spi.reg(USER), spi.reg(CTRL));
        let bit = |register: u32, bit: u32| register >> bit & 1 != 0;
        let lanes = |register: u32, oct: u32, quad: u32, dual: u32| match register {
            r if bit(r, oct) => 8,
            r if bit(r, quad) => 4,
            r if bit(r, dual) => 2,
            _ => 1,
        };
        let command_lanes = lanes(ctrl, 9, 8, 7);
        let address_lanes = if bit(ctrl, 6) { 8 } else { command_lanes.max(lanes(ctrl, 31, 24, 23)) };
        let data_lanes = if bit(ctrl, 5) { 8 } else { address_lanes.max(lanes(ctrl, 31, 20, 14)) };
        let write_lanes = if bit(ctrl, 4) { 8 } else { command_lanes.max(lanes(user, 31, 15, 14)).max(lanes(user, 31, 13, 12)) };

        let mut clocks = 0;
        let (value, length) = (spi.reg(USER2) & 0xFFFF, (spi.reg(USER2) >> 28) + 1);
        let code = if bit(user, 31) {
            clocks += length / command_lanes;
            if length > 8 { value as u16 } else { value as u16 & 0xFF }
        } else {
            0
        };
        let (mut address, mut address_bytes, mut dummy_bytes) = (0, 0, 0);
        if bit(user, 30) {
            let length = (spi.reg(USER1) >> 26) + 1;
            clocks += length / address_lanes;
            address_bytes = length / 8;
            address = if length < 32 { spi.reg(ADDR) & ((1 << length) - 1) } else { spi.reg(ADDR) };
        }
        if bit(user, 29) {
            let pause = (spi.reg(USER1) & 0x3F) + 1;
            clocks += pause;
            dummy_bytes = pause * address_lanes / 8;
        }
        let sent_bits = if bit(user, 27) { (spi.reg(MOSI_DLEN) & 0x3FF) + 1 } else { 0 };
        let read_bits = if bit(user, 28) { (spi.reg(MISO_DLEN) & 0x3FF) + 1 } else { 0 };
        clocks += sent_bits / write_lanes + read_bits / data_lanes;
        let (count, wanted) = ((sent_bits.div_ceil(8) as usize).min(64), (read_bits.div_ceil(8) as usize).min(64));
        let sent = spi.sent(if bit(user, 25) { 32 } else { 0 }, count);
        let mut bytes = [0xFF; 64];
        // CS0 goes to the flash, CS1 to the PSRAM
        let misc = spi.reg(MISC);
        if misc & 1 == 0 {
            let quad = bit(user, 28) && data_lanes == 4 || bit(user, 27) && write_lanes == 4;
            let command = Command { code, address, sent: &sent[..count], lanes: command_lanes, quad, address_bytes, dummy_bytes };
            self.flash_chip(mem, n, command.with_whole_address(), &mut bytes[..wanted]);
        }
        if misc & 2 == 0
            && let Some(psram) = &mut self.memories.psram
        {
            let command = Command { code, address, sent: &sent[..count], lanes: command_lanes, ..Command::default() };
            psram.command(mem, command, &mut bytes[..wanted]);
        }
        if wanted > 0 {
            self.flash_spi[n].received(if bit(user, 24) { 32 } else { 0 }, &bytes[..wanted]);
        }
        clocks.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;
    use crate::clock::TICK_HZ;

    const SPI1: u32 = 0x6000_2000;

    /// The way `spi_flash_chip_generic` reads the identification.
    #[test]
    fn a_user_command_reads_the_identification() {
        let (mut soc, mut mem) = bench::bare();
        for (offset, value) in [
            (USER, 1 << 31 | 1 << 28),
            (USER2, 7 << 28 | 0x9F),
            (MISO_DLEN, 23),
            (CLOCK, 3 << 16 | 1 << 8 | 3), // 80 MHz / 4; on the crystal after reset: 20 MHz / 4
            (CMD, USR),
        ] {
            soc.write_word(&mut mem, SPI1 + offset as u32, value).unwrap();
        }
        assert_ne!(soc.read_word(&mut mem, SPI1), Ok(0));
        soc.run_events(&mut mem, TICK_HZ / 5_000_000 * 32);
        assert_eq!(soc.read_word(&mut mem, SPI1), Ok(0));
        assert_eq!(soc.read_word(&mut mem, SPI1 + BUFFER as u32).unwrap() & 0xFF_FFFF, 0x14_40EF);
    }

    /// The way the ROM writes a page (`esp_rom_spiflash_write`): enable, program, wait for the status.
    #[test]
    fn the_fixed_commands_program_and_erase() {
        let (mut soc, mut mem) = bench::bare();
        let command = |soc: &mut Soc, mem: &mut Memory, bit: u32| {
            soc.write_word(mem, SPI1, 1 << bit).unwrap();
            let later = soc.now + TICK_HZ / 1000;
            soc.run_events(mem, later);
        };
        soc.write_word(&mut mem, SPI1 + ADDR as u32, 0x3000 | 4 << 24).unwrap();
        soc.write_word(&mut mem, SPI1 + BUFFER as u32, 0x1234_5678).unwrap();
        command(&mut soc, &mut mem, 30);
        command(&mut soc, &mut mem, 25);
        assert_eq!(mem.block(soc.blocks.flash)[0x3000..0x3005], [0x78, 0x56, 0x34, 0x12, 0xFF]);
        command(&mut soc, &mut mem, 30);
        soc.write_word(&mut mem, SPI1 + ADDR as u32, 0x3000).unwrap();
        command(&mut soc, &mut mem, 24);
        command(&mut soc, &mut mem, 27);
        assert_eq!(soc.read_word(&mut mem, SPI1 + RD_STATUS as u32).unwrap() & 1, 1); // still erasing
        let later = soc.now + TICK_HZ / 20;
        soc.run_events(&mut mem, later);
        command(&mut soc, &mut mem, 27);
        assert_eq!(soc.read_word(&mut mem, SPI1 + RD_STATUS as u32).unwrap() & 1, 0);
        assert_eq!(mem.block(soc.blocks.flash)[0x3000], 0xFF);
    }

    /// What a loop does that waits for an erase, seen from the bus: the same question after the same time.
    #[test]
    fn questions_during_an_erase_are_the_same_until_it_ends_or_something_happens() {
        let (mut soc, mut mem) = bench::bare();
        let round = |soc: &mut Soc, mem: &mut Memory| {
            soc.write_word(mem, SPI1 + RD_STATUS as u32, 0).unwrap();
            soc.write_word(mem, SPI1, 1 << 27).unwrap();
            let again = soc.flash_again();
            let later = soc.now + 1000;
            soc.run_events(mem, later);
            again
        };
        assert_eq!([(); 3].map(|()| round(&mut soc, &mut mem)), [None; 3], "it is ready, there is nothing to wait for");
        soc.write_word(&mut mem, SPI1, 1 << 30).unwrap(); // write enable
        soc.write_word(&mut mem, SPI1, 1 << 24).unwrap(); // sector erase
        let end = soc.memories.flash.busy_until();
        assert_eq!(round(&mut soc, &mut mem), None, "the round before was another one");
        assert_eq!(round(&mut soc, &mut mem), Some(end));
        soc.write_word(&mut mem, 0x6000_0014, 100).unwrap(); // CLKDIV of UART0
        assert_eq!([round(&mut soc, &mut mem), round(&mut soc, &mut mem)], [None, Some(end)]);
        let later = soc.now + 1;
        soc.events.set(crate::events::slot::ADC, later);
        assert_eq!(round(&mut soc, &mut mem), Some(later), "an event ends it");
        assert_eq!([round(&mut soc, &mut mem), round(&mut soc, &mut mem)], [None, Some(end)]);

        // skipped rounds leave the time that the last command still needs
        soc.write_word(&mut mem, SPI1, 1 << 27).unwrap();
        let left = soc.flash_done() - soc.now;
        soc.flash_pass(5000);
        assert_eq!(soc.flash_done() - soc.now, left);
    }
}
