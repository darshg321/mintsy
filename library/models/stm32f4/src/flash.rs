//! Flash controller (RM0090 chapter 3): keys, sector erase, programming and option bytes.
use crate::events::slot;
use crate::machine::{FLASH_BASE, FLASH_SIZE, OPTION_BASE};
use crate::soc::Soc;
use board::Ns;
use cortexm::{Memory, Width};

const KEYS: [u32; 2] = [0x4567_0123, 0xCDEF_89AB];
const OPTION_KEYS: [u32; 2] = [0x0819_2A3B, 0x4C5D_6E7F];

const EOP: u32 = 1;
const OPERR: u32 = 1 << 1;
const WRPERR: u32 = 1 << 4;
const PGAERR: u32 = 1 << 5;
const PGPERR: u32 = 1 << 6;
const PGSERR: u32 = 1 << 7;
const ERRORS: u32 = OPERR | WRPERR | PGAERR | PGPERR | PGSERR;
const BSY: u32 = 1 << 16;

const PG: u32 = 1;
const SER: u32 = 1 << 1;
const MER: u32 = 1 << 2;
const STRT: u32 = 1 << 16;
const EOPIE: u32 = 1 << 24;
const ERRIE: u32 = 1 << 25;
const LOCK: u32 = 1 << 31;

/// DS8626 table 45, typical at 32-bit parallelism.
const PROGRAM_TIME: Ns = 16_000;
fn erase_time(bytes: u32) -> Ns {
    match bytes {
        0..=0x4000 => 250_000_000,
        0x4001..=0x1_0000 => 550_000_000,
        _ => 1_000_000_000,
    }
}

/// Start and size of each of the twelve sectors, as offsets into the flash.
fn sector(number: u32) -> Option<(u32, u32)> {
    match number {
        0..=3 => Some((number * 0x4000, 0x4000)),
        4 => Some((0x1_0000, 0x1_0000)),
        5..=11 => Some(((number - 4) * 0x2_0000, 0x2_0000)),
        _ => None,
    }
}
fn sector_of(offset: u32) -> u32 {
    match offset {
        0..=0xFFFF => offset / 0x4000,
        0x1_0000..=0x1_FFFF => 4,
        _ => 4 + offset / 0x2_0000,
    }
}

#[derive(Debug)]
pub(crate) struct Flash {
    acr: u32,
    sr: u32,
    cr: u32,
    optcr: u32,
    /// How far each key sequence got; 3 = wrong key, locked until reset.
    key_step: usize,
    option_step: usize,
    pub erased_sectors: u32,
}

impl Flash {
    pub fn new() -> Self {
        Self { acr: 0, sr: 0, cr: LOCK, optcr: 0x0FFF_AAED, key_step: 0, option_step: 0, erased_sectors: 0 }
    }

    pub fn wait_states(&self) -> u32 {
        self.acr & 7
    }

    pub fn describe(&self) -> serde_json::Value {
        serde_json::json!({ "sr": self.sr, "cr": self.cr, "erased_sectors": self.erased_sectors })
    }
}

fn next_step(step: usize, keys: [u32; 2], value: u32) -> usize {
    if keys.get(step) == Some(&value) { step + 1 } else { 3 }
}

impl Soc {
    pub(crate) fn flash_reset(&mut self) {
        self.flash = Flash { optcr: self.flash.optcr | 1, erased_sectors: self.flash.erased_sectors, ..Flash::new() };
        self.set_irq(4, false);
    }

    pub(crate) fn flash_read(&self, offset: u32) -> u32 {
        match offset {
            0x00 => self.flash.acr,
            0x0C => self.flash.sr,
            0x10 => self.flash.cr,
            0x14 => self.flash.optcr,
            _ => 0,
        }
    }

    pub(crate) fn flash_write_register(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let f = &mut self.flash;
        match offset {
            0x00 => {
                f.acr = value & 0x1F07;
                self.check_clocks();
            }
            0x04 => {
                f.key_step = if f.cr & LOCK == 0 { 0 } else { next_step(f.key_step, KEYS, value) };
                if f.key_step == 2 {
                    f.cr &= !LOCK;
                    f.key_step = 0;
                }
            }
            0x08 => {
                f.option_step = next_step(f.option_step, OPTION_KEYS, value);
                if f.option_step == 2 {
                    f.optcr &= !1;
                    f.option_step = 0;
                }
            }
            0x0C => f.sr &= !(value & (ERRORS | EOP)),
            0x10 if f.cr & LOCK == 0 => {
                if value & LOCK != 0 {
                    f.cr |= LOCK;
                } else if f.sr & BSY == 0 {
                    f.cr = value & !STRT & 0x0301_037F;
                    if value & STRT != 0 && value & (SER | MER) != 0 {
                        self.flash_erase(mem, value);
                    }
                }
            }
            0x14 if f.optcr & 1 == 0 && f.sr & BSY == 0 => {
                f.optcr = value & 0x0FFF_FFEC | value & 1;
                if value & 2 != 0 {
                    // OPTSTRT: the option bytes become the register's value
                    let option = f.optcr;
                    let user = option & 0xFFFF;
                    let protect = option >> 16 & 0xFFF | 0xF000;
                    let _ = mem.write(OPTION_BASE, &user.to_le_bytes());
                    let _ = mem.write(OPTION_BASE + 8, &protect.to_le_bytes());
                    self.flash_busy(mem, erase_time(0x4000));
                }
            }
            _ => {}
        }
        self.flash_irq();
    }

    fn flash_irq(&mut self) {
        let f = &self.flash;
        let on = f.sr & EOP != 0 && f.cr & EOPIE != 0 || f.sr & ERRORS != 0 && f.cr & ERRIE != 0;
        self.set_irq(4, on);
    }

