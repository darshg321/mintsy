//! ICM-42688-P driven like Betaflight's `accgyro_spi_icm426xx.c` drives it.
#![allow(clippy::unwrap_used)]
use board::Level;
use serde_json::json;
use testbench::{Bench, MS, US, part, resistor};

const PINS: [(&str, &str); 9] = [
    ("VDD", "+3V3"),
    ("VDDIO", "+3V3"),
    ("GND", "GND"),
    ("CS", "CS"),
    ("SCLK", "SCK"),
    ("SDI", "MOSI"),
    ("SDO", "MISO"),
    ("INT1", "INT1"),
    ("INT2", "INT2"),
];

fn bench(params: serde_json::Value) -> Bench {
    let mut bench = Bench::new(vec![part("U1", "ICM42688P", "ICM-42688-P", params, &PINS)]);
    bench.hz = 21_000_000;
    bench.drive("+3V3", 3.3);
    bench
}

/// `icm426xxSpiDetect` then `icm426xxGyroInit` at 8 kHz.
fn betaflight_init(b: &mut Bench) {
    b.wait(MS);
    b.write_reg(0x76, 0);
    b.write_reg(0x11, 1);
    b.wait(MS);
    b.write_reg(0x4E, 0);
    b.wait(MS);
    assert_eq!(b.read_reg(0x75), 0x47);
    b.write_reg(0x76, 0);
    b.write_reg(0x4E, 0);
    b.write_reg(0x76, 1);
    b.transfer(&[0x0C, 6]);
    b.transfer(&[0x0D, 36]);
    b.transfer(&[0x0E, 10 << 4]);
    b.write_reg(0x76, 2);
    b.transfer(&[0x03, 6 << 1]);
    b.transfer(&[0x04, 36]);
    b.transfer(&[0x05, 10 << 4]);
    b.write_reg(0x76, 0);
    b.write_reg(0x52, 0xFF);
    b.write_reg(0x14, 0b011); // INT1 pulsed, push-pull, active high
    b.write_reg(0x63, 0);
    b.write_reg(0x65, 1 << 3);
    let config = b.read_reg(0x64);
    assert_eq!(config, 0x10);
    b.write_reg(0x64, (config & !(1 << 4)) | 1 << 6 | 1 << 5);
    let config = b.read_reg(0x4D);
    assert_eq!(config, 0x91);
    b.write_reg(0x4D, (config & !0xC0) | 0x40);
    b.write_reg(0x4E, 0x0F);
    b.wait(MS);
    b.write_reg(0x4F, 3);
    b.wait(15 * MS);
    b.write_reg(0x50, 3);
    b.wait(15 * MS);
}

fn words(bytes: &[u8]) -> Vec<f64> {
    bytes.as_chunks::<2>().0.iter().map(|w| f64::from(i16::from_be_bytes(*w))).collect()
}

#[test]
fn betaflight_reads_what_was_set() {
    let mut b = bench(json!({}));
    betaflight_init(&mut b);
    b.fabric.set("U1", "gyro_dps", &json!([100.0, -250.5, 1999.0])).unwrap();
    b.fabric.set("U1", "accel_g", &json!([0.5, -1.0, 3.25])).unwrap();
    b.fabric.set("U1", "temperature_c", &json!(41.0)).unwrap();
    b.wait(MS);
    // mpuGyroReadSPI in DMA mode: address TEMP_DATA1, 14 data bytes
    let mut request = [0xFF; 15];
    request[0] = 0x1D | 0x80;
    let data = words(&b.transfer(&request)[1..]);
    assert!((data[0] / 132.48 + 25.0 - 41.0).abs() < 0.01);
    for (raw, g) in data[1..4].iter().zip([0.5, -1.0, 3.25]) {
        assert!((raw / 2048.0 - g).abs() < 1e-3, "{raw}");
    }
    for (raw, dps) in data[4..].iter().zip([100.0, -250.5, 1999.0]) {
        assert!((raw * 2000.0 / 32768.0 - dps).abs() < 0.04, "{raw}");
    }
    assert!(b.fabric.findings().iter().all(|f| !f.kind.name().starts_with("imu")), "{:?}", b.fabric.findings());
}

