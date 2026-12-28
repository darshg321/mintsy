//! The memories of the chip and the addresses they appear at (TRM 4.3). Owner: espsoc.
//!
//! Peripherals reach them with `mem.read` and `mem.write` and the sized versions, at the addresses the firmware gives them.
use crate::chips::Chip;
use corekit::{Access, BlockId, MapError};
pub(crate) use corekit::{BusError, Memory};

/// Pages of the flash cache MMU: 64 KB, and one table for both windows (TRM 4.3.3.1).
pub(crate) const PAGE: u32 = 0x1_0000;
/// Where the cache shows flash and PSRAM, on the data and on the instruction bus.
pub(crate) const DATA_WINDOW: u32 = 0x3C00_0000;
pub(crate) const CODE_WINDOW: u32 = 0x4200_0000;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Blocks {
    /// ESP32-S3: SRAM0 (32 KB, instruction bus only), SRAM1 (416 KB, both buses), SRAM2 (64 KB, data bus only), in a row.
    pub sram: BlockId,
    pub rtc_fast: BlockId,
    pub rtc_slow: BlockId,
    pub flash: BlockId,
    pub psram: BlockId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spot {
    Rom,
    Sram,
    RtcFast,
    RtcSlow,
}

/// Part of a memory at an address, for good.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Region {
    pub address: u32,
    pub length: u32,
    pub spot: Spot,
    pub offset: u32,
    pub access: Access,
}

/// All memories, and the mappings that never change.
pub(crate) fn build(chip: &Chip, flash: &[u8], psram: usize) -> Result<(Memory, Blocks), MapError> {
    let mut mem = Memory::new();
    let rom = mem.add_block(chip.rom);
    let blocks = Blocks {
        sram: mem.add_block(&vec![0; chip.sram]),
        rtc_fast: mem.add_block(&vec![0; chip.rtc_memory]),
        rtc_slow: mem.add_block(&vec![0; chip.rtc_memory]),
        flash: mem.add_block(flash),
        psram: mem.add_block(&vec![0; psram]),
    };
    for region in chip.regions {
        let block = match region.spot {
            Spot::Rom => rom,
            Spot::Sram => blocks.sram,
            Spot::RtcFast => blocks.rtc_fast,
            Spot::RtcSlow => blocks.rtc_slow,
        };
        mem.map(region.address, region.length, block, region.offset, region.access)?;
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
        let (mut mem, _) = build(&crate::S3, &vec![0xFF; 0x1_0000], 0).unwrap();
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
        let (mem, _) = build(&crate::S3, &[], 0).unwrap();
        assert_eq!(mem.read_u8(0x4000_0400), Ok(0x06)); // a jump, `j _ResetHandler`
    }
}