    /// The flash works for this long. The core runs from flash, so its next fetch waits until then while the rest of
    /// the chip goes on (RM0090 3.6): no interrupt is served and no watchdog fed. Code that waits in RAM would run on
    /// in reality; here it only finds the work already done.
    fn flash_busy(&mut self, mem: &mut Memory, time: Ns) {
        self.flash.sr |= BSY;
        let at = self.clock.cycles_at(self.ns() + time);
        self.events.set(slot::FLASH, at);
        self.skew += at - self.now;
        self.is_stalled = true;
        self.run_events(mem, at);
    }

    pub(crate) fn flash_event(&mut self) {
        self.flash.sr &= !BSY;
        if self.flash.cr & EOPIE != 0 {
            self.flash.sr |= EOP; // only set when the interrupt is enabled (RM0090 3.9.5)
        }
        self.flash_irq();
    }

    fn write_protected(&self, sector: u32) -> bool {
        self.flash.optcr >> (16 + sector) & 1 == 0
    }

    fn flash_erase(&mut self, mem: &mut Memory, control: u32) {
        let number = control >> 3 & 15;
        let sectors = if control & MER != 0 { 0..12 } else { number..number + 1 };
        let mut time = 0;
        for number in sectors {
            let Some((start, bytes)) = sector(number) else {
                self.flash.sr |= OPERR;
                continue;
            };
            if self.write_protected(number) {
                self.flash.sr |= WRPERR;
                continue;
            }
            let blank = [0xFF; 1024];
            for offset in (start..start + bytes).step_by(blank.len()) {
                let _ = mem.write(FLASH_BASE + offset, &blank);
            }
            self.flash.erased_sectors += 1;
            time += erase_time(bytes);
        }
        if time > 0 {
            self.flash_busy(mem, time);
        }
    }

    /// A CPU write into the flash address range: programming, if the controller allows it.
    pub(crate) fn flash_program(&mut self, mem: &mut Memory, address: u32, width: Width, value: u32) {
        let f = &mut self.flash;
        let size = match width {
            Width::Byte => 0,
            Width::Half => 1,
            Width::Word => 2,
        };
        let offset = address.wrapping_sub(FLASH_BASE);
        if offset >= FLASH_SIZE {
            return;
        }
        let error = if f.cr & (PG | LOCK) != PG || f.sr & BSY != 0 {
            PGSERR
        } else if f.cr >> 8 & 3 != size {
            PGPERR
        } else if self.write_protected(sector_of(offset)) {
            WRPERR
        } else {
            0
        };
        self.flash.sr |= error;
        if error == 0 {
            // programming only clears bits; setting them takes an erase
            let _ = match width {
                Width::Byte => mem.read_u8(address).and_then(|old| mem.write_u8(address, old & value as u8)),
                Width::Half => mem.read_u16(address).and_then(|old| mem.write_u16(address, old & value as u16)),
                Width::Word => mem.read_u32(address).and_then(|old| mem.write_u32(address, old & value)),
            };
            self.flash_busy(mem, PROGRAM_TIME);
        }
        self.flash_irq();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Rig;

    const FLASH: u32 = 0x4002_3C00;
    const SECTOR_1: u32 = 0x0800_4000;

    #[test]
    fn sectors_cover_the_flash_without_gaps() {
        let mut next = 0;
        for number in 0..12 {
            let (start, bytes) = sector(number).expect("exists");
            assert_eq!(start, next);
            assert_eq!((sector_of(start), sector_of(start + bytes - 1)), (number, number));
            next = start + bytes;
        }
        assert_eq!(next, FLASH_SIZE);
    }

    #[test]
    fn unlock_erase_program() {
        let mut rig = Rig::bare();
        rig.write(FLASH + 0x10, PG | 2 << 8);
        assert_eq!(rig.read(FLASH + 0x10), LOCK, "writes are ignored while locked");
        rig.write(FLASH + 0x04, KEYS[0]);
        rig.write(FLASH + 0x04, KEYS[1]);
        assert_eq!(rig.read(FLASH + 0x10) & LOCK, 0);

        let before = rig.soc.ns();
        rig.write(FLASH + 0x10, SER | 1 << 3 | 2 << 8 | STRT);
        assert_eq!(rig.read(FLASH + 0x0C) & BSY, 0, "the core only goes on when the sector is erased");
        assert!(rig.soc.ns() - before >= 250_000_000);
        rig.write(FLASH + 0x10, PG | 2 << 8);
        rig.write(SECTOR_1, 0x1234_5678);
        assert_eq!(rig.mem.read_u32(SECTOR_1), Ok(0x1234_5678));
        // a second write can only clear bits
        rig.write(SECTOR_1, 0xFFFF_0000);
        assert_eq!(rig.mem.read_u32(SECTOR_1), Ok(0x1234_0000));
        // wrong width for PSIZE
        rig.write16(SECTOR_1 + 4, 0);
        assert_ne!(rig.read(FLASH + 0x0C) & PGPERR, 0);
        assert_eq!(rig.mem.read_u32(SECTOR_1 + 4), Ok(0xFFFF_FFFF));
        rig.write(FLASH + 0x0C, PGPERR);
        assert_eq!(rig.read(FLASH + 0x0C) & ERRORS, 0);
    }

    #[test]
    fn a_wrong_key_locks_until_reset() {
        let mut rig = Rig::bare();
        rig.write(FLASH + 0x04, 0xDEAD_BEEF);
        rig.write(FLASH + 0x04, KEYS[0]);
        rig.write(FLASH + 0x04, KEYS[1]);
        assert_eq!(rig.read(FLASH + 0x10) & LOCK, LOCK);
    }
}
