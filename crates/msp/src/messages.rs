//! Replies of Betaflight 2026.12 (`src/main/msp/msp.c`), API 1.49. Fields added late in the life of a message are
//! optional, so older firmware can be read too.

/// A reply with a fixed command number.
pub trait Reply: Sized {
    const COMMAND: u16;
    /// `None` if the payload is too short.
    fn read(from: &mut Reader) -> Option<Self>;
}

/// Takes little-endian fields off the front of a payload.
pub struct Reader<'a>(pub &'a [u8]);

impl<'a> Reader<'a> {
    pub fn bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(head)
    }
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N)?.try_into().ok()
    }
    pub fn u8(&mut self) -> Option<u8> {
        self.array().map(u8::from_le_bytes)
    }
    pub fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }
    pub fn i16(&mut self) -> Option<i16> {
        self.array().map(i16::from_le_bytes)
    }
    pub fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }
    pub fn i32(&mut self) -> Option<i32> {
        self.array().map(i32::from_le_bytes)
    }
    pub fn three_i16(&mut self) -> Option<[i16; 3]> {
        Some([self.i16()?, self.i16()?, self.i16()?])
    }
    /// Text of a known length.
    pub fn text(&mut self, len: usize) -> Option<String> {
        Some(String::from_utf8_lossy(self.bytes(len)?).trim_end_matches('\0').to_string())
    }
    /// Text behind its length.
    pub fn counted_text(&mut self) -> Option<String> {
        let len = self.u8()?;
        self.text(len.into())
    }
    /// All remaining 16-bit values.
    pub fn rest_u16(&mut self) -> Vec<u16> {
        std::iter::from_fn(|| self.u16()).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApiVersion {
    pub protocol: u8,
    pub major: u8,
    pub minor: u8,
}
impl Reply for ApiVersion {
    const COMMAND: u16 = 1;
    fn read(from: &mut Reader) -> Option<Self> {
        Some(Self { protocol: from.u8()?, major: from.u8()?, minor: from.u8()? })
    }
}

/// `BTFL` for Betaflight.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FcVariant(pub String);
impl Reply for FcVariant {
    const COMMAND: u16 = 2;
    fn read(from: &mut Reader) -> Option<Self> {
        from.text(4).map(Self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FcVersion {
    /// Since 2000 for calendar versions (26 = 2026), the major version before.
    pub year: u8,
    pub month: u8,
    pub patch: u8,
    pub text: Option<String>,
}
impl Reply for FcVersion {
    const COMMAND: u16 = 3;
    fn read(from: &mut Reader) -> Option<Self> {
        Some(Self { year: from.u8()?, month: from.u8()?, patch: from.u8()?, text: from.counted_text() })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoardInfo {
    /// MCU family, `F405` for the STM32F405.
    pub identifier: String,
    pub hardware_revision: u16,
    /// 2 if the target can drive a MAX7456 OSD.
    pub kind: u8,
    pub capabilities: u8,
    pub target: String,
    pub board: String,
    pub manufacturer: String,
    pub gyro_rate_hz: u16,
    /// Bit 0: accelerometer not calibrated. Bit 1: motor protocol disabled.
    pub problems: u32,
    pub spi_devices: u8,
    pub i2c_devices: u8,
}
impl Reply for BoardInfo {
    const COMMAND: u16 = 4;
    fn read(from: &mut Reader) -> Option<Self> {
        let identifier = from.text(4)?;
        let (hardware_revision, kind, capabilities) = (from.u16()?, from.u8()?, from.u8()?);
        let (target, board, manufacturer) = (from.counted_text()?, from.counted_text()?, from.counted_text()?);
        // signature, MCU type and configuration state
        from.bytes(32 + 1 + 1)?;
        Some(Self {
            identifier,
            hardware_revision,
            kind,
            capabilities,
            target,
            board,
            manufacturer,
            gyro_rate_hz: from.u16()?,
            problems: from.u32()?,
            spi_devices: from.u8()?,
            i2c_devices: from.u8()?,
        })
    }
}

/// The MCU's 96-bit serial number.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uid(pub [u32; 3]);
impl Reply for Uid {
    const COMMAND: u16 = 160;
    fn read(from: &mut Reader) -> Option<Self> {
        Some(Self([from.u32()?, from.u32()?, from.u32()?]))
    }
}

/// `MSP_STATUS` and `MSP_STATUS_EX` differ in one field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Status {
    /// Time between two PID loops.
    pub cycle_us: u16,
    pub i2c_errors: u16,
    /// Bits: accelerometer, barometer, magnetometer, GPS, rangefinder, gyro, optical flow, pitot.
    pub sensors: u16,
    /// Active flight modes, by their position in `MSP_BOXIDS`. Bit 0 is ARM.
    pub mode_flags: u128,
    pub pid_profile: u8,
    pub load_percent: u16,
    pub rate_profile: Option<u8>,
    pub arming_disabled: u32,
    pub reboot_required: bool,
    pub cpu_celsius: Option<i16>,
}
impl Status {
    pub const ACC: u16 = 1 << 0;
    pub const BARO: u16 = 1 << 1;
    pub const MAG: u16 = 1 << 2;
    pub const GPS: u16 = 1 << 3;
    pub const GYRO: u16 = 1 << 5;

    pub fn has(&self, sensor: u16) -> bool {
        self.sensors & sensor != 0
    }

    pub fn armed(&self) -> bool {
        self.mode_flags & 1 != 0
    }

    /// Why the craft will not arm, in the words of the CLI's `status`.
    pub fn arming_blockers(&self) -> Vec<&'static str> {
        ARMING_DISABLED.iter().enumerate().filter(|(bit, _)| self.arming_disabled >> bit & 1 != 0).map(|(_, n)| *n).collect()
    }

    fn read_as(from: &mut Reader, extended: bool) -> Option<Self> {
        let (cycle_us, i2c_errors, sensors) = (from.u16()?, from.u16()?, from.u16()?);
        let mut mode_flags = u128::from(from.u32()?);
        let (pid_profile, load_percent) = (from.u8()?, from.u16()?);
        // profile count and current rate profile, or an unused cycle time
        let [_, rate_profile] = from.u16()?.to_le_bytes();
        let more = from.u8()? & 0xF;
        for (n, byte) in from.bytes(more.into())?.iter().enumerate() {
            mode_flags |= u128::from(*byte).checked_shl(32 + 8 * n as u32).unwrap_or(0);
        }
        from.u8()?;
        Some(Self {
            cycle_us,
            i2c_errors,
            sensors,
            mode_flags,
            pid_profile,
            load_percent,
            rate_profile: extended.then_some(rate_profile),
            arming_disabled: from.u32()?,
            reboot_required: from.u8()? & 1 != 0,
            cpu_celsius: from.i16(),
        })
    }
}
impl Reply for Status {
    const COMMAND: u16 = 101;
    fn read(from: &mut Reader) -> Option<Self> {
        Self::read_as(from, false)
    }
}

pub struct StatusEx(pub Status);
impl Reply for StatusEx {
    const COMMAND: u16 = 150;
    fn read(from: &mut Reader) -> Option<Self> {
        Status::read_as(from, true).map(Self)
    }
}

/// `armingDisableFlagNames` in `src/main/fc/runtime_config.c`, by bit.
const ARMING_DISABLED: [&str; 30] = [
    "NOGYRO",
    "FAILSAFE",
    "RXLOSS",
    "NOT_DISARMED",
    "BOXFAILSAFE",
    "RUNAWAY",
    "CRASH",
    "THROTTLE",
    "ANGLE",
    "BOOTGRACE",
    "NOPREARM",
    "LOAD",
    "CALIB",
    "CLI",
    "CMS",
    "BST",
    "MSP",
    "PARALYZE",
    "GPS",
    "RESCUE_SW",
    "DSHOT_TELEM",
    "REBOOT_REQD",
    "DSHOT_BBANG",
    "NO_ACC_CAL",
    "MOTOR_PROTO",
    "FLIP_SWITCH",
    "ALT_HOLD_SW",
    "POS_HOLD_SW",
    "AUTOPILOT_SW",
    "ARM_SWITCH",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawImu {
    /// Accelerometer counts; how many make 1 g depends on the chip.
    pub acc: [i16; 3],
    pub gyro_dps: [i16; 3],
    pub mag: [i16; 3],
}
impl Reply for RawImu {
    const COMMAND: u16 = 102;
    fn read(from: &mut Reader) -> Option<Self> {
        Some(Self { acc: from.three_i16()?, gyro_dps: from.three_i16()?, mag: from.three_i16()? })
    }
}

/// Outputs in microseconds, 1000 to 2000. Always eight; unused ones are 0.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Motors(pub Vec<u16>);
impl Reply for Motors {
    const COMMAND: u16 = 104;
    fn read(from: &mut Reader) -> Option<Self> {
        Some(Self(from.rest_u16()))
    }
}

/// Receiver channels in microseconds: roll, pitch, yaw, throttle, then the switches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rc(pub Vec<u16>);
impl Reply for Rc {
    const COMMAND: u16 = 105;
    fn read(from: &mut Reader) -> Option<Self> {
        Some(Self(from.rest_u16()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RawGps {
    pub fix: bool,
    pub satellites: u8,
    /// Degrees times 10^7.
    pub latitude: i32,
    pub longitude: i32,
    pub altitude_m: u16,
    pub speed_cm_s: u16,
    pub course_decidegrees: u16,
}
impl Reply for RawGps {
    const COMMAND: u16 = 106;
    fn read(from: &mut Reader) -> Option<Self> {
        Some(Self {
            fix: from.u8()? != 0,
            satellites: from.u8()?,
            latitude: from.i32()?,
            longitude: from.i32()?,
            altitude_m: from.u16()?,
            speed_cm_s: from.u16()?,
            course_decidegrees: from.u16()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attitude {
    pub roll_deg: f32,
    pub pitch_deg: f32,
    pub yaw_deg: f32,
}
impl Reply for Attitude {
    const COMMAND: u16 = 108;
    fn read(from: &mut Reader) -> Option<Self> {
        // roll and pitch come in tenths, yaw in whole degrees
        let [roll, pitch, yaw] = from.three_i16()?.map(f32::from);
        Some(Self { roll_deg: roll / 10.0, pitch_deg: pitch / 10.0, yaw_deg: yaw })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Altitude {
    pub altitude_cm: i32,
    pub climb_cm_s: i16,
}
impl Reply for Altitude {
    const COMMAND: u16 = 109;
    fn read(from: &mut Reader) -> Option<Self> {
        Some(Self { altitude_cm: from.i32()?, climb_cm_s: from.i16()? })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Analog {
    pub volts: f32,
    pub consumed_mah: u16,
    /// 0 to 1023.
    pub rssi: u16,
    pub amps: f32,
}
impl Reply for Analog {
    const COMMAND: u16 = 110;
    fn read(from: &mut Reader) -> Option<Self> {
        // the voltage again, but in steps of 0.1 V and capped at 25.5 V
        from.u8()?;
        let (consumed_mah, rssi, amps) = (from.u16()?, from.u16()?, f32::from(from.i16()?) / 100.0);
        Some(Self { volts: f32::from(from.u16()?) / 100.0, consumed_mah, rssi, amps })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatteryLevel {
    Ok,
    Warning,
    Critical,
    NotPresent,
    Starting,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BatteryState {
    /// 0 if no battery is detected.
    pub cells: u8,
    pub capacity_mah: u16,
    pub consumed_mah: u16,
    pub amps: f32,
    pub level: BatteryLevel,
    pub volts: f32,
}
impl Reply for BatteryState {
    const COMMAND: u16 = 130;
    fn read(from: &mut Reader) -> Option<Self> {
        let (cells, capacity_mah) = (from.u8()?, from.u16()?);
        from.u8()?;
        let (consumed_mah, amps) = (from.u16()?, f32::from(from.i16()?) / 100.0);
        let level = match from.u8()? {
            0 => BatteryLevel::Ok,
            1 => BatteryLevel::Warning,
            2 => BatteryLevel::Critical,
            3 => BatteryLevel::NotPresent,
            _ => BatteryLevel::Starting,
        };
        Some(Self { cells, capacity_mah, consumed_mah, amps, level, volts: f32::from(from.u16()?) / 100.0 })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MotorTelemetry {
    pub rpm: u32,
    /// Share of telemetry frames that were damaged.
    pub invalid_percent: f32,
    pub esc_celsius: u8,
    pub volts: f32,
    pub amps: f32,
    pub consumed_mah: u16,
}
/// One entry per motor, from bidirectional `DShot` or the ESC telemetry wire.
#[derive(Clone, Debug, PartialEq)]
pub struct MotorsTelemetry(pub Vec<MotorTelemetry>);
impl Reply for MotorsTelemetry {
    const COMMAND: u16 = 139;
    fn read(from: &mut Reader) -> Option<Self> {
        let count = from.u8()?;
        let motor = |from: &mut Reader| {
            Some(MotorTelemetry {
                rpm: from.u32()?,
                invalid_percent: f32::from(from.u16()?) / 100.0,
                esc_celsius: from.u8()?,
                volts: f32::from(from.u16()?) / 100.0,
                amps: f32::from(from.u16()?) / 100.0,
                consumed_mah: from.u16()?,
            })
        };
        (0..count).map(|_| motor(from)).collect::<Option<_>>().map(Self)
    }
}

/// Which chip the firmware found for each sensor (`MSP2_SENSOR_CONFIG_ACTIVE`). The numbers index Betaflight's
/// hardware tables. `None`: support is not compiled in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedSensors {
    pub gyro: Option<u8>,
    pub acc: Option<u8>,
    pub baro: Option<u8>,
    pub mag: Option<u8>,
    pub rangefinder: Option<u8>,
    pub optical_flow: Option<u8>,
    pub pitot: Option<u8>,
}
impl DetectedSensors {
    pub fn gyro_name(&self) -> &'static str {
        name(&GYROS, self.gyro)
    }
    pub fn acc_name(&self) -> &'static str {
        name(&ACCS, self.acc)
    }
    pub fn baro_name(&self) -> &'static str {
        name(&BAROS, self.baro)
    }
    pub fn mag_name(&self) -> &'static str {
        name(&MAGS, self.mag)
    }
}
impl Reply for DetectedSensors {
    const COMMAND: u16 = 0x300A;
    fn read(from: &mut Reader) -> Option<Self> {
        let mut sensor = || from.u8().map(|id| (id != 0xFF).then_some(id));
        Some(Self {
            gyro: sensor()?,
            acc: sensor()?,
            baro: sensor()?,
            mag: sensor()?,
            rangefinder: sensor()?,
            optical_flow: sensor()?,
            pitot: sensor()?,
        })
    }
}

fn name(names: &[&'static str], id: Option<u8>) -> &'static str {
    id.map_or("not supported", |id| names.get(usize::from(id)).unwrap_or(&"unknown"))
}

// Numbering from `gyroHardware_e`, `accelerationSensor_e`, `baroSensor_e` and `magSensor_e`. Note that "none" is 0 for the
// gyro and 1 for the others.
const GYROS: [&str; 30] = [
    "NONE",
    "AUTO",
    "MPU6050",
    "L3GD20",
    "MPU6000",
    "MPU6500",
    "MPU9250",
    "ICM20601",
    "ICM20602",
    "ICM20608G",
    "ICM20649",
    "ICM20689",
    "ICM42605",
    "ICM42688P",
    "BMI160",
    "BMI270",
    "LSM6DSO",
    "LSM6DSV16X",
    "IIM42653",
    "ICM45605",
    "ICM45686",
    "ICM40609D",
    "IIM42652",
    "LSM6DSK320X",
    "ICM42622P",
    "ICM42686P",
    "ICM56686",
    "BMI423",
    "VIRTUAL",
    "LSM6DSV32X",
];
const ACCS: [&str; 29] = [
    "AUTO",
    "NONE",
    "MPU6050",
    "MPU6000",
    "MPU6500",
    "MPU9250",
    "ICM20601",
    "ICM20602",
    "ICM20608G",
    "ICM20649",
    "ICM20689",
    "ICM42605",
    "ICM42688P",
    "BMI160",
    "BMI270",
    "LSM6DSO",
    "LSM6DSV16X",
    "IIM42653",
    "ICM45605",
    "ICM45686",
    "ICM40609D",
    "IIM42652",
    "LSM6DSK320X",
    "ICM42622P",
    "ICM42686P",
    "ICM56686",
    "BMI423",
    "VIRTUAL",
    "LSM6DSV32X",
];
const BAROS: [&str; 15] = [
    "AUTO",
    "NONE",
    "BMP085",
    "MS5611",
    "BMP280",
    "LPS",
    "QMP6988",
    "BMP388",
    "DPS310",
    "2SMPB_02B",
    "LPS22DF",
    "BMP580",
    "BMP581",
    "VIRTUAL",
    "SPA06_003",
];
const MAGS: [&str; 15] = [
    "AUTO",
    "NONE",
    "HMC5883",
    "AK8975",
    "AK8963",
    "QMC5883L",
    "LIS2MDL",
    "LIS3MDL",
    "MPU925X_AK8963",
    "IST8310",
    "MMC560X",
    "QMC5883P",
    "DRONECAN",
    "BMM350",
    "AK9916",
];

#[cfg(test)]
#[path = "messages_tests.rs"]
mod tests;
