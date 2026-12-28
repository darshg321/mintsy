//! What distinguishes one chip from another. See the top of the crate for whose numbers count.
use crate::gpio::signal;
use crate::memory::{Region, Spot};
use crate::unit::{self, BLOCKS, Unit};
use corekit::Access;

/// A chip of the family.
#[derive(Debug)]
pub struct Chip {
    /// The peripheral in each 4 KB block from `0x6000_0000` on.
    pub(crate) map: [Unit; BLOCKS],
    /// Register (0 or 1) and bit in `SYSTEM_PERIP_CLK_EN` and `SYSTEM_PERIP_RST_EN`. `None`: always clocked.
    pub(crate) clock_bit: fn(Unit) -> Option<(usize, u32)>,
    /// What IO MUX connects to a pad for a value of `MCU_SEL`: `signal::GPIO` for the matrix, or the number of the signal that
    /// bypasses it, in and out alike.
    pub(crate) function: fn(usize, u32) -> usize,
    /// Whether the pad is the output or the input of a pair that IO MUX splits over two pads.
    pub(crate) direct_output: fn(usize) -> bool,
    pub(crate) direct_input: fn(usize) -> bool,
    /// Pads of USB: D- and D+.
    pub(crate) usb_pads: [usize; 2],
    pub(crate) rom: &'static [u8],
    /// Bytes of SRAM, and of each of the RTC memories.
    pub(crate) sram: usize,
    pub(crate) rtc_memory: usize,
    /// Where the memories appear.
    pub(crate) regions: &'static [Region],
    /// Pages of the cache MMU, 64 KB each: how much of flash and PSRAM can be seen at a time.
    pub(crate) pages: usize,
}

/// ESP32-S3, revision 0 of the ROM (see `rom/NOTICE`).
pub static S3: Chip = Chip {
    map: unit::s3(),
    clock_bit: Unit::clock_bit,
    function: signal::function,
    direct_output: signal::direct_output,
    direct_input: signal::direct_input,
    usb_pads: [19, 20],
    rom: include_bytes!("../rom/esp32s3_rev0.bin"),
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
};