#[test]
fn data_ready_runs_at_8_khz() {
    let mut b = bench(json!({}));
    betaflight_init(&mut b);
    b.edges("INT1", Level::High);
    b.wait(100 * MS);
    assert_eq!(b.edges("INT1", Level::High), 800);
    // 8 us pulses: find one and look inside and after it
    while b.level("INT1") == Level::Low {
        b.wait(US);
    }
    b.wait(6 * US);
    assert_eq!(b.level("INT1"), Level::High);
    b.wait(3 * US);
    assert_eq!(b.level("INT1"), Level::Low);
    assert_eq!(b.state("U1")["gyro_odr_hz"], json!(8000.0));
}

/// The default 100 us pulse and 100 us gap do not fit in 125 us, as 14.50 warns: every other interrupt is lost.
#[test]
fn slow_pulses_drop_interrupts_at_8_khz() {
    let mut b = bench(json!({}));
    betaflight_init(&mut b);
    b.write_reg(0x64, 0);
    b.wait(MS);
    b.edges("INT1", Level::High);
    b.wait(100 * MS);
    assert_eq!(b.edges("INT1", Level::High), 400);
}

#[test]
fn latched_interrupt_on_int2_clears_on_read() {
    let mut parts = vec![part("U1", "ICM42688P", "", json!({}), &PINS)];
    parts.push(resistor("R1", 10e3, "INT2", "+3V3"));
    let mut b = Bench::new(parts);
    b.drive("+3V3", 3.3);
    b.wait(2 * MS);
    b.write_reg(0x14, 0b10_0000); // INT2 latched, open drain, active low
    b.write_reg(0x68, 1 << 3); // data ready to INT2
    b.write_reg(0x64, 0x60);
    b.write_reg(0x4E, 0x0F); // 1 kHz default rate
    assert_eq!(b.level("INT2"), Level::High);
    b.wait(35 * MS);
    assert_eq!(b.level("INT2"), Level::Low);
    b.transfer(&[0x1F | 0x80; 13]); // reading data does not clear it with INT_CONFIG0 = 0
    assert_eq!(b.level("INT2"), Level::Low);
    assert_eq!(b.read_reg(0x2D) & 0x08, 0x08);
    assert_eq!(b.level("INT2"), Level::High);
    assert_eq!(b.read_reg(0x2D), 0);
    b.write_reg(0x63, 0b10 << 4); // clear on sensor register read
    b.wait(MS);
    assert_eq!(b.level("INT2"), Level::Low);
    b.read_reg(0x2D);
    assert_eq!(b.level("INT2"), Level::Low);
    b.transfer(&[0x25 | 0x80, 0]);
    assert_eq!(b.level("INT2"), Level::High);
}

#[test]
fn reset_takes_time_and_restores_defaults() {
    let mut b = bench(json!({}));
    assert_eq!(b.read_reg(0x75), 0, "no register access right after power-up");
    betaflight_init(&mut b);
    assert_eq!(b.read_reg(0x4F), 3);
    b.write_reg(0x11, 1);
    assert_eq!(b.read_reg(0x75), 0);
    b.wait(MS);
    assert_eq!(b.read_reg(0x75), 0x47);
    assert_eq!(b.read_reg(0x4F), 0x06);
    assert_eq!(b.read_reg(0x2D), 0x10, "reset done flag");
    assert_eq!(b.transfer(&[0x25 | 0x80, 0, 0])[1..], [0x80, 0x00], "no sample yet");
    // the reset released the push-pull interrupt pin
    assert_eq!(b.level("INT1"), Level::Floating);
}

