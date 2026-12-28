//! The memories of the chip and the addresses they appear at (TRM 4.3). Owner: espsoc.
//!
//! Peripherals reach them with `mem.read` and `mem.write` and the sized versions, at the addresses the firmware gives them.
use xtensa::{Access, BlockId, MapError};
pub(crate) use xtensa::{BusError, Memory};

const ROM_SIZE: usize = 0x6_0000;
const SRAM_SIZE: usize = 0x8_0000;
const RTC_SIZE: usize = 0x2000;

/// Pages of the flash cache MMU: 64 KB, and one table of 512 for both windows (TRM 4.3.3.1).
pub(crate) const PAGE: u32 = 0x1_0000;
pub(crate) const PAGES: usize = 512;
pub(crate) const WINDOW: u32 = PAGE * PAGES as u32;
/// Where the cache shows flash and PSRAM, on the data and on the instruction bus.
pub(crate) const DATA_WINDOW: u32 = 0x3C00_0000;
pub(crate) const CODE_WINDOW: u32 = 0x4200_0000;

/// The boot ROM, see `rom/NOTICE`.
static ROM: &[u8; ROM_SIZE] = include_bytes!("../rom/esp32s3_rev0.bin");

#[derive(Debug, Clone, Copy)]
pub(crate) struct Blocks {
    /// SRAM0 (32 KB, instruction bus only), SRAM1 (416 KB, both buses), SRAM2 (64 KB, data bus only), in a row.
    pub sram: BlockId,
    pub rtc_fast: BlockId,
    pub rtc_slow: BlockId,
    pub flash: BlockId,
    pub psram: BlockId,
}

/// All memories, and the mappings that never change.
pub(crate) fn build(flash: &[u8], psram: usize) -> Result<(Memory, Blocks), MapError> {
    let mut mem = Memory::new();
    let rom = mem.add_block(ROM);
    let blocks = Blocks {
        sram: mem.add_block(&vec![0; SRAM_SIZE]),
        rtc_fast: mem.add_block(&[0; RTC_SIZE]),
        rtc_slow: mem.add_block(&[0; RTC_SIZE]),
        flash: mem.add_block(flash),
        psram: mem.add_block(&vec![0; psram]),
    };
    for (address, length, block, offset, access) in [
        (0x4000_0000, ROM_SIZE, rom, 0, Access::CODE),
        (0x3FF0_0000, 0x2_0000, rom, 0x4_0000, Access::READ),
        (0x4037_0000, 0x7_0000, blocks.sram, 0, Access::CODE_WRITE),
        (0x3FC8_8000, 0x7_8000, blocks.sram, 0x8000, Access::READ_WRITE),
        (0x600F_E000, RTC_SIZE, blocks.rtc_fast, 0, Access::ALL),
        (0x5000_0000, RTC_SIZE, blocks.rtc_slow, 0, Access::ALL),
        (0x6002_1000, RTC_SIZE, blocks.rtc_slow, 0, Access::READ_WRITE),
    ] {
        mem.map(address, length as u32, block, offset, access)?;
    }
    Ok((mem, blocks))
}

/// Contents that a power cycle loses.
pub(crate) fn clear(mem: &mut Memory, block: BlockId) {
    let length = mem.block(block).len();
    if let Some(bytes) = mem.block_mut(block, 0..length) {
        bytes.fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memories_appear_where_the_manual_says() {
        let (mut mem, _) = build(&vec![0xFF; 0x1_0000], 0).unwrap();
        // TRM table 4-2: SRAM1 is at 0x40378000 on the instruction and 0x3FC88000 on the data bus
        mem.write_u32(0x3FC8_8000, 0x1234_5678).unwrap();
        assert_eq!(mem.read_u32(0x4037_8000), Ok(0x1234_5678));
        assert_eq!(mem.read_u32(0x3FC8_7FFC), Err(BusError));
        assert_eq!(mem.read_u32(0x403E_0000), Err(BusError));
        assert_eq!(mem.read_u32(0x3FD0_0000), Err(BusError));
        assert_eq!(mem.read_u32(0x3FF1_EE50), mem.read_u32(0x4005_EE50)); // `.rodata.interface` of the ROM
        mem.write_u32(0x6002_1000, 7).unwrap();
        assert_eq!(mem.read_u32(0x5000_0000), Ok(7));
    }

    #[test]
    fn the_rom_has_code_at_the_reset_vector() {
        let (mem, _) = build(&[], 0).unwrap();
        assert_eq!(mem.read_u8(0x4000_0400), Ok(0x06)); // a jump, `j _ResetHandler`
    }
}
