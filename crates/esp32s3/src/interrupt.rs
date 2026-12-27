//! Interrupt matrix (TRM chapter 9): 99 sources, each routed to one of 32 inputs of each core. Owner: espsoc.
//!
//! A peripheral sets the level of its source with `Soc::set_source`; it stays until the peripheral takes it back.
use crate::memory::Memory;
use crate::soc::Soc;

/// Interrupt sources (TRM table 9-1, `soc/interrupts.h`). Channels count on: `DMA_IN + n`.
pub(crate) mod source {
    pub const GPIO: usize = 16;
    pub const GPIO_NMI: usize = 17;
    pub const SPI1: usize = 20;
    /// SPI2, SPI3.
    pub const SPI: usize = 21;
    pub const LCD_CAM: usize = 24;
    pub const I2S: usize = 25;
    pub const UART: usize = 27;
    pub const SDIO_HOST: usize = 30;
    pub const MCPWM: usize = 31;
    pub const LEDC: usize = 35;
    pub const EFUSE: usize = 36;
    pub const TWAI: usize = 37;
    pub const USB_OTG: usize = 38;
    pub const RTC_CORE: usize = 39;
    pub const RMT: usize = 40;
    pub const PCNT: usize = 41;
    pub const I2C: usize = 42;
    /// Timer 0, timer 1, watchdog of group 0, then the same of group 1.
    pub const TIMER_GROUP: usize = 50;
    pub const CACHE_ILLEGAL: usize = 56;
    pub const SYSTIMER: usize = 57;
    pub const SPI_MEM_REJECT: usize = 60;
    pub const APB_ADC: usize = 65;
    pub const DMA_IN: usize = 66;
    pub const DMA_OUT: usize = 71;
    pub const RSA: usize = 76;
    pub const AES: usize = 77;
    pub const SHA: usize = 78;
    pub const FROM_CPU: usize = 79;
    pub const ASSIST_DEBUG: usize = 83;
    pub const CACHE_CORE: usize = 94;
    pub const USB_SERIAL_JTAG: usize = 96;
    pub const COUNT: usize = 99;
}

/// CPU interrupts that come from inside the core (timers, software, profiling: 6, 7, 11, 15, 16, 29; TRM table 9-2).
/// Sources routed to them go nowhere; 16 is where the reset value parks all of them.
const INTERNAL: u32 = 1 << 6 | 1 << 7 | 1 << 11 | 1 << 15 | 1 << 16 | 1 << 29;

#[derive(Debug)]
pub(crate) struct Matrix {
    /// CPU interrupt of each source, per core.
    map: [[u8; source::COUNT]; 2],
    /// Levels of the sources.
    raw: [u32; 4],
    /// Levels of the 32 inputs of each core.
    pub lines: [u32; 2],
    /// An input has risen since the run loop last cleared this.
    pub rose: [bool; 2],
}

impl Matrix {
    pub fn new() -> Self {
        Self { map: [[16; source::COUNT]; 2], raw: [0; 4], lines: [0; 2], rose: [false; 2] }
    }

    fn route(&mut self) {
        let mut lines = [0; 2];
        for (word, bits) in self.raw.iter().enumerate() {
            let mut bits = *bits;
            while bits != 0 {
                let source = word * 32 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                lines[0] |= 1 << self.map[0][source];
                lines[1] |= 1 << self.map[1][source];
            }
        }
        for (core, line) in lines.iter().enumerate() {
            let line = line & !INTERNAL;
            self.rose[core] |= line & !self.lines[core] != 0;
            self.lines[core] = line;
        }
    }

    pub fn level(&self, source: usize) -> bool {
        self.raw[source >> 5] >> (source & 31) & 1 != 0
    }
    /// CPU interrupt a source goes to, for messages and tests.
    pub fn target(&self, core: usize, source: usize) -> u8 {
        self.map[core][source]
    }
}

impl Soc {
    /// Level of an interrupt source. Cheap when nothing changes, so call it after everything that might.
    #[inline]
    pub(crate) fn set_source(&mut self, source: usize, on: bool) {
        let (word, bit) = (source >> 5, 1 << (source & 31));
        let before = self.matrix.raw[word];
        let after = if on { before | bit } else { before & !bit };
        if after != before {
            self.matrix.raw[word] = after;
            self.matrix.route();
        }
    }

    pub(crate) fn interrupt_reset(&mut self) {
        self.matrix = Matrix::new();
    }

    pub(crate) fn interrupt_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        let (core, register) = ((offset >> 11) as usize, (offset & 0x7FC) as usize / 4);
        match register {
            0..source::COUNT => u32::from(self.matrix.map[core][register]),
            // INTR_STATUS_0..3: levels of all sources, wherever they go
            99..103 => self.matrix.raw[register - 99],
            103 => 1,
            0x1FF => 0x0201_2300, // INTERRUPT_DATE
            _ => 0,
        }
    }

    pub(crate) fn interrupt_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        let (core, register) = ((offset >> 11) as usize, (offset & 0x7FC) as usize / 4);
        if let Some(target) = self.matrix.map[core].get_mut(register) {
            *target = (value & 31) as u8;
            self.matrix.route();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;

    #[test]
    fn a_source_reaches_the_input_it_is_routed_to_on_each_core() {
        let (mut soc, mut mem) = bench::bare();
        soc.set_source(source::UART + 1, true);
        assert_eq!(soc.matrix.lines, [0, 0]); // parked at 16
        // INTERRUPT_CORE0_UART1_INTR_MAP_REG = base + 0x70, core 1 the same at + 0x800
        soc.write_word(&mut mem, 0x600C_2070, 5).unwrap();
        soc.write_word(&mut mem, 0x600C_2870, 9).unwrap();
        assert_eq!(soc.matrix.lines, [1 << 5, 1 << 9]);
        assert_eq!(soc.read_word(&mut mem, 0x600C_218C).unwrap(), 1 << 28); // INTR_STATUS_0
        soc.set_source(source::UART + 1, false);
        assert_eq!(soc.matrix.lines, [0, 0]);
    }
}
