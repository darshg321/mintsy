//! The two checksums of SD cards, specification 4.5.

/// CRC7 with x^7 + x^3 + 1, as it stands in the upper seven bits of the last byte of a command. Bit 0 is the end bit.
pub fn crc7(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for byte in data {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 { crc << 1 ^ 0x12 } else { crc << 1 };
        }
    }
    crc | 1
}

/// CRC16 with x^16 + x^12 + x^5 + 1 over a data block.
pub fn crc16(data: &[u8]) -> u16 {
    // four bits at a time: a card moves thousands of blocks
    const TABLE: [u16; 16] = {
        let mut table = [0; 16];
        let mut n = 0;
        while n < 16 {
            let mut crc = (n as u16) << 12;
            let mut bit = 0;
            while bit < 4 {
                crc = if crc & 0x8000 != 0 { crc << 1 ^ 0x1021 } else { crc << 1 };
                bit += 1;
            }
            table[n] = crc;
            n += 1;
        }
        table
    };
    data.iter().fold(0, |crc: u16, byte| {
        let crc = crc << 4 ^ TABLE[usize::from(crc >> 12) ^ usize::from(byte >> 4)];
        crc << 4 ^ TABLE[usize::from(crc >> 12) ^ usize::from(byte & 15)]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The examples of specification 4.5.
    #[test]
    fn they_match_the_specification() {
        assert_eq!(crc7(&[0x40, 0, 0, 0, 0]), 0b1001010 << 1 | 1);
        assert_eq!(crc7(&[0x51, 0, 0, 0, 0]), 0b0101010 << 1 | 1);
        assert_eq!(crc7(&[0x11, 0, 0, 0x09, 0]), 0b0110011 << 1 | 1);
        assert_eq!(crc16(&[0xFF; 512]), 0x7FA1);
    }
}
