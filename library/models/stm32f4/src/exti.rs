//! EXTI (RM0090 chapter 12) and SYSCFG (chapter 9), which picks the port behind each EXTI line.
use crate::soc::Soc;
use cortexm::Memory;

/// Lines 0 to 22 exist: 16 pads, PVD, RTC alarm, USB wake-ups, Ethernet, tamper, RTC wake-up.
const LINES: u32 = 0x007F_FFFF;
pub(crate) const LINE_RTC_WAKEUP: u32 = 22;

#[derive(Debug, Default)]
pub(crate) struct Exti {
    imr: u32,
    emr: u32,
    rtsr: u32,
    ftsr: u32,
    swier: u32,
    pr: u32,
    /// SYSCFG: port number for each pad line.
    sources: [u8; 16],
    memory_mode: u32,
    pmc: u32,
    compensation: u32,
}

/// Interrupt number of a line.
const fn irq_of(line: u32) -> usize {
    match line {
        0..=4 => 6 + line as usize,
        5..=9 => 23,
        10..=15 => 40,
        16 => 1,
        17 => 41,
        18 => 42,
        19 => 62,
        20 => 76,
        21 => 2,
        _ => 3,
    }
}

impl Soc {
    pub(crate) fn exti_edge(&mut self, port: usize, line: usize, rising: bool) {
        if usize::from(self.exti.sources[line]) == port {
            self.exti_line(line as u32, rising);
        }
    }

    pub(crate) fn exti_line(&mut self, line: u32, rising: bool) {
        let watched = if rising { self.exti.rtsr } else { self.exti.ftsr };
        if watched >> line & 1 != 0 {
            self.exti.pr |= 1 << line;
            self.exti_update();
            if (self.exti.imr | self.exti.emr) >> line & 1 != 0 {
                match line {
                    11 => self.adc_trigger(15, false),
                    15 => self.adc_trigger(15, true),
                    _ => {}
                }
            }
        }
    }

    fn exti_update(&mut self) {
        let active = self.exti.pr & self.exti.imr;
        for (irq, lines) in [
            (6, 1),
            (7, 1 << 1),
            (8, 1 << 2),
            (9, 1 << 3),
            (10, 1 << 4),
            (23, 0x03E0),
            (40, 0xFC00),
            (irq_of(16), 1 << 16),
            (irq_of(17), 1 << 17),
            (irq_of(18), 1 << 18),
            (irq_of(19), 1 << 19),
            (irq_of(20), 1 << 20),
            (irq_of(21), 1 << 21),
            (irq_of(22), 1 << 22),
        ] {
            self.set_irq(irq, active & lines != 0);
        }
    }

    pub(crate) fn exti_reset(&mut self) {
        let (sources, memory_mode) = (self.exti.sources, self.exti.memory_mode); // those belong to SYSCFG
        self.exti = Exti { sources, memory_mode, ..Exti::default() };
        self.exti_update();
    }

    pub(crate) fn exti_read(&self, offset: u32) -> u32 {
        match offset {
            0x00 => self.exti.imr,
            0x04 => self.exti.emr,
            0x08 => self.exti.rtsr,
            0x0C => self.exti.ftsr,
            0x10 => self.exti.swier,
            0x14 => self.exti.pr,
            _ => 0,
        }
    }

    pub(crate) fn exti_write(&mut self, offset: u32, value: u32) {
        let value = value & LINES;
        let e = &mut self.exti;
        match offset {
            0x00 => e.imr = value,
            0x04 => e.emr = value,
            0x08 => e.rtsr = value,
            0x0C => e.ftsr = value,
            0x10 => {
                e.pr |= value & !e.swier;
                e.swier |= value;
            }
            0x14 => {
                e.pr &= !value;
                e.swier &= !value;
            }
            _ => {}
        }
        self.exti_update();
    }

    pub(crate) fn syscfg_reset(&mut self, mem: &mut Memory) {
        self.exti.sources = [0; 16];
        self.syscfg_write(mem, 0x00, 0);
    }

    pub(crate) fn syscfg_read(&self, offset: u32) -> u32 {
        match offset {
            0x00 => self.exti.memory_mode,
            0x04 => self.exti.pmc,
            0x08 | 0x0C | 0x10 | 0x14 => {
                let first = (offset - 8) as usize;
                (0..4).fold(0, |value, n| value | u32::from(self.exti.sources[first + n]) << (n * 4))
            }
            0x20 => self.exti.compensation | (self.exti.compensation & 1) << 8,
            _ => 0,
        }
    }

    pub(crate) fn syscfg_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        match offset {
            0x00 => {
                self.exti.memory_mode = value & 3;
                mem.set_alias(match value & 3 {
                    0 => crate::machine::FLASH_BASE,
                    1 => crate::machine::SYSTEM_BASE,
                    2 => 0x6000_0000,
                    _ => crate::machine::SRAM_BASE,
                });
            }
            0x04 => self.exti.pmc = value & 0x0080_0000,
            0x08 | 0x0C | 0x10 | 0x14 => {
                for n in 0..4 {
                    self.exti.sources[offset as usize - 8 + n] = (value >> (n * 4) & 15) as u8;
                }
            }
            0x20 => self.exti.compensation = value & 1,
            _ => {}
        }
    }
}
