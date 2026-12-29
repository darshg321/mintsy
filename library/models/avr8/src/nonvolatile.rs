//! EEPROM, writing the flash from the program, fuses and lock bits (chapters "AVR Memories", "Boot Loader Support" and "Memory
//! Programming").
use crate::chip::Chip;
use crate::events::{NEVER, slot};
use crate::soc::Soc;
use avr::{Cycles, Flash};
use board::Ns;

/// "Within four clock cycles".
const WINDOW: Cycles = 4;
/// Table "EEPROM Mode Bits": erase and write, erase, write.
const EEPROM_NS: [Ns; 4] = [3_400_000, 1_800_000, 1_800_000, 3_400_000];
/// Table "SPM Programming Time": 3.7 ms at least.
const PAGE_NS: Ns = 3_700_000;

const EEPE: u8 = 2;
const EEMPE: u8 = 4;
const EERE: u8 = 1;

const SPMEN: u8 = 1;
const PGERS: u8 = 2;
const PGWRT: u8 = 4;
const BLBSET: u8 = 8;
const RWWSRE: u8 = 0x10;
const SIGRD: u8 = 0x20;
const RWWSB: u8 = 0x40;

#[derive(Debug)]
pub(crate) struct Nonvolatile {
    pub eeprom: Vec<u8>,
    /// Low, high, extended.
    pub fuses: [u8; 3],
    pub lock: u8,
    control: u16,
    address: [u16; 2],
    data: u16,
    program: u16,
    eeprom_open: Cycles,
    eeprom_done: Option<Ns>,
    program_open: Cycles,
    program_done: Option<Ns>,
    /// The page buffer, with the words that were written.
    buffer: Vec<Option<u16>>,
    /// Pages written since the program started.
    pub pages: u32,
    /// The program has written something since `machine` last looked.
    pub changed: bool,
}

impl Nonvolatile {
    pub fn new(chip: &Chip) -> Self {
        let mut fuses = [0xFF; 3];
        for (_, fuse) in &chip.fuses {
            if let Some(byte) = fuses.get_mut(fuse.at) {
                *byte = fuse.init;
            }
        }
        Self {
            eeprom: vec![0xFF; chip.eeprom],
            fuses,
            lock: 0xFF,
            control: chip.address("EECR"),
            address: [chip.address("EEARL").max(chip.address("EEAR")), chip.address("EEARH")],
            data: chip.address("EEDR"),
            program: chip.address("SPMCSR"),
            eeprom_open: 0,
            eeprom_done: None,
            program_open: 0,
            program_done: None,
            buffer: vec![None; chip.page as usize / 2],
            pages: 0,
            changed: true,
        }
    }
    /// A fuse is programmed when its bit is 0.
    pub fn is_programmed(&self, chip: &Chip, name: &str) -> bool {
        chip.fuses
            .iter()
            .any(|(_, fuse)| fuse.field(name) != 0 && self.fuses.get(fuse.at).is_some_and(|byte| byte & fuse.field(name) == 0))
    }
    /// Value of a fuse with several bits, 0xFF if there is none.
    pub fn fuse(&self, chip: &Chip, name: &str) -> u8 {
        let found = chip.fuses.iter().find(|(_, fuse)| fuse.field(name) != 0);
        found.map_or(0xFF, |(_, fuse)| {
            let mask = fuse.field(name);
            (self.fuses.get(fuse.at).copied().unwrap_or(0xFF) & mask) >> mask.trailing_zeros()
        })
    }
}