#[test]
fn scales_banks_and_offsets() {
    let mut b = bench(json!({}));
    betaflight_init(&mut b);
    b.write_reg(0x4F, 3 << 5 | 3); // 250 dps
    b.write_reg(0x50, 3 << 5 | 3); // 2 g
    b.write_reg(0x76, 4);
    b.write_reg(0x77, 32); // X gyro offset +1 dps
    b.write_reg(0x7F, 0x30); // Z accel offset -0.104 g
    b.write_reg(0x7E, 0xF0);
    assert_eq!(b.read_reg(0x7F), 0x30);
    b.write_reg(0x76, 0);
    assert_eq!(b.read_reg(0x7F), 0, "bank 0 is separate");
    b.fabric.set("U1", "gyro_dps", &json!([10, 0, -300])).unwrap();
    b.wait(MS);
    let data = words(&b.transfer(&[0x1F | 0x80, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])[1..]);
    assert_eq!(data[2], (0.896_f64 * 16384.0).round());
    assert_eq!(data[3], (11.0_f64 * 131.072).round());
    assert_eq!(data[5], -32766.0, "clipped, and never the invalid code -32768");
}

#[test]
fn fifo_packets() {
    let mut b = bench(json!({}));
    betaflight_init(&mut b);
    b.write_reg(0x4F, 6);
    b.write_reg(0x50, 6);
    b.write_reg(0x5F, 3);
    b.write_reg(0x60, 64); // watermark: four packets
    b.write_reg(0x16, 1 << 6);
    b.wait(10 * MS + 500 * US);
    let status = b.transfer(&[0x2D | 0x80, 0, 0, 0]);
    let count = usize::from(u16::from_be_bytes([status[2], status[3]]));
    assert!(status[1] & 0x04 != 0 && (160..=176).contains(&count) && count % 16 == 0, "{status:?}");
    let packet = b.transfer(&[&[0x30 | 0x80][..], &[0; 16]].concat())[1..].to_vec();
    assert_eq!(packet[0], 0x68);
    assert_eq!(words(&packet[1..7]), [0.0, 0.0, 2048.0]);
    b.write_reg(0x4B, 2); // flush
    assert_eq!(b.transfer(&[0x2E | 0x80, 0, 0])[1..], [0, 0]);
    assert_eq!(b.read_reg(0x30), 0xFF);
    b.wait(200 * MS);
    let count = b.transfer(&[0x2E | 0x80, 0, 0]);
    assert_eq!(u16::from_be_bytes([count[1], count[2]]), 2032, "6.3: 2 KB less one packet, the newest ones");
    let lost = b.transfer(&[0x6C | 0x80, 0, 0]);
    let lost = u16::from_le_bytes([lost[1], lost[2]]);
    assert!((70..=76).contains(&lost), "200 packets for 127 places, low byte first (14.55, 14.56): {lost}");
}

fn finding_codes(b: &Bench) -> Vec<&'static str> {
    b.fabric.findings().iter().map(|f| f.kind.name()).collect()
}

/// 6.1 packet 4 (pages 36 and 38), 6.4 and 12.8 (page 58): 20-bit data at fixed ranges. The upper 18 bits are 8192 LSB/g,
/// the upper 19 bits 131 LSB/dps, and the first 16 bits are what the data registers would say at 16 g and 2000 dps.
#[test]
fn high_resolution_fifo_packets() {
    let mut b = bench(json!({}));
    betaflight_init(&mut b);
    b.write_reg(0x4F, 3 << 5 | 6); // 250 dps and 2 g do not apply to these packets
    b.write_reg(0x50, 3 << 5 | 6);
    b.write_reg(0x5F, 0x10);
    b.write_reg(0x4C, 0x70); // count in records
    b.fabric.set("U1", "gyro_dps", &json!([-1500.0, 0.03, 100.0])).unwrap();
    b.fabric.set("U1", "accel_g", &json!([-7.5, 0.0, 12.0])).unwrap();
    b.fabric.set("U1", "temperature_c", &json!(35.0)).unwrap();
    b.write_reg(0x16, 1 << 6);
    b.wait(5 * MS + 500 * US);
    let count = b.transfer(&[0x2E | 0x80, 0, 0]);
    assert!((5..=6).contains(&count[2]), "{count:?}");
    let packet = b.transfer(&[&[0x30 | 0x80][..], &[0; 21]].concat())[1..].to_vec();
    assert_eq!((packet[0], packet[20]), (0x78, 0x78), "20 bytes per packet");
    let wide = |at: usize, low: u8| {
        f64::from((i32::from(packet[at]) << 24 | i32::from(packet[at + 1]) << 16 | i32::from(low) << 12) >> 12)
    };
    for (axis, (g, dps)) in [(-7.5, -1500.0), (0.0, 0.03), (12.0, 100.0)].into_iter().enumerate() {
        let accel = wide(1 + 2 * axis, packet[17 + axis] >> 4);
        let gyro = wide(7 + 2 * axis, packet[17 + axis] & 0xF);
        assert!((accel / 4.0 / 8192.0 - g).abs() < 1e-4 && accel % 4.0 == 0.0, "{accel}");
        assert!((gyro / 2.0 / 131.072 - dps).abs() < 0.0039 && gyro % 2.0 == 0.0, "{gyro}");
    }
    assert_eq!(i16::from_be_bytes([packet[13], packet[14]]), 1325, "16-bit temperature at 132.48 LSB per degree");
}

