//! The flash controller of the F1 (PM0075): pages of 1 or 2 KiB, programmed by halfwords.
use crate::chip::line;
use crate::soc::Soc;
use board::Ns;
use cortexm::{Memory, Width};

const KEYS: [u32; 2] = [0x4567_0123, 0xCDEF_89AB];

const PGERR: u32 = 1 << 2;
const WRPRTERR: u32 = 1 << 4;
const EOP: u32 = 1 << 5;

const PG: u32 = 1;
const PER: u32 = 1 << 1;
const MER: u32 = 1 << 2;
const OPTPG: u32 = 1 << 4;
const OPTER: u32 = 1 << 5;
const STRT: u32 = 1 << 6;
const LOCK: u32 = 1 << 7;
const OPTWRE: u32 = 1 << 9;
const ERRIE: u32 = 1 << 10;
const EOPIE: u32 = 1 << 12;

/// DS5319 table 28, typical.
const PROGRAM_TIME: Ns = 52_500;
/// The same table gives 20 to 40 ms.
const ERASE_TIME: Ns = 20_000_000;

#[derive(Debug)]
pub(crate) struct Pages {
    acr: u32,
    sr: u32,
    cr: u32,
    ar: u32,
    /// Right keys so far; 3 = a wrong one, locked until reset.
    key_step: usize,
    option_step: usize,
}

impl Pages {
    pub fn new() -> Self {
        Self { acr: 0x30, sr: 0, cr: LOCK, ar: 0, key_step: 0, option_step: 0 }
    }
    pub fn wait_states(&self) -> u32 {
        self.acr & 7
    }
}

fn next_step(step: usize, value: u32) -> usize {
    if step < 2 && value == KEYS[step] { step + 1 } else { 3 }
}

impl Soc {
    pub(crate) fn pages_read(&self, offset: u32) -> u32 {
        let p = &self.pages;
        match offset {
            0x00 => p.acr,
            0x0C => p.sr,
            0x10 => p.cr,
            0x1C => 0x03FF_FFFC, // OBR: no protection, all option bits at one
            0x20 => u32::MAX,    // WRPR: nothing is protected
            _ => 0,
        }
    }

    pub(crate) fn pages_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let p = &mut self.pages;
        match offset {
            0x00 => {
                p.acr = value & 0x1F | (value & 0x10) << 1; // PRFTBS follows PRFTBE
                self.check_clocks();
            }
            0x04 => {
                p.key_step = next_step(p.key_step, value);
                if p.key_step == 2 {
                    p.cr &= !LOCK;
                }
            }
            0x08 => {
                p.option_step = next_step(p.option_step, value);
                if p.option_step == 2 {
                    p.cr |= OPTWRE;
                    p.option_step = 0;
                }
            }
            0x0C => p.sr &= !(value & (PGERR | WRPRTERR | EOP)),
            0x10 if p.cr & LOCK == 0 => {
                p.cr = value & 0x16B7 & !STRT | p.cr & value & OPTWRE;
                if value & LOCK != 0 {
                    (p.cr, p.key_step) = (LOCK, 0);
                }
                if value & STRT != 0 {
                    self.pages_erase(mem);
                }
            }
            0x14 => p.ar = value,
            _ => {}
        }
        self.pages_irq();
    }

    fn pages_erase(&mut self, mem: &mut Memory) {
        let page = self.pages.ar.wrapping_sub(self.chip.flash_at);
        let range = match self.pages.cr & (PER | MER | OPTER) {
            MER => Some((0, self.chip.flash_bytes)),
            PER if page < self.chip.flash_bytes => Some(self.chip.sectors[self.chip.sector_of(page)]),
            OPTER => {
                let _ = mem.write(self.chip.system.option, &[0xFF; 16]);
                Some((0, 0))
            }
            _ => None,
        };
        let Some((start, bytes)) = range else { return };
        for offset in (start..start + bytes).step_by(1024) {
            let _ = mem.write(self.chip.flash_at + offset, &[0xFF; 1024]);
        }
        self.flash.erased_sectors += u32::from(bytes > 0);
        self.pages.sr |= EOP;
        self.flash_busy(mem, ERASE_TIME);
    }

    /// A CPU write into the flash or the option bytes.
    pub(crate) fn pages_program(&mut self, mem: &mut Memory, address: u32, width: Width, value: u32) {
        let old = mem.read_u16(address).unwrap_or(0);
        if self.pages.cr & (PG | OPTPG) == 0 || self.pages.cr & LOCK != 0 || width != Width::Half {
            self.pages.sr |= PGERR;
        } else if old != 0xFFFF && value & 0xFFFF != 0 {
            self.pages.sr |= PGERR; // only an erased halfword takes a new value (PM0075 2.3.3)
        } else {
            let _ = mem.write_u16(address, value as u16);
            self.pages.sr |= EOP;
            self.flash_busy(mem, PROGRAM_TIME);
        }
        self.pages_irq();
    }

    fn pages_irq(&mut self) {
        let p = &self.pages;
        let on = p.cr & EOPIE != 0 && p.sr & EOP != 0 || p.cr & ERRIE != 0 && p.sr & (PGERR | WRPRTERR) != 0;
        self.set_irq(line::FLASH, on);
    }
}
