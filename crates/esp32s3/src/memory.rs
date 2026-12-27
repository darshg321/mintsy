//! Plain memory of the chip and the addresses it appears at (TRM 4.3).
//!
//! Stand-in for the `Memory` of the CPU crate, which decodes code next to the memory it is in. Peripherals must use only
//! `read`, `write` and the sized versions; those stay when the real one replaces it.

/// Nothing answers at this address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BusError;

/// Pieces of memory. One piece can appear at several addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Block {
    /// 384 KB. The last 128 KB are also on the data bus.
    Rom,
    /// SRAM0 (32 KB, instruction bus only), SRAM1 (416 KB, both buses), SRAM2 (64 KB, data bus only), in a row.
    Sram,
    /// 8 KB each.
    RtcFast,
    RtcSlow,
    Flash,
    Psram,
}

const SIZES: [usize; 4] = [0x6_0000, 0x8_0000, 0x2000, 0x2000];

/// Pages of the flash cache MMU.
pub(crate) const PAGE: u32 = 0x1_0000;
pub(crate) const PAGES: usize = 512;

#[derive(Debug, Clone)]
pub(crate) struct Memory {
    blocks: [Vec<u8>; 6],
    /// What each 64 KB page of the two cache windows shows. One table serves both (TRM 4.3.3.1).
    pages: Vec<Option<(Block, u32)>>,
}

impl Memory {
    pub fn new(flash: Vec<u8>, psram: usize) -> Self {
        let [rom, sram, fast, slow] = SIZES.map(|n| vec![0; n]);
        Self { blocks: [rom, sram, fast, slow, flash, vec![0; psram]], pages: vec![None; PAGES] }
    }

    pub fn block(&self, block: Block) -> &[u8] {
        &self.blocks[block as usize]
    }
    pub fn block_mut(&mut self, block: Block) -> &mut [u8] {
        &mut self.blocks[block as usize]
    }

    /// Shows `block` from `offset` on at a page of the cache windows, or nothing.
    pub fn map(&mut self, page: usize, what: Option<(Block, u32)>) {
        self.pages[page % PAGES] = what;
    }

    fn locate(&self, address: u32) -> Option<(Block, usize)> {
        let within = |base: u32| (address - base) as usize;
        Some(match address {
            0x3FC8_8000..0x3FD0_0000 => (Block::Sram, within(0x3FC8_8000) + 0x8000),
            0x4037_0000..0x403E_0000 => (Block::Sram, within(0x4037_0000)),
            0x4000_0000..0x4006_0000 => (Block::Rom, within(0x4000_0000)),
            0x3FF0_0000..0x3FF2_0000 => (Block::Rom, within(0x3FF0_0000) + 0x4_0000),
            0x600F_E000..0x6010_0000 => (Block::RtcFast, within(0x600F_E000)),
            0x5000_0000..0x5000_2000 => (Block::RtcSlow, within(0x5000_0000)),
            0x6002_1000..0x6002_3000 => (Block::RtcSlow, within(0x6002_1000)),
            0x3C00_0000..0x3E00_0000 | 0x4200_0000..0x4400_0000 => {
                let (block, base) = self.pages[(address >> 16) as usize % PAGES]?;
                (block, (base + address % PAGE) as usize)
            }
            _ => return None,
        })
    }

    pub fn read(&self, address: u32, out: &mut [u8]) -> Result<(), BusError> {
        let mut done = 0;
        while done < out.len() {
            let (at, count) = piece(address, done, out.len());
            let (block, offset) = self.locate(at).ok_or(BusError)?;
            let from = self.blocks[block as usize].get(offset..offset + count).ok_or(BusError)?;
            out[done..done + count].copy_from_slice(from);
            done += count;
        }
        Ok(())
    }

    pub fn write(&mut self, address: u32, data: &[u8]) -> Result<(), BusError> {
        let mut done = 0;
        while done < data.len() {
            let (at, count) = piece(address, done, data.len());
            let (block, offset) = self.locate(at).filter(|(b, _)| !matches!(b, Block::Rom | Block::Flash)).ok_or(BusError)?;
            let to = self.blocks[block as usize].get_mut(offset..offset + count).ok_or(BusError)?;
            to.copy_from_slice(&data[done..done + count]);
            done += count;
        }
        Ok(())
    }

    pub fn read_u32(&self, address: u32) -> Result<u32, BusError> {
        let mut bytes = [0; 4];
        self.read(address, &mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }
    pub fn write_u32(&mut self, address: u32, value: u32) -> Result<(), BusError> {
        self.write(address, &value.to_le_bytes())
    }
    pub fn read_u8(&self, address: u32) -> Result<u8, BusError> {
        let mut byte = [0];
        self.read(address, &mut byte)?;
        Ok(byte[0])
    }
    pub fn write_u8(&mut self, address: u32, value: u8) -> Result<(), BusError> {
        self.write(address, &[value])
    }
}

/// The next stretch of a transfer that stays in one 64 KB page.
fn piece(address: u32, done: usize, length: usize) -> (u32, usize) {
    let at = address.wrapping_add(done as u32);
    (at, (length - done).min((PAGE - at % PAGE) as usize))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_buses_show_the_same_sram() {
        let mut mem = Memory::new(vec![0xFF; 0x2_0000], 0);
        mem.write_u32(0x3FC8_8000, 0x1234_5678).unwrap(); // TRM table 4-2: SRAM1 starts at 0x40378000 and 0x3FC88000
        assert_eq!(mem.read_u32(0x4037_8000), Ok(0x1234_5678));
        assert_eq!(mem.read_u32(0x3FC8_7FFC), Err(BusError));
        assert_eq!(mem.read_u32(0x403E_0000), Err(BusError));
    }

    #[test]
    fn cache_pages_show_flash_and_a_transfer_may_cross_them() {
        let mut flash = vec![0; 0x3_0000];
        flash[0x1_FFFF] = 7;
        flash[0] = 9;
        let mut mem = Memory::new(flash, 0x1_0000);
        assert_eq!(mem.read_u8(0x4200_0000), Err(BusError));
        mem.map(0, Some((Block::Flash, 0x1_0000)));
        mem.map(1, Some((Block::Flash, 0)));
        let mut two = [0; 2];
        mem.read(0x3C00_FFFF, &mut two).unwrap();
        assert_eq!(two, [7, 9]);
        assert_eq!(mem.write_u8(0x3C00_0000, 1), Err(BusError)); // flash
        mem.map(1, Some((Block::Psram, 0)));
        assert_eq!(mem.write_u8(0x3C01_0000, 1), Ok(()));
        assert_eq!(mem.read_u8(0x4201_0000), Ok(1));
    }
}