/// 14.34 bit 4 and 14.42 bit 2: little-endian data as `ArduPilot` reads it, and time since the last sample.
#[test]
fn fifo_byte_order_and_delta_timestamps() {
    let mut b = bench(json!({}));
    betaflight_init(&mut b);
    b.write_reg(0x4F, 6);
    b.write_reg(0x50, 6);
    b.write_reg(0x4C, 0xC0);
    b.write_reg(0x54, 0x25);
    b.write_reg(0x5F, 7);
    b.write_reg(0x16, 2 << 6);
    b.wait(3 * MS);
    let packet = b.transfer(&[&[0x30 | 0x80][..], &[0; 16]].concat())[1..].to_vec();
    assert_eq!(packet[5..7], 2048_i16.to_le_bytes());
    let delta = u16::from_le_bytes([packet[14], packet[15]]);
    assert_eq!(delta, 937, "12.7: 1 ms reads as 937 or 938");
    b.write_reg(0x54, 0x22);
    b.write_reg(0x4B, 2);
    b.wait(2 * MS);
    let packet = b.transfer(&[&[0x30 | 0x80][..], &[0; 16]].concat())[1..].to_vec();
    assert_eq!(packet[14..], [0, 0], "TMST_EN off");
}

/// 14.45 bit 6: without `FIFO_RESUME_PARTIAL_RD` a packet has to be read in one go.
#[test]
fn a_fifo_packet_read_in_pieces_starts_again() {
    let mut b = bench(json!({}));
    betaflight_init(&mut b);
    b.write_reg(0x5F, 3);
    b.write_reg(0x16, 1 << 6);
    b.wait(MS);
    b.write_reg(0x16, 2 << 6);
    b.write_reg(0x4E, 0);
    let first = b.transfer(&[0x30 | 0x80, 0, 0, 0, 0, 0, 0, 0])[1..].to_vec();
    assert_eq!(first, [0x68, 0, 0, 0, 0, 0x08, 0x00]);
    assert_eq!(b.read_reg(0x30), 0x68);
    b.write_reg(0x5F, 0x43);
    b.transfer(&[0x30 | 0x80, 0, 0, 0, 0, 0]);
    assert_eq!(b.read_reg(0x30), 0x08, "resumed at accel Z");
}

/// A latched interrupt is waiting when the firmware goes over to pulses.
#[test]
fn changing_from_latched_to_pulsed_keeps_interrupts_coming() {
    let mut b = bench(json!({}));
    betaflight_init(&mut b);
    b.write_reg(0x14, 0b111);
    b.wait(MS);
    assert_eq!(b.level("INT1"), Level::High);
    b.write_reg(0x14, 0b011);
    b.edges("INT1", Level::High);
    b.wait(10 * MS);
    assert_eq!(b.edges("INT1", Level::High), 80);
}

