//! Payloads written out field by field in the order of `msp.c`.
use super::*;

fn read<R: Reply>(payload: &[u8]) -> Option<R> {
    R::read(&mut Reader(payload))
}

fn join(parts: &[&[u8]]) -> Vec<u8> {
    parts.concat()
}

#[test]
fn versions_and_identity() {
    assert_eq!(read(&[0, 1, 49]), Some(ApiVersion { protocol: 0, major: 1, minor: 49 }));
    let version: FcVersion = read(b"\x1A\x0C\x02\x092026.12.2").expect("version");
    assert_eq!((version.year, version.month, version.patch, version.text.as_deref()), (26, 12, 2, Some("2026.12.2")));
    // API 1.46 and older stop after three bytes
    assert_eq!(read::<FcVersion>(&[4, 5, 1]).expect("version").text, None);
    assert_eq!(read(&[1, 0, 0, 0, 2, 0, 0, 0, 0xFF, 0, 0, 0x80]), Some(Uid([1, 2, 0x8000_00FF])));

    let info = join(&[
        b"F405",
        &[0, 0, 2, 0b11],
        b"\x09STM32F405",
        b"\x07MINIAIR",
        b"\x04DARS",
        &[0; 32],
        &[255, 2],
        &8000u16.to_le_bytes(),
        &1u32.to_le_bytes(),
        &[4, 1],
    ]);
    let board: BoardInfo = read(&info).expect("board");
    assert_eq!((board.identifier.as_str(), board.target.as_str(), board.board.as_str()), ("F405", "STM32F405", "MINIAIR"));
    assert_eq!((board.gyro_rate_hz, board.problems, board.spi_devices, board.i2c_devices), (8000, 1, 4, 1));
    assert_eq!(read::<BoardInfo>(&info[..40]), None);
}

#[test]
fn status() {
    let status = |sixth: [u8; 2]| {
        join(&[
            &125u16.to_le_bytes(),
            &0u16.to_le_bytes(),
            &0b10_0011u16.to_le_bytes(),
            &1u32.to_le_bytes(),
            &[1],
            &12u16.to_le_bytes(),
            &sixth,
            &[2, 0x80, 0x01],
            &[29],
            &(1u32 << 2 | 1 << 13).to_le_bytes(),
            &[1],
            &41u16.to_le_bytes(),
            &[4, 3, 0],
        ])
    };
    let plain: Status = read(&status([0, 0])).expect("status");
    assert_eq!((plain.cycle_us, plain.load_percent, plain.pid_profile), (125, 12, 1));
    assert!(plain.has(Status::GYRO) && plain.has(Status::ACC) && plain.has(Status::BARO) && !plain.has(Status::GPS));
    assert_eq!(plain.mode_flags, 1 | 1 << 39 | 1 << 40);
    assert!(plain.armed() && plain.reboot_required);
    assert_eq!(plain.arming_blockers(), ["RXLOSS", "CLI"]);
    assert_eq!((plain.cpu_celsius, plain.rate_profile), (Some(41), None));
    let StatusEx(extended) = read(&status([4, 2])).expect("status");
    assert_eq!(extended.rate_profile, Some(2));
    assert_eq!(read::<Status>(&status([0, 0])[..15]), None);
}

#[test]
fn flight_data() {
    let imu = [0i16, -5, 2048, 100, -100, 0, 1, 2, 3].map(i16::to_le_bytes).concat();
    let expected = RawImu { acc: [0, -5, 2048], gyro_dps: [100, -100, 0], mag: [1, 2, 3] };
    assert_eq!(read(&imu), Some(expected));
    let attitude = [-123i16, 45, 270].map(i16::to_le_bytes).concat();
    assert_eq!(read(&attitude), Some(Attitude { roll_deg: -12.3, pitch_deg: 4.5, yaw_deg: 270.0 }));
    let altitude = join(&[&(-250i32).to_le_bytes(), &(-12i16).to_le_bytes()]);
    assert_eq!(read(&altitude), Some(Altitude { altitude_cm: -250, climb_cm_s: -12 }));
    assert_eq!(read(&[0xDC, 5, 0xE8, 3]), Some(Rc(vec![1500, 1000])));
    assert_eq!(read(&[0xE8, 3, 0, 0]), Some(Motors(vec![1000, 0])));
}

#[test]
fn power() {
    let analog = join(&[&[168], &300u16.to_le_bytes(), &1023u16.to_le_bytes(), &(-150i16).to_le_bytes(), &1676u16.to_le_bytes()]);
    assert_eq!(read(&analog), Some(Analog { volts: 16.76, consumed_mah: 300, rssi: 1023, amps: -1.5 }));
    let battery =
        join(&[&[4], &850u16.to_le_bytes(), &[168], &12u16.to_le_bytes(), &250i16.to_le_bytes(), &[1], &1676u16.to_le_bytes()]);
    let expected =
        BatteryState { cells: 4, capacity_mah: 850, consumed_mah: 12, amps: 2.5, level: BatteryLevel::Warning, volts: 16.76 };
    assert_eq!(read(&battery), Some(expected));
}

#[test]
fn motor_telemetry() {
    let one = join(&[
        &21_000u32.to_le_bytes(),
        &150u16.to_le_bytes(),
        &[35],
        &1650u16.to_le_bytes(),
        &320u16.to_le_bytes(),
        &7u16.to_le_bytes(),
    ]);
    let MotorsTelemetry(motors) = read(&join(&[&[2], &one, &one])).expect("telemetry");
    assert_eq!(motors.len(), 2);
    let expected = MotorTelemetry { rpm: 21_000, invalid_percent: 1.5, esc_celsius: 35, volts: 16.5, amps: 3.2, consumed_mah: 7 };
    assert_eq!(motors[1], expected);
    assert_eq!(read::<MotorsTelemetry>(&join(&[&[2], &one])), None);
}

#[test]
fn sensors() {
    let found: DetectedSensors = read(&[13, 12, 4, 1, 0xFF, 0xFF, 0xFF]).expect("sensors");
    assert_eq!((found.gyro_name(), found.acc_name()), ("ICM42688P", "ICM42688P"));
    assert_eq!((found.baro_name(), found.mag_name()), ("BMP280", "NONE"));
    assert_eq!((found.pitot, found.rangefinder), (None, None));
}
