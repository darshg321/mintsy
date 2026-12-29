//! SYSTEM registers (TRM chapter 17) with the clock tree (chapter 7): CPU and APB frequency, clock gates and resets of the
//! peripherals, interrupts between the cores, and the control of core 1. Owner: espsoc.
use crate::chips::{Chip, Values};
use crate::clock::{Clocks, PLL_F80M, Source, TICK_HZ, XTAL};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::Soc;

/// Reset values that are not zero (`soc/system_reg.h`).
pub(crate) const RESET: Values = &[
    (0x00, 0x4),
    (0x0C, 0xC0),
    (0x10, 0xC),
    (0x14, 0x1),
    (0x28, 0xFF),
    (0x2C, 0x200_1001),
    (0x40, 0x1),
    (0x44, 0x1),
    (0x48, 0x5),
    (0x50, 0x7FF0_0000),
    (0x5C, 0x1),
    (0x60, 0x1),
    (0x64, 0x3),
    (0x68, 0x3),
    (0x6C, 0x3),
    (0x70, 0x3),
    (0x90, 0),
];

const CORE_1_CONTROL_0: u32 = 0x00;
const CPU_PER_CONF: u32 = 0x10;
const CLK_EN: u32 = 0x18;
const RST_EN: u32 = 0x20;
const FROM_CPU: u32 = 0x30;
const MEM_CRC_CONF: u32 = 0x50;
const SYSCLK_CONF: u32 = 0x60;
const DATE: u32 = 0xFFC;

#[derive(Debug)]
pub(crate) struct System {
    /// The registers without a rule of their own.
    regs: [u32; 0x94 / 4],
    /// `PERIP_CLK_EN0/1` and `PERIP_RST_EN0/1`.
    pub clk_en: [u32; 2],
    pub rst_en: [u32; 2],
}

impl System {
    pub fn new(chip: &Chip) -> Self {
        let mut regs = [0; 0x94 / 4];
        for (offset, value) in chip.system_reset {
            regs[offset / 4] = *value;
        }
        Self { regs, clk_en: chip.gates.0, rst_en: chip.gates.1 }
    }

    /// The clock with this register and bit is on, and the reset next to it off.
    pub fn runs(&self, (register, bit): (usize, u32)) -> bool {
        self.clk_en[register] >> bit & 1 != 0 && self.rst_en[register] >> bit & 1 == 0
    }

    /// Core 1 has its clock, is out of reset and is not stalled here (the RTC part can stall it too).
    pub fn core_1_runs(&self) -> bool {
        self.regs[CORE_1_CONTROL_0 as usize / 4] & 7 == 2
    }

    /// TRM tables 7.2-1, 7.2-2 and 7.2-4.
    fn clocks(&self) -> Clocks {
        let (cpu, conf) = (self.regs[CPU_PER_CONF as usize / 4], self.regs[SYSCLK_CONF as usize / 4]);
        let divider = u64::from(conf & 0x3FF) + 1;
        match conf >> 10 & 3 {
            1 => {
                let hz = match (cpu >> 2 & 1, cpu & 3) {
                    (_, 0) => 80,
                    (1, 2) => 240,
                    _ => 160,
                };
                Clocks { source: Source::Pll, cpu: TICK_HZ / 1_000_000 / hz, apb: PLL_F80M }
            }
            2 => {
                let ticks = 27 * divider; // 17.78 instead of 17.5 MHz, to keep whole ticks
                Clocks { source: Source::RcFast, cpu: ticks, apb: ticks }
            }
            _ => Clocks { source: Source::Crystal, cpu: XTAL * divider, apb: XTAL * divider },
        }
    }
}

impl Soc {
    pub(crate) fn system_reset(&mut self) {
        self.system = System::new(self.chip);
        self.gates_changed();
        self.set_clocks(Clocks::RESET);
    }

    fn set_clocks(&mut self, clocks: Clocks) {
        let before = std::mem::replace(&mut self.clocks, clocks);
        if before.cpu != clocks.cpu {
            self.timeline.turn(self.now, clocks.cpu);
            self.forget_deadline();
            self.stop = true;
        }
        if before.apb != clocks.apb {
            self.timer_groups_reclocked();
        }
    }

