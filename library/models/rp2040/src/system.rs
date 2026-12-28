//! The small blocks: identity, resets, the power-on state machine, bus priorities, the regulator (2.10 to 2.14 and 2.19 to 2.21 of the
//! datasheet). Performance counters and the power-down of memories are registers without effect.
use crate::soc::Soc;
use cortexm::Cycles;

const BLOCKS: u32 = 25;
/// PROC0 and PROC1 in the power-on state machine.
const PROC0: u32 = 15;
const PSM_ALL: u32 = 0x1_FFFF;

// CHIP_RESET
const HAD_POR: u32 = 1 << 8;
const HAD_RUN: u32 = 1 << 16;

#[derive(Debug)]
pub(crate) struct System {
    resets: u32,
    resets_watchdog: u32,
    psm_on: u32,
    psm_off: u32,
    psm_watchdog: u32,
    syscfg: [u32; 7],
    priority: u32,
    perf: [u32; 4],
    vreg: u32,
    brown_out: u32,
    pub chip_reset: u32,
    /// Cores that come out of a reset by FRCE_OFF now.
    pub restarts: [bool; 2],
}

impl System {
    pub const ALL_BLOCKS: u32 = (1 << BLOCKS) - 1;

    pub fn new() -> Self {
        Self {
            resets: Self::ALL_BLOCKS,
            resets_watchdog: 0,
            psm_on: 0,
            psm_off: 0,
            psm_watchdog: 0,
            syscfg: [0; 7],
            priority: 0,
            perf: [0x1F; 4],
            vreg: 0xB1,
            brown_out: 0x91,
            chip_reset: HAD_POR,
            restarts: [false; 2],
        }
    }
    /// The chip was held at RUN, or had no supply.
    pub fn say_why(&mut self, run_pin: bool) {
        self.chip_reset = if run_pin { HAD_RUN } else { HAD_POR };
    }
    /// The core is forced off by the other one.
    pub fn is_off(&self, core: usize) -> bool {
        self.psm_off & !self.psm_on >> (PROC0 + core as u32) & 1 != 0
    }
    /// What the watchdog resets: blocks, and whether the cores are among it (2.13.4).
    pub fn watchdog_blocks(&self) -> (u32, bool) {
        // the reset controller itself is one of the stages, and it puts everything back into reset
        let all = self.psm_watchdog & (1 << 3) != 0;
        (if all { Self::ALL_BLOCKS } else { self.resets_watchdog }, self.psm_watchdog & (3 << PROC0) != 0)
    }

    /// The block on the slow bus with this number, if it is in reset.
    #[inline]
    pub fn in_reset(&self, block: u32) -> Option<&'static str> {
        let (bit, name) = match block {
            5 => (5, "IO_BANK0"),
            6 => (6, "IO_QSPI"),
            7 => (8, "PADS_BANK0"),
            8 => (9, "PADS_QSPI"),
            10 => (12, "PLL_SYS"),
            11 => (13, "PLL_USB"),
            13 => (22, "UART0"),
            14 => (23, "UART1"),
            15 => (16, "SPI0"),
            16 => (17, "SPI1"),
            17 => (3, "I2C0"),
            18 => (4, "I2C1"),
            19 => (0, "the ADC"),
            20 => (14, "the PWM"),
            21 => (21, "the timer"),
            23 => (15, "the RTC"),
            _ => return None,
        };
        (self.resets >> bit & 1 != 0).then_some(name)
    }
    /// The same for DMA, USB and the PIOs, by their base address.
    #[inline]
    pub fn fast_in_reset(&self, megabyte: u32) -> Option<&'static str> {
        let (bit, name) = match megabyte {
            0x500 => (2, "the DMA"),
            0x501 => (24, "the USB controller"),
            0x502 => (10, "PIO0"),
            0x503 => (11, "PIO1"),
            _ => return None,
        };
        (self.resets >> bit & 1 != 0).then_some(name)
    }
}

impl Soc {
    /// SYSINFO 0, SYSCFG 1, RESETS 3, PSM 4, BUSCTRL 12, VREG_AND_CHIP_RESET 25, TBMAN 27.
    pub(crate) fn system_read(&mut self, block: u32, offset: u32) -> Option<u32> {
        let system = &self.system;
        Some(match (block, offset) {
            // revision 2 (B2), part 2, Raspberry Pi
            (0, 0x00) => 0x2000_2927,
            (0, 0x04) => 2, // PLATFORM: ASIC
            (0, 0x40) => 0,
            (1, 0x00..=0x18) => system.syscfg[(offset / 4) as usize],
            (3, 0x00) => system.resets,
            (3, 0x04) => system.resets_watchdog,
            (3, 0x08) => !system.resets & System::ALL_BLOCKS,
            (4, 0x00) => system.psm_on,
            (4, 0x04) => system.psm_off,
            (4, 0x08) => system.psm_watchdog,
            (4, 0x0C) => PSM_ALL & !(system.psm_off & !system.psm_on),
            (12, 0x00) => system.priority,
            (12, 0x04) => 1,
            (12, 0x08..=0x24) if offset & 4 != 0 => system.perf[(offset as usize - 0x0C) / 8],
            (12, _) => 0,
            // ROK: the output is there
            (25, 0x00) => system.vreg | 1 << 12,
            (25, 0x04) => system.brown_out,
            (25, 0x08) => system.chip_reset,
            (27, 0x00) => 1,
            _ => 0,
        })
    }

    pub(crate) fn system_write(&mut self, block: u32, offset: u32, value: u32) -> Option<()> {
        let system = &mut self.system;
        match (block, offset) {
            (1, 0x00..=0x18) => system.syscfg[(offset / 4) as usize] = value,
            (3, 0x00) => {
                let value = value & System::ALL_BLOCKS;
                let goes_down = value & !system.resets;
                system.resets = value;
                if goes_down != 0 {
                    self.reset_blocks(goes_down);
                }
            }
            (3, 0x04) => system.resets_watchdog = value & System::ALL_BLOCKS,
            (4, 0x00 | 0x04) => {
                let was = [0, 1].map(|core| system.is_off(core));
                *(if offset == 0 { &mut system.psm_on } else { &mut system.psm_off }) = value & PSM_ALL;
                for (core, was) in was.into_iter().enumerate() {
                    if system.is_off(core) {
                        self.sio.reset_core(core);
                    } else if was {
                        system.restarts[core] = true;
                    }
                }
            }
            (4, 0x08) => system.psm_watchdog = value & PSM_ALL,
            (12, 0x00) => system.priority = value & 0x1111,
            (12, 0x0C..=0x24) if offset & 4 != 0 => system.perf[(offset as usize - 0x0C) / 8] = value & 31,
            (25, 0x00) => system.vreg = value & 0xF3,
            (25, 0x04) => system.brown_out = value & 0xF1,
            (25, 0x08) => system.chip_reset = system.chip_reset & !(value & (1 << 24)) | value & (1 << 24),
            _ => {}
        }
        Some(())
    }
}

/// The output voltage that VSEL asks for (table 189): 0.05 V steps from 0.85 V on, 1.10 V at the start.
pub(crate) fn core_volts(vreg: u32) -> f64 {
    match (vreg >> 4) & 15 {
        0..=5 => 0.80,
        step => 0.85 + 0.05 * f64::from(step - 6),
    }
}

impl System {
    pub fn volts(&self) -> f64 {
        if self.vreg & 1 == 0 { 0.0 } else { core_volts(self.vreg) }
    }
}

/// Cycles that a core needs to come out of reset. Nobody has measured it; it only keeps the order of things.
pub(crate) const RESTART: Cycles = 8;
