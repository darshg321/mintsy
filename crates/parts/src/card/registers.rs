//! The registers a card describes itself with, specification chapter 5.
use super::crc::crc7;

/// Sets bits `high..=low` of a 128-bit register, numbered as in the specification: 127 is the first bit sent.
fn put(register: &mut [u8; 16], high: usize, low: usize, value: u32) {
    for bit in low..=high {
        if value >> (bit - low) & 1 == 1 {
            register[15 - bit / 8] |= 1 << (bit % 8);
        }
    }
}

/// Table 5-2. The maker's number 0x53 is not given to anybody.
pub fn cid(serial: u32) -> [u8; 16] {
    let mut cid = [0; 16];
    cid[0] = 0x53;
    cid[1..3].copy_from_slice(b"BS"); // OEM
    cid[3..8].copy_from_slice(b"SIMSD"); // product name
    cid[8] = 0x10; // revision 1.0
    cid[9..13].copy_from_slice(&serial.to_be_bytes());
    put(&mut cid, 19, 8, 26 << 4 | 1); // January 2026
    cid[15] = crc7(&cid[..15]);
    cid
}

/// Classes 0, 2, 4, 5, 7, 8 and 10, as tables 5-4 and 5-16 ask for.
const CLASSES: u32 = 0b0101_1011_0101;

/// Table 5-16 for high capacity cards, table 5-4 for the others. `sectors` of 512 bytes.
pub fn csd(sectors: u64, high_capacity: bool) -> [u8; 16] {
    let mut csd = [0; 16];
    let mut set = |high, low, value| put(&mut csd, high, low, value);
    set(103, 96, 0x32); // 25 MHz
    set(95, 84, CLASSES);
    set(46, 46, 1); // single blocks can be erased
    set(45, 39, 0x7F);
    set(28, 26, 2); // writing takes four times as long as reading
    if high_capacity {
        set(127, 126, 1);
        set(119, 112, 0x0E);
        set(83, 80, 9);
        set(69, 48, (sectors / 1024).saturating_sub(1) as u32); // units of 512 kB
        set(25, 22, 9);
    } else {
        // (C_SIZE + 1) * 2^(C_SIZE_MULT + 2) blocks of 2^READ_BL_LEN bytes: 2 GB need blocks of 1024
        let length = if sectors > 2 << 20 { 10 } else { 9 };
        let blocks = sectors >> (length - 9);
        let factor = (0..7).find(|n| blocks >> (n + 2) <= 4096).unwrap_or(7);
        set(119, 112, 0x26); // 1.5 ms
        set(83, 80, length);
        set(79, 79, 1); // parts of blocks can be read
        set(73, 62, ((blocks >> (factor + 2)) as u32).saturating_sub(1));
        set(61, 50, 0xFFF); // supply currents: 100 mA and 200 mA at most
        set(49, 47, factor);
        set(25, 22, length);
    }
    csd[15] = crc7(&csd[..15]);
    csd
}

/// SCR, table 5-17: version 2.00, one and four data lines.
pub fn scr(high_capacity: bool) -> [u8; 8] {
    [0x02, if high_capacity { 0x35 } else { 0x25 }, 0, 0, 0, 0, 0, 0]
}

/// The voltages it runs on, 2.7 to 3.6 V, table 5-1.
pub const OCR_VOLTS: u32 = 0x00FF_8000;

#[cfg(test)]
mod tests {
    use super::*;

    fn bits(register: &[u8; 16], high: usize, low: usize) -> u64 {
        (u128::from_be_bytes(*register) >> low) as u64 & ((1 << (high - low + 1)) - 1)
    }

    #[test]
    fn the_capacity_comes_back_out() {
        for gigabytes in [2_u64, 4, 8, 32] {
            let sectors = gigabytes << 21;
            let csd = csd(sectors, true);
            assert_eq!((csd[0], csd[1], csd[3]), (0x40, 0x0E, 0x32));
            assert_eq!((bits(&csd, 69, 48) + 1) * 1024, sectors);
            assert_eq!(bits(&csd, 95, 84), 0x5B5);
        }
        for megabytes in [8_u64, 32, 256, 1024, 2048] {
            let sectors = megabytes << 11;
            let csd = csd(sectors, false);
            let block = 1 << bits(&csd, 83, 80);
            // the formulas under "C_SIZE" in 5.3.2
            let bytes = (bits(&csd, 73, 62) + 1) * (1 << (bits(&csd, 49, 47) + 2)) * block;
            assert_eq!(bytes, megabytes << 20, "{megabytes} MB");
        }
    }
}