/// 14.34 `UI_SIFS_CFG` = 10b: after that the chip must not hear SPI any more.
#[test]
fn switching_spi_off_works_both_ways() {
    let mut b = bench(json!({}));
    b.wait(2 * MS);
    b.write_reg(0x4C, 0x32);
    assert_eq!(b.read_reg(0x75), 0xFF);
    b.write_reg(0x4C, 0x30);
    assert_eq!(b.read_reg(0x75), 0xFF, "the write that would switch it on again is not heard");
}

#[test]
fn firmware_mistakes_are_reported() {
    // talking to it right after power-up (table 4: 1 ms)
    let mut b = bench(json!({}));
    b.write_reg(0x4E, 0x0F);
    assert_eq!(finding_codes(&b), ["silent"]);
    // low power accelerometer at the 1 kHz default (14.38)
    let mut b = bench(json!({}));
    b.wait(MS);
    b.write_reg(0x4E, 0x02);
    assert_eq!(finding_codes(&b), ["signal"]);
    b.wait(MS);
    // gyro on for 20 ms only (14.36)
    let mut b = bench(json!({}));
    b.wait(MS);
    b.write_reg(0x4E, 0x0C);
    b.wait(20 * MS);
    b.write_reg(0x4E, 0);
    assert_eq!(finding_codes(&b), ["signal"]);
    // tap detection is not part of the model
    b.write_reg(0x56, 0xC2);
    assert!(b.found("library"));
    // interrupts routed only after the sensors run, INT_ASYNC_RESET left at 1 (12.6)
    let mut b = bench(json!({}));
    b.wait(MS);
    b.write_reg(0x4E, 0x0F);
    b.wait(50 * MS);
    b.write_reg(0x65, 1 << 3);
    b.wait(2 * MS);
    assert_eq!(finding_codes(&b), ["signal"]);
    // that one does not hide what comes after it: a register right after a sensor was switched on (14.36)
    b.write_reg(0x4E, 0);
    b.wait(50 * MS);
    b.write_reg(0x4E, 0x0F);
    b.write_reg(0x65, 1 << 3);
    assert_eq!(finding_codes(&b), ["signal"; 2]);
}

/// Table 9: reserved pads go to GND or nowhere.
#[test]
fn a_reserved_pad_on_the_supply_is_reported() {
    let with = |net| {
        let mut pins = PINS.to_vec();
        pins.extend([("RESV", net), ("RESV", "")]);
        let mut b = Bench::new(vec![part("U1", "ICM42688P", "", json!({}), &pins)]);
        b.drive("+3V3", 3.3);
        b.wait(2 * MS);
        assert_eq!(b.read_reg(0x75), 0x47);
        b.found("conflict")
    };
    assert!(with("+3V3") && !with("GND"));
}

#[test]
fn i2c_works_with_cs_high() {
    let mut parts = vec![part("U1", "ICM42688P", "", json!({}), &PINS)];
    parts.push(resistor("R1", 4.7e3, "SCK", "+3V3"));
    parts.push(resistor("R2", 4.7e3, "MOSI", "+3V3"));
    let mut b = Bench::new(parts);
    b.drive("+3V3", 3.3);
    b.wait(2 * MS);
    assert_eq!(b.i2c_read(0x68, 0x75, 1), None, "AP_AD0 floats");
    assert!(b.found("level"));
    b.drive("MISO", 3.3);
    assert_eq!(b.i2c_read(0x68, 0x75, 1), None);
    assert_eq!(b.i2c_read(0x69, 0x75, 1), Some(vec![0x47]));
    assert!(b.i2c_write(0x69, &[0x4F, 0x23, 0x43])); // burst write: GYRO_CONFIG0 and ACCEL_CONFIG0
    assert_eq!(b.i2c_read(0x69, 0x4F, 2), Some(vec![0x23, 0x43]));
    b.drive("CS", 0.0);
    assert_eq!(b.i2c_read(0x69, 0x75, 1), None, "CS low means SPI");
}

