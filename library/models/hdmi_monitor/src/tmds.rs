//! The characters of a TMDS link: ten bits for eight, for two sync levels, or for four bits of a data packet (DVI 1.0, section
//! 3; HDMI 1.3a, section 5.4).

/// The control characters for the levels 0 to 3 of C1 and C0 (DVI 1.0, section 3.2.2).
pub const CONTROL: [u16; 4] = [0x354, 0x0AB, 0x154, 0x2AB];
/// TERC4 characters for the numbers 0 to 15 (HDMI 1.3a, section 5.4.3).
const PACKET: [u16; 16] = [
    0x29C, 0x263, 0x2E4, 0x2E2, 0x171, 0x11E, 0x18E, 0x13C, 0x2CC, 0x139, 0x19C, 0x2C6, 0x28E, 0x271, 0x163, 0x2C3,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Character {
    /// C0 is bit 0, C1 bit 1.
    Control(u8),
    Data(u8),
}

/// A pixel value to its character and back; the character also depends on how many ones went before, which a receiver ignores.
pub struct Table([Character; 1024]);

impl Default for Table {
    fn default() -> Self {
        Self(std::array::from_fn(|code| decode(code as u16)))
    }
}

impl Table {
    #[inline]
    pub fn character(&self, code: u16) -> Character {
        self.0[usize::from(code & 0x3FF)]
    }
}

fn decode(code: u16) -> Character {
    if let Some(level) = CONTROL.iter().position(|control| *control == code) {
        return Character::Control(level as u8);
    }
    let bits = if code >> 9 & 1 == 1 { !code } else { code } as u8;
    // each bit was joined with the one before, by exclusive or if bit 8 is set
    let joined = bits ^ bits << 1;
    let low = joined & 1;
    let rest = if code >> 8 & 1 == 1 { joined } else { !joined } & 0xFE;
    Character::Data(rest | low)
}

/// The number behind a character of a data packet.
pub fn packet(code: u16) -> Option<u8> {
    PACKET.iter().position(|packet| *packet == code & 0x3FF).map(|number| number as u8)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The encoder of DVI 1.0, figure 3-5. `disparity` is what the characters before had more of ones than of zeros.
    pub fn encode(value: u8, disparity: &mut i32) -> u16 {
        let ones = value.count_ones();
        let inverts = ones > 4 || ones == 4 && value & 1 == 0;
        let mut bits = u16::from(value & 1);
        for i in 1..8 {
            let bit = (bits >> (i - 1) ^ u16::from(value) >> i) & 1;
            bits |= (if inverts { bit ^ 1 } else { bit }) << i;
        }
        let plain = !inverts;
        let balance = 2 * (bits & 0xFF).count_ones() as i32 - 8;
        let (flag, flip) = if *disparity == 0 || balance == 0 {
            (plain, !plain)
        } else {
            (plain, (*disparity > 0) == (balance > 0))
        };
        let body = if flip { !bits & 0xFF } else { bits & 0xFF };
        let code = body | u16::from(flag) << 8 | u16::from(flip) << 9;
        *disparity += 2 * code.count_ones() as i32 - 10;
        code
    }

    #[test]
    fn what_the_encoder_of_the_standard_makes_comes_back() {
        let table = Table::default();
        let mut disparity = 0;
        for round in 0..20_u32 {
            for value in 0..=255_u8 {
                let value = value.wrapping_mul(2 * round as u8 + 1);
                let code = encode(value, &mut disparity);
                assert_eq!(table.character(code), Character::Data(value));
                assert!(disparity.abs() <= 10, "{disparity}");
            }
        }
        for (level, code) in CONTROL.iter().enumerate() {
            assert_eq!(table.character(*code), Character::Control(level as u8));
        }
    }
}
