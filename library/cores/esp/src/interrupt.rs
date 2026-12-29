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
    /// In the table of a chip: it has no such source.
    pub const NONE: u8 = 255;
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
    control: Control,
}

/// What the matrix does for a RISC-V core besides (C3 TRM 1.5 and 8.4): which inputs are on, whether they work by level or by
/// edge, and how urgent they are. `Matrix::lines` are the inputs that the core should serve now.
#[derive(Debug, Clone)]
struct Control {
    enable: u32,
    edge: u32,
    /// Edges that have come and have not been cleared.
    latched: u32,
    clear: u32,
    priority: [u8; 32],
    threshold: u8,
    levels: u32,
}

/// The numbers of the bits that are set.
fn ones(mut bits: u32) -> impl Iterator<Item = usize> {
    std::iter::from_fn(move || {
        let lowest = (bits != 0).then(|| bits.trailing_zeros() as usize);
        bits &= bits.wrapping_sub(1);
        lowest
    })
}

impl Control {
    fn wanted(&self) -> u32 {
        let pending = (self.levels & !self.edge | self.latched & self.edge) & self.enable;
        let urgent = |n: &usize| self.priority[*n] != 0 && self.priority[*n] >= self.threshold;
        ones(pending).filter(urgent).fold(0, |all, n| all | 1 << n)
    }

    /// The most urgent of these, and the one with the lowest number of several.
    fn first(&self, pending: u32) -> u32 {
        ones(pending).max_by_key(|n| (self.priority[*n], 32 - n)).unwrap_or(0) as u32
    }
}

impl Matrix {
    pub fn new() -> Self {
        Self {
            map: [[16; source::COUNT]; 2],
            raw: [0; 4],
            lines: [0; 2],
            rose: [false; 2],
            control: Control { enable: 0, edge: 0, latched: 0, clear: 0, priority: [0; 32], threshold: 0, levels: 0 },
        }
    }

    /// The sources that are high.
    fn active(&self) -> impl Iterator<Item = usize> {
        self.raw.iter().enumerate().flat_map(|(word, bits)| ones(*bits).map(move |bit| word * 32 + bit))
    }

    fn route(&mut self, sources: Option<&[u8; source::COUNT]>) {
        if let Some(sources) = sources {
            self.control_route(sources);
            return;
        }
        let mut lines = [0; 2];
        for source in self.active() {
            lines[0] |= 1 << self.map[0][source];
            lines[1] |= 1 << self.map[1][source];
        }
        for (core, line) in lines.iter().enumerate() {
            let line = line & !INTERNAL;
            self.rose[core] |= line & !self.lines[core] != 0;
            self.lines[core] = line;
        }
    }

    /// `route` for a chip whose sources have other numbers and whose inputs have priorities.
    fn control_route(&mut self, sources: &[u8; source::COUNT]) {
        let active = self.active().filter(|n| sources[*n] != source::NONE);
        // input 0 does not exist: sources that go there go nowhere
        let levels = active.fold(0, |all, n| all | 1 << self.map[0][usize::from(sources[n])]) & !1;
        let rising = levels & !std::mem::replace(&mut self.control.levels, levels);
        self.control.latched |= rising & self.control.edge;
        self.decide();
    }

    fn decide(&mut self) {
        let lines = self.control.wanted();
        self.rose[0] |= lines & !self.lines[0] != 0;
        self.lines[0] = lines;
    }

    /// Which of these inputs a core takes first.
    pub fn claim(&self, pending: u32) -> u32 {
        self.control.first(pending)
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
            self.matrix.route(self.chip.sources);
        }
    }

    pub(crate) fn interrupt_reset(&mut self) {
        self.matrix = Matrix::new();
    }

    pub(crate) fn interrupt_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        if self.chip.sources.is_some() {
            return self.control_read(offset);
        }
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
        if self.chip.sources.is_some() {
            self.control_write(offset, value);
            return;
        }
        let (core, register) = ((offset >> 11) as usize, (offset & 0x7FC) as usize / 4);
        if let Some(target) = self.matrix.map[core].get_mut(register) {
            *target = (value & 31) as u8;
            self.matrix.route(self.chip.sources);
        }
    }
}

/// Registers of the matrix of the ESP32-C3 (C3 TRM 8.4).
mod control {
    pub const STATUS: u32 = 0xF8; // 2
    pub const CLOCK_GATE: u32 = 0x100;
    pub const ENABLE: u32 = 0x104;
    pub const TYPE: u32 = 0x108;
    pub const CLEAR: u32 = 0x10C;
    pub const PENDING: u32 = 0x110;
    pub const PRIORITY: u32 = 0x114; // 32
    pub const THRESHOLD: u32 = 0x194;
}

impl Soc {
    fn control_read(&self, offset: u32) -> u32 {
        let (matrix, control) = (&self.matrix, &self.matrix.control);
        match offset {
            0..control::STATUS => u32::from(matrix.map[0][offset as usize / 4]),
            control::STATUS | 0xFC => {
                let word = (offset - control::STATUS) / 4;
                let theirs = |n: usize| self.chip.sources.map_or(source::NONE, |sources| sources[n]);
                let mine = matrix.active().filter(|n| u32::from(theirs(*n)) / 32 == word);
                mine.fold(0, |all, n| all | 1 << (theirs(n) % 32))
            }
            control::CLOCK_GATE => 1,
            control::ENABLE => control.enable,
            control::TYPE => control.edge,
            control::CLEAR => control.clear,
            control::PENDING => matrix.lines[0],
            control::PRIORITY..control::THRESHOLD => u32::from(control.priority[(offset - control::PRIORITY) as usize / 4]),
            control::THRESHOLD => u32::from(control.threshold),
            _ => 0,
        }
    }

    fn control_write(&mut self, offset: u32, value: u32) {
        let control = &mut self.matrix.control;
        match offset {
            0..control::STATUS => {
                self.matrix.map[0][offset as usize / 4] = (value & 31) as u8;
                self.matrix.route(self.chip.sources);
                return;
            }
            control::ENABLE => control.enable = value,
            control::TYPE => control.edge = value,
            control::CLEAR => {
                control.clear = value;
                control.latched &= !value;
            }
            control::PRIORITY..control::THRESHOLD => {
                control.priority[(offset - control::PRIORITY) as usize / 4] = (value & 15) as u8;
            }
            control::THRESHOLD => control.threshold = (value & 15) as u8,
            _ => return,
        }
        self.matrix.decide();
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
