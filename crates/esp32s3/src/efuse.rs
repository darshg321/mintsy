//! eFuse controller (TRM chapter 5): the values a chip leaves the factory with, and burning more of them. Owner: espsoc.
use crate::soc::Soc;
use crate::unit::Unit;

const PGM_DATA: usize = 0x00;
/// First register of what the software reads: block 0, then the MAC block.
const RD_WR_DIS: usize = 0x2C;
const RD_MAC: usize = 0x44;
const RD_SYS: usize = 0x5C;
const RD_USER: usize = 0x7C;
const CONF: usize = 0x1CC;
const CMD: usize = 0x1D4;
const INT_RAW: usize = 0x1D8;
const INT_ST: usize = 0x1DC;
const INT_ENA: usize = 0x1E0;
const INT_CLR: usize = 0x1E4;

/// What differs from chip to chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Identity {
    pub mac: [u8; 6],
    /// Chip revision, major and minor: v0.2 is what is sold.
    pub revision: (u32, u32),
    /// PSRAM in the package (ESP32-S3R8 and so on), megabytes.
    pub psram_mb: u32,
}

impl Identity {
    /// One of Espressif's address ranges, and a serial number that follows from the seed.
    pub fn from_seed(seed: u32) -> Self {
        let [_, a, b, c] = (seed.wrapping_mul(0x9E37_79B1) ^ 0x5A_31C4).to_be_bytes();
        Self { mac: [0x34, 0x85, 0x18, a, b, c], revision: (0, 2), psram_mb: 0 }
    }
}

#[derive(Debug)]
pub(crate) struct Efuse {
    regs: [u32; 0x80],
}

impl Efuse {
    pub fn new(identity: &Identity) -> Self {
        let mut regs = [0; 0x80];
        let mac = identity.mac;
        regs[RD_MAC / 4] = u32::from_be_bytes([mac[2], mac[3], mac[4], mac[5]]);
        regs[RD_MAC / 4 + 1] = u32::from_be_bytes([0, 0, mac[0], mac[1]]);
        let (major, minor) = identity.revision;
        // package 0: QFN56. Block version 1.3: with calibration data for the converters.
        regs[RD_MAC / 4 + 3] = (minor & 7) << 18 | 3 << 24;
        // PSRAM_CAP 1: 8 MB, 2: 2 MB, 3: 16 MB; vendor 1: AP Memory, 3.3 V; temperature range up to 85 C
        let capacity = match identity.psram_mb {
            8 => 1,
            2 => 2,
            16 => 3,
            _ => 0,
        };
        if capacity != 0 {
            regs[RD_MAC / 4 + 4] = capacity << 3 | 1 << 7 | 2 << 5;
        }
        regs[RD_MAC / 4 + 5] = (minor >> 3 & 1) << 23 | (major & 3) << 24;
        regs[RD_SYS / 4] = u32::from_le_bytes([mac[5], mac[4], mac[3], 0x51]); // OPTIONAL_UNIQUE_ID
        for (word, value) in [0x6A1C_40F3, 0x0913_77E2, 0x25D8_4B06].into_iter().enumerate() {
            regs[RD_SYS / 4 + 1 + word] = value;
        }
        regs[RD_SYS / 4 + 4] = 1; // BLK_VERSION_MAJOR; the calibration values themselves are 0, "no deviation"
        for (offset, value) in
            [(0x1C8, 0x2), (0x1E8, 0x1_FE1C), (0x1EC, 0x1200_0000), (0x1F4, 0x28_8000), (0x1F8, 0x190), (0x1FC, 0x210_1290)]
        {
            regs[offset / 4] = value;
        }
        Self { regs }
    }

    fn burn(&mut self, block: usize) {
        let (first, words) = match block {
            0 => (RD_WR_DIS, 6),
            1 => (RD_MAC, 6),
            2 => (RD_SYS, 8),
            n => (RD_USER + 0x20 * (n - 3), 8),
        };
        for word in 0..words {
            self.regs[first / 4 + word] |= self.regs[PGM_DATA / 4 + word];
        }
    }
}

impl Soc {
    pub(crate) fn efuse_read(&self, offset: u32) -> u32 {
        let r = &self.efuse.regs;
        match offset as usize {
            CMD => 0, // over at once
            INT_ST => r[INT_RAW / 4] & r[INT_ENA / 4],
            offset => r.get(offset / 4).copied().unwrap_or(0),
        }
    }

    pub(crate) fn efuse_write(&mut self, offset: u32, value: u32) {
        let offset = offset as usize;
        match offset {
            CMD => {
                let code = self.efuse.regs[CONF / 4];
                if value & 1 != 0 && code == 0x5AA5 {
                    self.efuse.regs[INT_RAW / 4] |= 1;
                }
                if value & 2 != 0 && code == 0x5A5A {
                    let block = (value >> 2 & 15) as usize;
                    self.report_feature(Unit::Efuse, "that burning eFuses lasts: the next start has a fresh chip");
                    self.efuse.burn(block.min(10));
                    self.efuse.regs[INT_RAW / 4] |= 2;
                }
            }
            INT_CLR => self.efuse.regs[INT_RAW / 4] &= !value,
            INT_RAW | INT_ST => {}
            PGM_DATA..=0x28 | 0x1C8..=0x1FC => self.efuse.regs[offset / 4] = value,
            _ => {} // what is read out is read only
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::bench;

    const EFUSE: u32 = 0x6000_7000;

    #[test]
    fn the_mac_address_reads_like_esp_efuse_mac_get_default_expects() {
        let (mut soc, mut mem) = bench::bare();
        let low = soc.read_word(&mut mem, EFUSE + 0x44).unwrap();
        let high = soc.read_word(&mut mem, EFUSE + 0x48).unwrap();
        assert_eq!(high & 0xFFFF, 0x3485); // an Espressif prefix
        assert_eq!(low >> 24, 0x18);
        assert_eq!(soc.read_word(&mut mem, EFUSE + 0x50).unwrap() >> 18 & 7, 2); // v0.2
    }

    #[test]
    fn burning_sets_bits_for_good() {
        let (mut soc, mut mem) = bench::bare();
        for (offset, value) in [(0x00, 0x0F), (0x1CC, 0x5A5A), (0x1D4, 2 | 3 << 2)] {
            soc.write_word(&mut mem, EFUSE + offset, value).unwrap();
        }
        soc.write_word(&mut mem, EFUSE, 0xF0).unwrap();
        soc.write_word(&mut mem, EFUSE + 0x1D4, 2 | 3 << 2).unwrap();
        assert_eq!(soc.read_word(&mut mem, EFUSE + 0x7C), Ok(0xFF));
        assert_eq!(soc.read_word(&mut mem, EFUSE + 0x1D8), Ok(2));
    }
}