    /// CRC of RTC fast memory, with which the ROM checks the code it runs after deep sleep (TRM 10.6). Address and length
    /// count words.
    fn rtc_memory_crc(&mut self, mem: &Memory, conf: u32) {
        let (from, words) = ((conf >> 9 & 0x7FF) as usize * 4, (conf >> 20 & 0x7FF) as usize + 1);
        let bytes = mem.block(self.blocks.rtc_fast);
        let bytes = bytes.iter().cycle().skip(from).take(4 * words);
        let crc = bytes.fold(u32::MAX, |crc, byte| {
            (0..8).fold(crc ^ u32::from(*byte), |crc, _| crc >> 1 ^ if crc & 1 != 0 { 0xEDB8_8320 } else { 0 })
        });
        self.system.regs[MEM_CRC_CONF as usize / 4] = conf | 1 << 31;
        self.system.regs[MEM_CRC_CONF as usize / 4 + 1] = !crc;
    }

    pub(crate) fn system_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        match offset {
            CLK_EN | 0x1C => self.system.clk_en[(offset - CLK_EN) as usize / 4],
            RST_EN | 0x24 => self.system.rst_en[(offset - RST_EN) as usize / 4],
            // the crystal is 40 MHz (CLK_XTAL_FREQ)
            SYSCLK_CONF => self.system.regs[offset as usize / 4] & 0xFFF | 40 << 12,
            DATE => 0x210_1220,
            _ => self.system.regs.get(offset as usize / 4).copied().unwrap_or(0),
        }
    }

    pub(crate) fn system_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        match offset {
            CLK_EN | 0x1C => {
                self.system.clk_en[(offset - CLK_EN) as usize / 4] = value;
                self.gates_changed();
            }
            RST_EN | 0x24 => {
                let register = (offset - RST_EN) as usize / 4;
                let set = value & !self.system.rst_en[register];
                self.system.rst_en[register] = value;
                self.gates_changed();
                for index in 0..self.gates.len() {
                    let (block, gate) = self.gates[index];
                    if gate.0 == register && set >> gate.1 & 1 != 0 {
                        self.reset_unit(mem, self.chip.map[block]);
                    }
                }
            }
            FROM_CPU..=0x3C => {
                self.system.regs[offset as usize / 4] = value & 1;
                self.set_source(source::FROM_CPU + (offset - FROM_CPU) as usize / 4, value & 1 != 0);
            }
            _ => {
                if let Some(register) = self.system.regs.get_mut(offset as usize / 4) {
                    *register = value;
                }
                match offset {
                    CPU_PER_CONF | SYSCLK_CONF => {
                        let clocks = self.system.clocks();
                        self.set_clocks(clocks);
                    }
                    CORE_1_CONTROL_0 => self.stop = true,
                    MEM_CRC_CONF if value >> 8 & 1 != 0 => self.rtc_memory_crc(mem, value),
                    _ => {}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;

    const SYSTEM: u32 = 0x600C_0000;

    #[test]
    fn the_clock_follows_the_selection() {
        let (mut soc, mut mem) = bench::bare();
        assert_eq!(soc.clocks.cpu_hz(), 20_000_000);
        for (per_conf, sysclk, cpu, apb) in [
            (0xC, 0, 40, 40),
            (0xC, 0x400, 80, 80),
            (0xD, 0x400, 160, 80),
            (0xE, 0x400, 240, 80),
            (0xE, 0x001, 20, 20), // back to the crystal: the period selection no longer counts
        ] {
            soc.write_word(&mut mem, SYSTEM + CPU_PER_CONF, per_conf).unwrap();
            soc.write_word(&mut mem, SYSTEM + SYSCLK_CONF, sysclk).unwrap();
            assert_eq!((soc.clocks.cpu_hz(), soc.clocks.apb_hz()), (cpu * 1_000_000, apb * 1_000_000));
        }
    }

    #[test]
    fn cores_interrupt_each_other() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, 0x600C_2000 + 0x800 + 80 * 4, 3).unwrap(); // FROM_CPU_1 to input 3 of core 1
        soc.write_word(&mut mem, SYSTEM + 0x34, 1).unwrap();
        assert_eq!(soc.matrix.lines, [0, 1 << 3]);
        soc.write_word(&mut mem, SYSTEM + 0x34, 0).unwrap();
        assert_eq!(soc.matrix.lines, [0, 0]);
    }

    #[test]
    fn core_1_waits_for_clock_reset_and_stall() {
        let (mut soc, mut mem) = bench::bare();
        assert!(!soc.system.core_1_runs());
        for (value, runs) in [(0b010, true), (0b011, false), (0b110, false), (0b000, false)] {
            soc.write_word(&mut mem, SYSTEM, value).unwrap();
            assert_eq!(soc.system.core_1_runs(), runs, "{value:#b}");
        }
    }
}
