//! Independent watchdog (RM0090 chapter 21) and window watchdog (chapter 22).
//!
//! The CPU cannot be reset from inside a register access, so a watchdog only knows when it will bite;
//! `Machine` ends its run slices there.
use crate::chip::line;
use crate::events::{NEVER, slot};
use crate::soc::Soc;
use board::Ns;
use cortexm::Cycles;

#[derive(Debug)]
pub(crate) struct Iwdg {
    unlocked: bool,
    prescaler: u32,
    reload: u32,
    /// When it bites, `None` before the first start.
    bites_at: Option<Ns>,
    lsi_hz: u64,
}

impl Iwdg {
    pub fn new(lsi_hz: u64) -> Self {
        Self { unlocked: false, prescaler: 0, reload: 0xFFF, bites_at: None, lsi_hz }
    }

    pub fn bites_at(&self) -> Option<Ns> {
        self.bites_at
    }

    fn feed(&mut self, now: Ns) {
        let ticks = u64::from(self.reload + 1) * (4 << self.prescaler.min(6));
        self.bites_at = Some(now + ticks * 1_000_000_000 / self.lsi_hz);
    }

    pub fn read(&self, offset: u32, _now: Ns) -> u32 {
        match offset {
            0x04 => self.prescaler,
            0x08 => self.reload,
            _ => 0, // the update flags in SR are never up: new values apply at once
        }
    }

    pub fn write(&mut self, offset: u32, value: u32, now: Ns) {
        match offset {
            0x00 => {
                self.unlocked = value & 0xFFFF == 0x5555;
                match value & 0xFFFF {
                    0xCCCC => self.feed(now),
                    0xAAAA if self.bites_at.is_some() => self.feed(now),
                    _ => {}
                }
            }
            0x04 if self.unlocked => self.prescaler = value & 7,
            0x08 if self.unlocked => self.reload = value & 0xFFF,
            _ => {}
        }
    }
}

#[derive(Debug)]
pub(crate) struct Wwdg {
    cr: u32,
    cfr: u32,
    early: bool,
    /// Cycle at which the counter held the value in `cr`.
    since: Cycles,
    /// Refreshed outside the window: reset now.
    violated: bool,
}

impl Wwdg {
    pub fn new() -> Self {
        Self { cr: 0x7F, cfr: 0x7F, early: false, since: 0, violated: false }
    }
}

impl Soc {
    fn wwdg_tick(&self) -> Cycles {
        self.apb1() * 4096 * (1 << (self.wwdg.cfr >> 7 & 3))
    }
    fn wwdg_count(&self) -> u32 {
        if self.wwdg.cr & 0x80 == 0 {
            return self.wwdg.cr & 0x7F;
        }
        let ticks = (self.now.saturating_sub(self.wwdg.since)) / self.wwdg_tick();
        (self.wwdg.cr & 0x7F).saturating_sub(ticks as u32)
    }

    /// Cycle at which the window watchdog resets the chip.
    pub(crate) fn wwdg_bites_at(&self) -> Cycles {
        if self.wwdg.violated {
            return self.now;
        }
        if self.wwdg.cr & 0x80 == 0 {
            return NEVER;
        }
        self.wwdg.since + self.wwdg_tick() * u64::from((self.wwdg.cr & 0x7F).saturating_sub(0x3F))
    }

    fn wwdg_schedule(&mut self) {
        let running = self.wwdg.cr & 0x80 != 0 && !self.wwdg.early;
        let at = self.wwdg.since + self.wwdg_tick() * u64::from((self.wwdg.cr & 0x7F).saturating_sub(0x40));
        self.events.set(slot::WWDG, if running { at } else { NEVER });
        let on = self.wwdg.early && self.wwdg.cfr & 1 << 9 != 0;
        self.set_irq(line::WWDG, on);
    }

    pub(crate) fn wwdg_event(&mut self) {
        self.wwdg.early = true;
        self.wwdg_schedule();
    }

    pub(crate) fn wwdg_read(&self, offset: u32) -> u32 {
        match offset {
            0x00 => self.wwdg.cr & 0x80 | self.wwdg_count(),
            0x04 => self.wwdg.cfr,
            0x08 => u32::from(self.wwdg.early),
            _ => 0,
        }
    }

    pub(crate) fn wwdg_write(&mut self, offset: u32, value: u32) {
        match offset {
            0x00 => {
                let running = self.wwdg.cr & 0x80 != 0;
                // too early, or written with the reset bit T6 clear
                self.wwdg.violated |=
                    running && self.wwdg_count() > self.wwdg.cfr & 0x7F || (running || value & 0x80 != 0) && value & 0x40 == 0;
                self.wwdg.cr = value & 0x7F | self.wwdg.cr & 0x80 | value & 0x80;
                self.wwdg.since = self.now;
            }
            0x04 => self.wwdg.cfr = value & 0x3FF | self.wwdg.cfr & 1 << 9,
            0x08 => self.wwdg.early &= value & 1 != 0,
            _ => {}
        }
        self.wwdg_schedule();
    }
}
