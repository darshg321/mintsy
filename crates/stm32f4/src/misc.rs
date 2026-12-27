//! CRC unit (RM0090 chapter 4) and random number generator (chapter 24).

#[derive(Debug)]
pub(crate) struct Crc {
    value: u32,
    spare: u32,
}

impl Crc {
    pub fn new() -> Self {
        Self { value: u32::MAX, spare: 0 }
    }

    pub fn read(&self, offset: u32) -> u32 {
        match offset {
            0x00 => self.value,
            0x04 => self.spare,
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u32, value: u32) {
        match offset {
            0x00 => {
                self.value ^= value;
                for _ in 0..32 {
                    let carry = self.value >> 31 != 0;
                    self.value = self.value << 1 ^ if carry { 0x04C1_1DB7 } else { 0 };
                }
            }
            0x04 => self.spare = value & 0xFF,
            0x08 if value & 1 != 0 => self.value = u32::MAX,
            _ => {}
        }
    }
}

/// Seeded, so that a run can be repeated exactly.
#[derive(Debug)]
pub(crate) struct Rng {
    cr: u32,
    state: u64,
}

impl Rng {
    pub fn new() -> Self {
        Self { cr: 0, state: 0x9E37_79B9_7F4A_7C15 }
    }

    pub fn read(&mut self, offset: u32, clock_ok: bool) -> u32 {
        let running = self.cr & 1 << 2 != 0;
        match offset {
            0x00 => self.cr,
            // DRDY, or CECS and CEIS when the 48 MHz clock is missing
            0x04 => match (running, clock_ok) {
                (true, true) => 1,
                (true, false) => 1 << 1 | 1 << 5,
                _ => 0,
            },
            0x08 if running && clock_ok => {
                // xorshift64*
                self.state ^= self.state >> 12;
                self.state ^= self.state << 25;
                self.state ^= self.state >> 27;
                (self.state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
            }
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u32, value: u32) {
        if offset == 0 {
            self.cr = value & 0xC;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_the_reference_value() {
        let mut crc = Crc::new();
        crc.write(0, 0);
        assert_eq!(crc.read(0), 0xC704_DD7B); // CRC-32/MPEG-2 of four zero bytes
        crc.write(8, 1);
        assert_eq!(crc.read(0), u32::MAX);
    }

    #[test]
    fn random_numbers_need_the_48_mhz_clock() {
        let mut rng = Rng::new();
        rng.write(0, 4);
        assert_eq!((rng.read(4, false) & 1, rng.read(8, false)), (0, 0));
        assert_eq!(rng.read(4, true), 1);
        assert_ne!(rng.read(8, true), rng.read(8, true));
    }
}
