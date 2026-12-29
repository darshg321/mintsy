//! What distinguishes one chip from another. See the top of the crate for whose numbers count.
mod c3;
mod c3_registers;

use crate::adc::Figures;
use crate::gpio::{self, signal};
use crate::interrupt::source;
use crate::layout::{Layout, Signals};
use crate::memory::{Region, Spot};
use crate::unit::{self, BLOCKS, Unit};
use crate::{cache, plain, rtc, system};
use corekit::Access;

pub use c3::C3;

/// A table of registers: offset and value.
pub(crate) type Values = &'static [(usize, u32)];

/// A chip of the family.
#[derive(Debug)]
pub struct Chip {
    /// The peripheral in each 4 KB block from `0x6000_0000` on.
    pub(crate) map: [Unit; BLOCKS],
    /// Who is in the four quarters of the block of the RTC controller.
    pub(crate) rtc_block: [Unit; 4],
    /// Register (0 or 1) and bit in `SYSTEM_PERIP_CLK_EN` and `SYSTEM_PERIP_RST_EN`. `None`: always clocked.
    pub(crate) clock_bit: fn(Unit) -> Option<(usize, u32)>,
    /// Peripherals with registers that are elsewhere or look different, signals and interrupt sources with other numbers.
    pub(crate) layout: Option<fn(Unit) -> Option<&'static Layout>>,
    pub(crate) signals: Option<&'static Signals>,
    /// The number of each of our interrupt sources. With it comes a matrix with priorities, for RISC-V cores.
    pub(crate) sources: Option<&'static [u8; source::COUNT]>,

    /// What IO MUX connects to a pad for a value of `MCU_SEL`: `signal::GPIO` for the matrix, or the number of the signal that
    /// bypasses it, in and out alike.
    pub(crate) function: fn(usize, u32) -> usize,
    /// Whether the pad is the output or the input of a pair that IO MUX splits over two pads.
    pub(crate) direct_output: fn(usize) -> bool,
    pub(crate) direct_input: fn(usize) -> bool,
    /// The IO MUX register of a pad after a reset.
    pub(crate) mux_after_reset: fn(usize) -> u32,
    /// Pads for which the drive strengths 1 and 2 mean the opposite.
    pub(crate) swapped_strengths: u64,
    /// Pads of USB: D- and D+.
    pub(crate) usb_pads: [usize; 2],
    /// Pad and bit of `GPIO_STRAP`.
    pub(crate) straps: &'static [(usize, u32)],
    /// Low at power-up: wait for a download. What the other pads have to be then.
    pub(crate) boot_pad: usize,
    pub(crate) download_pads: &'static [(usize, bool)],
    /// Bits 3 and 2 of `GPIO_STRAP` when software asks for a download.
    pub(crate) forced_download: u32,

    pub(crate) rom: &'static [u8],
    /// Bytes of SRAM, and of each of the RTC memories.
    pub(crate) sram: usize,
    pub(crate) rtc_memory: usize,
    /// Where the memories appear.
    pub(crate) regions: &'static [Region],
    /// Pages of the cache MMU, 64 KB each: how much of flash and PSRAM can be seen at a time.
    pub(crate) pages: usize,
    /// The bit of a page table entry that says there is nothing.
    pub(crate) mmu_invalid: u32,
    /// One cache for code and data, with a switch for each bus.
    pub(crate) single_cache: bool,

