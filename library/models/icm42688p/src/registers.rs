//! Register map of the ICM-42688-P, chapters 13 to 17, and the tables behind some of its fields.
use board::Ns;

const US: Ns = 1_000;
const MS: Ns = 1_000_000;

// User bank 0 (13.1)
pub(super) const DEVICE_CONFIG: u8 = 0x11;
pub(super) const INT_CONFIG: u8 = 0x14;
pub(super) const FIFO_CONFIG: u8 = 0x16;
pub(super) const TEMP_DATA1: u8 = 0x1D;
pub(super) const ACCEL_DATA_X1: u8 = 0x1F;
pub(super) const GYRO_DATA_Z0: u8 = 0x2A;
pub(super) const INT_STATUS: u8 = 0x2D;
pub(super) const FIFO_COUNTH: u8 = 0x2E;
pub(super) const FIFO_COUNTL: u8 = 0x2F;
pub(super) const FIFO_DATA: u8 = 0x30;
pub(super) const INT_STATUS3: u8 = 0x38;
pub(super) const SIGNAL_PATH_RESET: u8 = 0x4B;
pub(super) const INTF_CONFIG0: u8 = 0x4C;
pub(super) const PWR_MGMT0: u8 = 0x4E;
pub(super) const GYRO_CONFIG0: u8 = 0x4F;
pub(super) const ACCEL_CONFIG0: u8 = 0x50;
pub(super) const GYRO_ACCEL_CONFIG0: u8 = 0x52;
pub(super) const TMST_CONFIG: u8 = 0x54;
const APEX_CONFIG0: u8 = 0x56;
const SMD_CONFIG: u8 = 0x57;
pub(super) const FIFO_CONFIG1: u8 = 0x5F;
pub(super) const FIFO_CONFIG2: u8 = 0x60;
pub(super) const FIFO_CONFIG3: u8 = 0x61;
pub(super) const INT_CONFIG0: u8 = 0x63;
pub(super) const INT_CONFIG1: u8 = 0x64;
pub(super) const INT_SOURCE0: u8 = 0x65;
const INT_SOURCE1: u8 = 0x66;
pub(super) const INT_SOURCE3: u8 = 0x68;
const INT_SOURCE4: u8 = 0x69;
pub(super) const FIFO_LOST_PKT0: u8 = 0x6C;
pub(super) const FIFO_LOST_PKT1: u8 = 0x6D;
const SELF_TEST_CONFIG: u8 = 0x70;
pub(super) const WHO_AM_I: u8 = 0x75;
pub(super) const REG_BANK_SEL: u8 = 0x76;
// User bank 1 (13.2)
pub(super) const TMSTVAL0: usize = 0x62;
pub(super) const INTF_CONFIG4: usize = 0x7A;
pub(super) const INTF_CONFIG5: usize = 0x7B;

// INT_STATUS bits; INT_SOURCE0 and INT_SOURCE3 use the same positions.
pub(super) const RESET_DONE: u8 = 1 << 4;
pub(super) const DATA_READY: u8 = 1 << 3;
pub(super) const FIFO_THRESHOLD: u8 = 1 << 2;
pub(super) const FIFO_FULL: u8 = 1 << 1;

/// Non-zero reset values: bank, address, value (chapters 14 to 17).
#[rustfmt::skip]
pub(super) const DEFAULTS: [(usize, u8, u8); 46] = [
    (0, 0x13, 0x05), (0, 0x1D, 0x80), (0, 0x1F, 0x80), (0, 0x21, 0x80), (0, 0x23, 0x80), (0, 0x25, 0x80),
    (0, 0x27, 0x80), (0, 0x29, 0x80), (0, 0x30, 0xFF), (0, 0x34, 0x04), (0, 0x4C, 0x30), (0, 0x4D, 0x91),
    (0, 0x4F, 0x06), (0, 0x50, 0x06), (0, 0x51, 0x16), (0, 0x52, 0x11), (0, 0x53, 0x0D), (0, 0x54, 0x23),
    (0, 0x56, 0x82), (0, 0x62, 0x10), (0, 0x64, 0x10), (0, 0x65, 0x10), (0, 0x75, 0x47),
    (1, 0x03, 0x80), (1, 0x0B, 0xA0), (1, 0x0C, 0x0D), (1, 0x0D, 0xAA), (1, 0x0E, 0x80), (1, 0x13, 0x11),
    (1, 0x7A, 0x83), (1, 0x7C, 0x5F),
    (2, 0x03, 0x30), (2, 0x04, 0x40), (2, 0x05, 0x62),
    (4, 0x40, 0xA2), (4, 0x41, 0x85), (4, 0x42, 0x51), (4, 0x43, 0xA4), (4, 0x44, 0x8C), (4, 0x45, 0x5C),
    (4, 0x46, 0x45), (4, 0x47, 0x5B),
    // Factory trim, "individual" in the datasheet: notch filter around 27 kHz.
    (1, 0x0F, 0x40), (1, 0x10, 0x42), (1, 0x11, 0x3E), (1, 0x12, 0x07),
];