impl Soc {
    // ---- EEPROM ------------------------------------------------------------------------------------------
    fn eeprom_at(&self) -> usize {
        let [low, high] = self.nonvolatile.address.map(|address| if address == 0 { 0 } else { self.reg(address) });
        usize::from(u16::from_le_bytes([low, high])) % self.nonvolatile.eeprom.len().max(1)
    }
    pub fn eeprom_control(&mut self, address: u16, value: u8) {
        let busy = self.nonvolatile.eeprom_done.is_some();
        // EEPE only counts within four cycles after EEMPE
        let starts = !busy && value & EEPE != 0 && self.now <= self.nonvolatile.eeprom_open;
        if value & EEMPE != 0 && value & EEPE == 0 {
            self.nonvolatile.eeprom_open = self.now + WINDOW;
        }
        let kept = value & !(EEPE | EERE | EEMPE) | if value & EEPE == 0 { value & EEMPE } else { 0 };
        self.set_reg(address, kept | if busy || starts { EEPE } else { 0 });
        let at = self.eeprom_at();
        if starts {
            let mode = usize::from(value >> 4 & 3);
            let (old, new) = (self.nonvolatile.eeprom[at], self.reg(self.nonvolatile.data));
            self.nonvolatile.eeprom[at] = [new, 0xFF, old & new, new][mode];
            self.nonvolatile.eeprom_done = Some(self.ns() + EEPROM_NS[mode]);
            (self.nonvolatile.eeprom_open, self.nonvolatile.changed) = (0, true);
            self.stalled += 2;
            self.nonvolatile_schedule();
        } else if value & EERE != 0 && !busy {
            self.set_reg(self.nonvolatile.data, self.nonvolatile.eeprom[at]);
            self.stalled += 4;
        }
        self.relist(address);
    }
    pub fn eeprom_event(&mut self) {
        self.nonvolatile.eeprom_done = None;
        self.set_reg(self.nonvolatile.control, self.reg(self.nonvolatile.control) & !EEPE);
        self.relist(self.nonvolatile.control);
    }
    pub fn nonvolatile_schedule(&mut self) {
        let at = |soc: &Self, done: Option<Ns>| done.map_or(NEVER, |ns| soc.clock.cycles_at(ns));
        self.events.set(slot::EEPROM, at(self, self.nonvolatile.eeprom_done));
        // an open window ends as well, see `is_guarded`
        let window = if self.now <= self.nonvolatile.program_open { self.nonvolatile.program_open + 1 } else { NEVER };
        self.events.set(slot::PROGRAM, at(self, self.nonvolatile.program_done).min(window));
    }

    // ---- flash -------------------------------------------------------------------------------------------
    /// Start of the part that keeps the CPU waiting while it is written (NRWW), in bytes. It is as long as the longest boot section.
    fn waiting_part(&self) -> u32 {
        self.chip.shape.flash_words * 2 - self.chip.boot.last().copied().unwrap_or(self.chip.shape.flash_words * 2)
    }
    /// LPM does something else than reading the flash right now.
    pub fn is_guarded(&self) -> bool {
        self.nonvolatile.program != 0
            && (self.reg(self.nonvolatile.program) & RWWSB != 0
                || self.now <= self.nonvolatile.program_open && self.reg(self.nonvolatile.program) & (BLBSET | SIGRD) != 0)
    }
    pub fn program_control(&mut self, address: u16, value: u8) {
        if self.nonvolatile.program_done.is_some() {
            return; // locked while the flash is busy
        }
        self.set_reg(address, value & !RWWSB | self.reg(address) & RWWSB);
        self.relist(address);
        if value & SPMEN != 0 {
            self.nonvolatile.program_open = self.now + WINDOW;
        }
        self.nonvolatile_schedule();
        self.events.set(slot::PROGRAM, self.now); // so that the core looks at `Flash::guarded`
    }
    pub fn program_event(&mut self) {
        let address = self.nonvolatile.program;
        if self.nonvolatile.program_done.is_some_and(|done| done <= self.ns()) {
            self.nonvolatile.program_done = None;
            self.program_finished();
        } else if self.now > self.nonvolatile.program_open && self.nonvolatile.program_done.is_none() {
            // "SPMEN will auto-clear upon completion of an SPM instruction, or if no SPM instruction is executed within four cycles"
            self.set_reg(address, self.reg(address) & (RWWSB | 0x80));
            self.relist(address);
        }
        self.nonvolatile_schedule();
    }
    fn program_finished(&mut self) {
        let address = self.nonvolatile.program;
        self.set_reg(address, self.reg(address) & (RWWSB | 0x80));
        self.relist(address);
    }