    /// Major and minor.
    pub(crate) revision: (u32, u32),
    /// Registers after a reset, where they differ.
    pub(crate) rtc_reset: Values,
    pub(crate) system_reset: Values,
    /// `PERIP_CLK_EN` and `PERIP_RST_EN`.
    pub(crate) gates: ([u32; 2], [u32; 2]),
    pub(crate) cache_reset: Values,
    /// Blocks that only hold what is written: address, and what is in them after a reset. The permission control comes first.
    pub(crate) plain: &'static [(u32, &'static [(u32, u32)])],
    /// The register with random numbers.
    pub(crate) random: u32,

    /// Pads that the RTC controller holds with a bit each, and the others as (pads, first bit).
    pub(crate) held_with_rtc: u64,
    pub(crate) held_digital: (u64, u32),
    /// Pads end deep sleep by a register of the RTC controller, not by RTC IO.
    pub(crate) wakes_by_rtc_cntl: bool,
    /// Where a 32 kHz crystal goes.
    pub(crate) slow_crystal: usize,
    /// Volts for each value of the threshold of the brown-out detector.
    pub(crate) brown_out: [f64; 8],
    /// Between the supply and `VDD_SPI`.
    pub(crate) flash_supply_ohms: f64,
    /// The block of memory of the first receiving channel of RMT.
    pub(crate) rmt_receivers: usize,
    pub(crate) adc: Figures,
}

/// ESP32-S3, revision 0 of the ROM (see `rom/NOTICE`), v0.2 is what is sold.
pub static S3: Chip = Chip {
    map: unit::s3(),
    rtc_block: [Unit::RtcCntl, Unit::RtcIo, Unit::Sens, Unit::RtcI2c],
    clock_bit: Unit::clock_bit,
    layout: None,
    signals: None,
    sources: None,
    function: signal::function,
    direct_output: signal::direct_output,
    direct_input: signal::direct_input,
    mux_after_reset: gpio::mux_after_reset,
    swapped_strengths: 1 << 17 | 1 << 18, // TRM register 6.36
    usb_pads: [19, 20],
    straps: &[(46, 2), (0, 3), (45, 4), (3, 5)],
    boot_pad: 0,
    download_pads: &[(46, false)],
    forced_download: 0,
    rom: include_bytes!("../../rom/esp32s3_rev0.bin"),
    sram: 0x8_0000,
    rtc_memory: 0x2000,
    // TRM 4.3
    regions: &[
        Region { address: 0x4000_0000, length: 0x6_0000, spot: Spot::Rom, offset: 0, access: Access::CODE },
        Region { address: 0x3FF0_0000, length: 0x2_0000, spot: Spot::Rom, offset: 0x4_0000, access: Access::READ },
        Region { address: 0x4037_0000, length: 0x7_0000, spot: Spot::Sram, offset: 0, access: Access::CODE_WRITE },
        Region { address: 0x3FC8_8000, length: 0x7_8000, spot: Spot::Sram, offset: 0x8000, access: Access::READ_WRITE },
        Region { address: 0x600F_E000, length: 0x2000, spot: Spot::RtcFast, offset: 0, access: Access::ALL },
        Region { address: 0x5000_0000, length: 0x2000, spot: Spot::RtcSlow, offset: 0, access: Access::ALL },
        Region { address: 0x6002_1000, length: 0x2000, spot: Spot::RtcSlow, offset: 0, access: Access::READ_WRITE },
    ],
    pages: 512,
    mmu_invalid: cache::INVALID.trailing_zeros(),
    single_cache: false,
    revision: (0, 2),
    rtc_reset: rtc::RESET,
    system_reset: system::RESET,
    gates: ([0xF9C1_E06F, 0x600], [0, 0x1FE]),
    cache_reset: cache::RESET,
    plain: &[
        (0x600C_1000, plain::SENSITIVE),
        (0x600C_E000, plain::ASSIST_DEBUG),
        (0x600D_0000, plain::WORLD),
        (0x6002_6000, plain::SYSCON),
    ],
    random: 0x6003_507C,
    held_with_rtc: 0x3F_FFFF,
    held_digital: (0x7F_FFFF << 26, 21),
    wakes_by_rtc_cntl: false,
    slow_crystal: 15,
    // `power_supply/port/esp32s3/Kconfig.power`
    brown_out: [3.30, 3.30, 3.19, 2.98, 2.84, 2.67, 2.56, 2.44],
    flash_supply_ohms: 14.0,
    rmt_receivers: 4,
    adc: crate::adc::S3,
};