/// 14.37 and 14.38. Reserved codes keep the default rate.
pub(super) fn odr_period(code: u8) -> Ns {
    match code & 0x0F {
        1 => 31_250,
        2 => 62_500,
        3 => 125 * US,
        4 => 250 * US,
        5 => 500 * US,
        7 => 5 * MS,
        8 => 10 * MS,
        9 => 20 * MS,
        10 => 40 * MS,
        11 => 80 * MS,
        12 => 160 * MS,
        13 => 320 * MS,
        14 => 640 * MS,
        15 => 2 * MS,
        _ => MS,
    }
}

/// A sensor that is on at a rate its mode does not have (14.37, 14.38, 12.1), in words.
pub(super) fn unsupported_rate(power: u8, gyro_config: u8, accel_config: u8) -> Option<&'static str> {
    let (gyro, accel) = (gyro_config & 0x0F, accel_config & 0x0F);
    if power >> 2 & 3 == 3 && matches!(gyro, 0 | 12..=14) {
        return Some("the gyro runs at a reserved data rate");
    }
    match power & 3 {
        2 if accel <= 6 => Some("the accelerometer runs in low power mode at more than 500 Hz"),
        3 if matches!(accel, 0 | 12..=14) => Some("the accelerometer runs in low noise mode at less than 12.5 Hz"),
        _ => None,
    }
}

/// Noise bandwidth left by the UI filter (5.5, pages 30 to 32) and the anti-alias filter (5.3), for the noise level only.
pub(super) fn bandwidth(period: Ns, ui_code: u8, aaf_code: u8, aaf_off: bool) -> f64 {
    let odr = 1e9 / period as f64;
    let wide = odr.max(400.0);
    let ui = match ui_code & 0x0F {
        _ if odr >= 2000.0 => 0.2756 * odr, // the tables have one figure for all settings here
        0 => 0.551 * odr,
        1 => wide / 4.0,
        2 => wide / 5.0,
        3 => wide / 8.0,
        4 => wide / 10.0,
        5 => wide / 16.0,
        6 => wide / 20.0,
        7 => wide / 40.0,
        15 => 0.2756 * (8.0 * odr).max(200.0),
        _ => 0.2756 * wide,
    };
    let code = f64::from(aaf_code & 0x3F);
    // Fits the table of 5.3 (pages 27 and 28) within 4 %.
    let aaf = if aaf_off { f64::INFINITY } else { 42.0 * code + 0.337 * code * (code - 1.0) };
    ui.min(aaf).max(1.0)
}

/// Two's complement offset, 5.4.
pub(super) fn twelve_bits(high: u8, low: u8) -> f64 {
    let value = (i32::from(high & 0x0F) << 8 | i32::from(low)) << 20 >> 20;
    f64::from(value)
}

/// What a register write switches on that this model leaves out, so that nobody debugs their board over it.
pub(super) fn not_simulated(bank: usize, address: u8, value: u8) -> Option<&'static str> {
    match (bank, address) {
        (0, APEX_CONFIG0) if value & 0x78 != 0 => Some("the motion functions (tap, pedometer, tilt, raise to wake)"),
        (0, SMD_CONFIG) if value & 0x03 != 0 => Some("significant motion detection"),
        (0, INT_SOURCE1 | INT_SOURCE4) if value & 0x0F != 0 => Some("the motion interrupts"),
        (0, SELF_TEST_CONFIG) if value & 0x3F != 0 => Some("the self-test"),
        (1, 0x7B) if value & 0b110 == 0b010 => Some("frame synchronisation (FSYNC)"),
        (1, 0x7B) if value & 0b110 == 0b100 => Some("the external clock input (CLKIN); the internal clock stays in use"),
        _ => None,
    }
}