    pub fn program_load(&mut self, flash: &Flash, address: u32) -> u8 {
        let control = self.reg(self.nonvolatile.program);
        if self.now <= self.nonvolatile.program_open && control & SPMEN != 0 {
            let [low, high, extended] = self.nonvolatile.fuses;
            if control & BLBSET != 0 {
                return [low, self.nonvolatile.lock, extended, high][(address & 3) as usize];
            }
            if control & SIGRD != 0 {
                return match address {
                    0 | 2 | 4 => self.chip.signature[(address / 2) as usize],
                    1 => self.chip.register("OSCCAL").map_or(0xFF, |register| self.reg(register.address)),
                    _ => 0xFF,
                };
            }
        }
        // the part that is being written cannot be read
        if control & RWWSB != 0 && address < self.waiting_part() { 0xFF } else { flash.byte(address) }
    }

    /// SPM at `pc`.
    pub fn program_store(&mut self, flash: &mut Flash, address: u32, data: u16, pc: u32) {
        let control = self.reg(self.nonvolatile.program);
        let has_boot = !self.chip.boot.is_empty();
        let allowed =
            if has_boot { pc >= self.power.boot_start } else { self.nonvolatile.is_programmed(&self.chip, "SELFPRGEN") };
        if self.now > self.nonvolatile.program_open + 1
            || control & SPMEN == 0
            || !allowed
            || self.nonvolatile.program_done.is_some()
        {
            return;
        }
        self.nonvolatile.program_open = 0;
        let page = self.chip.page;
        let (start, word) = (address / page * page, (address % page / 2) as usize);
        match control & (RWWSRE | BLBSET | PGWRT | PGERS) {
            0 => {
                // "it is not possible to write more than one time to each address without erasing the buffer"
                self.nonvolatile.buffer[word].get_or_insert(data);
                self.program_finished();
            }
            PGERS | PGWRT => {
                if self.may_program(start) {
                    let old: Vec<u16> = (0..page / 2).map(|n| flash.word(start / 2 + n)).collect();
                    // programming can only turn ones into zeros
                    let new: Vec<u16> = if control & PGERS != 0 {
                        vec![0xFFFF; old.len()]
                    } else {
                        old.iter().zip(&self.nonvolatile.buffer).map(|(old, new)| old & new.unwrap_or(0xFFFF)).collect()
                    };
                    if has_boot && new != old {
                        // the boot loader does this for a computer; the next start is that of another program
                        self.fabric.loads(self.part, true);
                    }
                    flash.set(start / 2, &new);
                    self.nonvolatile.changed = true;
                    self.nonvolatile.pages += u32::from(control & PGWRT != 0);
                }
                if control & PGWRT != 0 {
                    self.nonvolatile.buffer.fill(None);
                }
                self.program_busy(start);
            }
            BLBSET => {
                self.nonvolatile.lock &= data as u8 | 0xC0;
                self.nonvolatile.changed = true;
                self.program_busy(self.waiting_part());
            }
            RWWSRE => {
                self.set_reg(self.nonvolatile.program, control & !RWWSB);
                self.nonvolatile.buffer.fill(None);
                self.program_finished();
            }
            _ => self.program_finished(),
        }
        self.nonvolatile_schedule();
        flash.guarded = self.is_guarded();
    }
    /// Lock bits BLB01 and BLB11: SPM must not write to the application, or to the boot section.
    fn may_program(&self, address: u32) -> bool {
        let bit = if address / 2 >= self.power.boot_start && !self.chip.boot.is_empty() { 0x10 } else { 0x04 };
        self.nonvolatile.lock & bit != 0
    }
    fn program_busy(&mut self, address: u32) {
        let end = self.ns() + PAGE_NS;
        if !self.chip.boot.is_empty() && address < self.waiting_part() {
            self.set_reg(self.nonvolatile.program, self.reg(self.nonvolatile.program) | RWWSB);
            self.nonvolatile.program_done = Some(end);
        } else {
            // the CPU stands still
            self.stalled += self.clock.cycles_at(end) - self.now;
            self.program_finished();
        }
    }
    /// A reset ends what was going on. A page that was being written is finished here all the same.
    pub fn nonvolatile_reset(&mut self) {
        let n = &mut self.nonvolatile;
        (n.eeprom_open, n.program_open, n.eeprom_done, n.program_done) = (0, 0, None, None);
        n.buffer.fill(None);
        self.nonvolatile_schedule();
    }
}