#[test]
fn noise_is_repeatable_and_realistic() {
    let run = |params| {
        let mut b = bench(params);
        betaflight_init(&mut b);
        let samples: Vec<f64> = (0..4000)
            .map(|_| {
                b.wait(125 * US);
                words(&b.transfer(&[0x25 | 0x80, 0, 0])[1..])[0]
            })
            .collect();
        samples
    };
    let first = run(json!({ "noise": true }));
    assert_eq!(first, run(json!({ "noise": true })));
    let sigma = (first.iter().map(|v| (v * 2000.0 / 32768.0).powi(2)).sum::<f64>() / first.len() as f64).sqrt();
    // 0.0028 dps/sqrt(Hz) over 258 Hz is 0.045 dps, plus rounding to 0.061 dps steps
    assert!((0.035..0.065).contains(&sigma), "{sigma}");
    assert!(run(json!({})).iter().all(|v| *v == 0.0));
}

#[test]
fn wiring_faults_silence_it() {
    // no supply
    let mut b = Bench::new(vec![part("U1", "ICM42688P", "", json!({}), &PINS)]);
    b.wait(5 * MS);
    assert_eq!(b.read_reg(0x75), 0xFF);
    // only one of the two supplies
    let mut pins = PINS;
    pins[1].1 = "+1V8";
    let mut b = Bench::new(vec![part("U1", "ICM42688P", "", json!({}), &pins)]);
    b.drive("+3V3", 3.3);
    b.wait(5 * MS);
    assert_eq!(b.read_reg(0x75), 0xFF);
    b.drive("+1V8", 1.8);
    b.wait(5 * MS);
    assert_eq!(b.read_reg(0x75), 0x47);
    // CS cut
    let mut pins = PINS;
    pins[3].1 = "";
    let mut b = Bench::new(vec![part("U1", "ICM42688P", "", json!({}), &pins)]);
    b.drive("+3V3", 3.3);
    b.wait(5 * MS);
    assert_eq!(b.read_reg(0x75), 0xFF);
    // clock and data swapped
    let mut pins = PINS;
    (pins[4].1, pins[5].1) = ("MOSI", "SCK");
    let mut b = Bench::new(vec![part("U1", "ICM42688P", "", json!({}), &pins)]);
    b.drive("+3V3", 3.3);
    b.wait(5 * MS);
    assert_eq!(b.read_reg(0x75), 0xFF);
}

#[test]
fn losing_power_stops_the_interrupts() {
    let mut b = bench(json!({}));
    betaflight_init(&mut b);
    b.drive("+3V3", 0.0);
    b.edges("INT1", Level::High);
    b.wait(20 * MS);
    assert_eq!(b.edges("INT1", Level::High), 0);
    assert_eq!(b.fabric.next_event(), None);
    b.drive("+3V3", 3.3);
    betaflight_init(&mut b);
    b.wait(10 * MS);
    assert!(b.edges("INT1", Level::High) >= 80);
}

/// Table 8: at most 0.5 V above VDDIO.
#[test]
fn a_3v3_bus_on_1v8_io_is_reported() {
    let mut pins = PINS;
    pins[1].1 = "+1V8";
    let with = |vddio: f64| {
        let mut b = Bench::new(vec![part("U1", "ICM42688P", "", json!({}), &pins)]);
        b.drive("+3V3", 3.3);
        b.drive("+1V8", vddio);
        b.wait(5 * MS);
        b.found("limits")
    };
    assert!(with(1.8) && !with(3.0));
}

/// 9.6 and 14.1: modes 0 and 3, unless `SPI_MODE` says 1 and 2.
#[test]
fn the_wrong_spi_mode_reads_garbage() {
    let who = |mode: u8, config: Option<u8>| {
        let mut b = bench(json!({}));
        b.wait(2 * MS);
        if let Some(value) = config {
            b.write_reg(0x11, value);
        }
        b.mode = mode;
        (b.read_reg(0x75), b.found("signal"))
    };
    assert_eq!([0, 3].map(|mode| who(mode, None)), [(0x47, false); 2]);
    assert_eq!([1, 2].map(|mode| who(mode, Some(0x10))), [(0x47, false); 2]);
    let wrong = [1, 2].map(|mode| who(mode, None));
    assert!(wrong.iter().all(|(id, found)| *id != 0x47 && *found), "{wrong:?}");
}
