//! The Betaflight side of things: what the firmware itself says over USB.
use board::SerialPort;
use machine::Machine;
use msp::messages::{
    Altitude, Analog, Attitude, BatteryState, BoardInfo, DetectedSensors, FcVariant, FcVersion, Motors, MotorsTelemetry, RawGps,
    RawImu, Rc, Status, StatusEx,
};
use msp::{Client, Error, Link};
use usb::Computer;

/// The first serial port that the board has on a computer. Waiting for an answer is what makes time pass.
pub struct Port<'a> {
    pub machine: &'a mut Machine,
    pub computer: &'a mut Computer,
}

impl Port<'_> {
    /// The computer has recognised the board.
    pub fn is_open(&self) -> bool {
        self.computer.ports().first().is_some_and(|port| port.ready)
    }
}

impl Link for Port<'_> {
    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        // without a port the words are lost, and no answer comes
        if let Some(port) = self.computer.port(0).filter(|port| port.ready) {
            port.send(data);
        }
        Ok(())
    }
    fn receive(&mut self, ms: u32) -> Result<Vec<u8>, String> {
        self.computer.run_for(self.machine, u64::from(ms) * 1_000_000)?;
        Ok(self.computer.port(0).map(SerialPort::take).unwrap_or_default())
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
    pub fn ask(port: Port<'_>) -> Result<Self, Error> {
        let mut client = Client::new(port);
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
