//! The Betaflight side of things: what the firmware itself says over USB.
use board::SerialPort;
use machine::Machine;
use msp::messages::{
    Altitude, Analog, Attitude, BatteryState, BoardInfo, DetectedSensors, FcVariant, FcVersion, Motors, MotorsTelemetry, RawGps,
    RawImu, Rc, Status, StatusEx,
};
use msp::{Client, Error, Link};

/// The virtual serial port of the board. Waiting for an answer is what makes time pass.
pub struct Port<'a>(pub &'a mut Machine);

impl Port<'_> {
    fn with<R: Default>(&mut self, action: impl FnOnce(&mut dyn SerialPort) -> R) -> R {
        let port = self.0.ports().first().cloned();
        port.and_then(|(part, index)| self.0.serial(&part, index, action)).unwrap_or_default()
    }
    /// The computer has recognised the board.
    pub fn is_open(&mut self) -> bool {
        self.with(|port| port.ready())
    }
}

impl Link for Port<'_> {
    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        self.with(|port| port.send(data));
        Ok(())
    }
    fn receive(&mut self, ms: u32) -> Result<Vec<u8>, String> {
        self.0.run_for(u64::from(ms) * 1_000_000)?;
        Ok(self.with(|port| port.take()))
    }
}

/// Everything the Betaflight app would show.
#[derive(Debug, Clone)]
pub struct FirmwareView {
    pub variant: String,
    pub version: FcVersion,
    pub board: BoardInfo,
    pub sensors: DetectedSensors,
    pub status: Status,
    pub analog: Analog,
    pub battery: BatteryState,
    pub channels: Vec<u16>,
    pub gps: RawGps,
    pub imu: RawImu,
    pub attitude: Attitude,
    pub altitude: Altitude,
    pub motors: Vec<u16>,
    pub telemetry: MotorsTelemetry,
}

impl FirmwareView {
    pub fn ask(machine: &mut Machine) -> Result<Self, Error> {
        let mut client = Client::new(Port(machine));
        Ok(Self {
            variant: client.get::<FcVariant>()?.0,
            version: client.get()?,
            board: client.get()?,
            sensors: client.get()?,
            status: client.get::<StatusEx>()?.0,
            analog: client.get()?,
            battery: client.get()?,
            channels: client.get::<Rc>()?.0,
            gps: client.get()?,
            imu: client.get()?,
            attitude: client.get()?,
            altitude: client.get()?,
            motors: client.get::<Motors>()?.0,
            telemetry: client.get()?,
        })
    }

    /// The gyro chip the firmware found, "NONE" without one.
    pub fn gyro(&self) -> &'static str {
        self.sensors.gyro_name()
    }
    pub fn blockers(&self) -> Vec<&'static str> {
        self.status.arming_blockers()
    }
}
