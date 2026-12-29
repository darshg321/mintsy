//! SGP40 and SGP41 gas sensors. Section and table numbers refer to Sensirion's SGP40 datasheet, version 1.2; the SGP41
//! (version 1.0) differs in its commands and has a second pixel for nitrogen oxides.
//!
//! The datasheet gives the slope of the raw signals and leaves their level open, so clean air reads a typical value.
use board::{Figures, Kind, Model, Ns, Part, PartSpec, Setting};
use kit::bus::I2C;
use kit::bus::sensirion::{Answer, Wait, crc, serial};
use kit::bus::shell::{self, Device, Io, MS};
use kit::bus::warn::warn_about;
use kit::bus::{Air, number_in, unknown};
use kit::noise::{Noise, noise_factor};
use serde_json::{Value, json};

const DONE: u32 = 0;

/// Table 10: the parameters that switch the humidity compensation off, 50 %RH and 25 C.
const DEFAULTS: [u16; 2] = [0x8000, 0x6666];
/// Section 3.1 of the SGP41: conditioning damages the sensor after 10 s.
const CONDITIONING_MAX: Ns = 10_000 * MS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    /// SGP40: one raw signal.
    Measure,
    /// SGP41: both raw signals.
    MeasureBoth,
    Condition,
    SelfTest,
    HeaterOff,
    Serial,
    /// Not in the datasheet, but every driver asks for it.
    FeatureSet,
}

impl Command {
    /// Table 8 of either datasheet.
    fn parse(code: u16, with_nox: bool) -> Option<Self> {
        Some(match (code, with_nox) {
            (0x260F, false) => Self::Measure,
            (0x2619, true) => Self::MeasureBoth,
            (0x2612, true) => Self::Condition,
            (0x280E, _) => Self::SelfTest,
            (0x3615, _) => Self::HeaterOff,
            (0x3682, _) => Self::Serial,
            (0x202F, _) => Self::FeatureSet,
            _ => return None,
        })
    }
    /// Two words follow: humidity and temperature.
    fn has_parameters(self) -> bool {
        matches!(self, Self::Measure | Self::MeasureBoth | Self::Condition)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heater {
    Off,
    Measuring,
    /// Since when.
    Conditioning(Ns),
}

struct Sgp4x {
    with_nox: bool,
    measure_time: Ns,
    measure_max: Ns,
    self_test_time: Ns,
    short_time: Ns,
    /// Raw signals in clean air, and how they change when the concentration doubles.
    voc_clean: f64,
    voc_slope: f64,
    nox_clean: f64,
    nox_slope: f64,
    humidity_slope: f64,
    voc_noise: f64,
    serial: [u16; 3],
    feature_set: u16,

    air: Air,
    /// Ethanol, as in the datasheet, and nitrogen dioxide.
    voc_ppb: f64,
    nox_ppb: f64,
    noise: Noise,
    noise_factor: f64,

    received: [u8; 8],
    count: usize,
    busy: Option<(Command, [u16; 2])>,
    heater: Heater,
    answer: Answer,
    wait: Wait,
    raw: [u16; 2],
    measurements: u64,
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let device = Sgp4x {
        with_nox: figures.value("nox").and_then(Value::as_bool).unwrap_or(false),
        measure_time: figures.micros("measure_us"),
        measure_max: figures.micros("measure_max_us"),
        self_test_time: figures.micros("self_test_us"),
        short_time: figures.micros("command_us"),
        voc_clean: figures.number("voc_clean"),
        voc_slope: figures.number("voc_per_doubling"),
        nox_clean: figures.number("nox_clean"),
        nox_slope: figures.number("nox_per_doubling"),
        humidity_slope: figures.number("humidity_per_doubling"),
        voc_noise: figures.number("voc_noise"),
        serial: serial(&spec.reference),
        feature_set: figures.number("feature_set") as u16,
        air: Air::default(),
        voc_ppb: VOC_CLEAN_PPB,
        nox_ppb: 0.0,
        noise: Noise::new(&spec.reference),
        noise_factor: noise_factor(spec.params.get("noise")),
        received: [0; 8],
        count: 0,
        busy: None,
        heater: Heater::Off,
        answer: Answer::default(),
        wait: Wait::default(),
        raw: [0; 2],
        measurements: 0,
    };
    shell::part(spec, &SGP4X, device)
}

/// Footnote 7 of table 1 of the SGP41: the usual background of a room equals 500 ppb of ethanol.
const VOC_CLEAN_PPB: f64 = 500.0;
/// Table 1: the sensor cannot tell less than this from nothing.
const VOC_FLOOR_PPB: f64 = 50.0;
const NOX_FLOOR_PPB: f64 = 20.0;

impl Sgp4x {
    /// Raw signals of the two pixels, compensated for the humidity the firmware claims.
    fn measure(&mut self, [humidity, temperature]: [u16; 2]) -> [u16; 2] {
        let doublings = |ppb: f64, clean: f64, floor: f64| ((ppb + floor) / (clean + floor)).log2();
        // Water vapour lowers the resistance like a gas does. The compensation adds what the claimed humidity would
        // take away, and the default parameters stand for the reference, which leaves the signal alone.
        let water = |air: Air| (air.absolute_humidity().max(0.5) / Air::default().absolute_humidity()).log2();
        let share = |ticks: u16| f64::from(ticks) / 65535.0;
        let claimed = Air { humidity_rh: 100.0 * share(humidity), temperature_c: 175.0 * share(temperature) - 45.0 };
        let correction = if [humidity, temperature] == DEFAULTS { 0.0 } else { water(claimed) };
        let moist = (water(self.air) - correction) * self.humidity_slope;
        let voc = self.voc_clean + self.voc_slope * doublings(self.voc_ppb, VOC_CLEAN_PPB, VOC_FLOOR_PPB) + moist;
        let nox = self.nox_clean + self.nox_slope * doublings(self.nox_ppb, 0.0, NOX_FLOOR_PPB) + moist;
        let mut noisy = |value: f64| {
            let noise = if self.noise_factor > 0.0 { self.noise.gauss() * self.voc_noise * self.noise_factor } else { 0.0 };
            (value + noise).round().clamp(0.0, 65535.0) as u16
        };
        [noisy(voc), noisy(nox)]
    }

    /// The last byte of a command arrived.
    fn run(&mut self, io: &mut Io, command: Command, parameters: [u16; 2]) {
        let time = match command {
            Command::Measure | Command::MeasureBoth | Command::Condition => self.measure_time,
            Command::SelfTest => self.self_test_time,
            Command::HeaterOff | Command::Serial | Command::FeatureSet => self.short_time,
        };
        self.heater = match (command, self.heater) {
            (Command::HeaterOff, _) => Heater::Off,
            (Command::Measure | Command::MeasureBoth, _) => Heater::Measuring,
            (Command::Condition, Heater::Conditioning(since)) => {
                if io.now() - since > CONDITIONING_MAX {
                    io.warn(Kind::Limits, |name| {
                        format!("{name} has been conditioned for more than 10 s, which damages its NOx pixel")
                    });
                }
                self.heater
            }
            (Command::Condition, _) => Heater::Conditioning(io.now()),
            _ => self.heater,
        };
        if matches!(command, Command::Measure | Command::MeasureBoth) {
            self.wait.begin(io, self.measure_max);
        } else {
            self.wait = Wait::default();
        }
        self.busy = Some((command, parameters));
        self.answer = Answer::default();
        io.after(time, DONE);
    }
}

impl Device for Sgp4x {
    const GENERAL_CALL: bool = true;

    fn reset(&mut self, io: &mut Io) {
        io.cancel(DONE);
        (self.busy, self.answer, self.count, self.heater) = (None, Answer::default(), 0, Heater::Off);
    }
    fn power_off(&mut self, _io: &mut Io) {
        self.heater = Heater::Off;
    }

    /// 4.5: no communication while a command runs.
    fn begin(&mut self, io: &mut Io, read: bool) -> bool {
        self.count = 0;
        if read {
            self.wait.asked(io, self.busy.is_none());
        }
        self.busy.is_none() && (!read || self.answer.open())
    }

    fn write(&mut self, io: &mut Io, value: u8) -> bool {
        if self.busy.is_some() || self.count >= self.received.len() {
            return false;
        }
        self.received[self.count] = value;
        self.count += 1;
        let code = u16::from_be_bytes([self.received[0], self.received[1]]);
        let command = Command::parse(code, self.with_nox);
        match (self.count, command) {
            (2, None) => {
                io.warn(Kind::Signal, |name| format!("{name} does not know the command 0x{code:04X}"));
                return false;
            }
            (2, Some(command)) if !command.has_parameters() => self.run(io, command, DEFAULTS),
            (5 | 8, _) if crc(&self.received[self.count - 3..self.count - 1]) != value => {
                warn_about(io, Kind::Signal, "its checksum", |name| {
                    format!("{name} got a parameter with a wrong checksum and ignores the command 0x{code:04X}")
                });
                return false;
            }
            (8, Some(command)) => {
                let word = |at: usize| u16::from_be_bytes([self.received[at], self.received[at + 1]]);
                self.run(io, command, [word(2), word(5)]);
            }
            _ => {}
        }
        true
    }

    fn read(&mut self, _io: &mut Io) -> u8 {
        self.answer.next()
    }

    fn timer(&mut self, _io: &mut Io, _token: u32) {
        let Some((command, parameters)) = self.busy.take() else { return };
        self.answer = match command {
            Command::HeaterOff => Answer::default(),
            Command::Serial => Answer::new(&self.serial),
            Command::FeatureSet => Answer::new(&[self.feature_set]),
            Command::SelfTest => Answer::new(&[0xD400]), // table 13: passed. The SGP41 names pixels that failed in bits 0 and 1
            Command::Measure | Command::MeasureBoth | Command::Condition => {
                self.raw = self.measure(parameters);
                self.measurements += 1;
                Answer::new(&self.raw[..if command == Command::MeasureBoth { 2 } else { 1 }])
            }
        };
    }

    fn drawing(&self) -> [(&'static str, f64); 2] {
        let mode = match self.heater {
            Heater::Off => "idle",
            Heater::Measuring => "measure",
            Heater::Conditioning(_) => "conditioning", // both hotplates, one of them hotter
        };
        [(mode, 1.0), ("", 0.0)]
    }
    fn describe(&self) -> Value {
        let mut state = json!({
            "temperature_c": self.air.temperature_c,
            "humidity_rh": self.air.humidity_rh,
            "voc_ppb": self.voc_ppb,
            "noise": self.noise_factor,
            "raw_voc": self.raw[0],
            "heater": match self.heater {
                Heater::Off => "off",
                Heater::Measuring => "measuring",
                Heater::Conditioning(_) => "conditioning",
            },
            "measurements": self.measurements,
        });
        if self.with_nox {
            state["nox_ppb"] = json!(self.nox_ppb);
            state["raw_nox"] = json!(self.raw[1]);
        }
        state
    }
    fn settings(&self) -> Vec<Setting> {
        let mut settings = vec![Setting::number("voc_ppb", "Organic vapours", [0.0, 10e3], 10.0, "ppb")];
        settings.extend(self.with_nox.then_some(Setting::number("nox_ppb", "Nitrogen oxides", [0.0, 1000.0], 1.0, "ppb")));
        settings.extend(Air::SETTINGS);
        settings
    }
    fn set(&mut self, _io: &mut Io, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "voc_ppb" => self.voc_ppb = number_in(key, value, 0.0, 1e6)?, // table 1: up to 1000 ppm
            "nox_ppb" if self.with_nox => self.nox_ppb = number_in(key, value, 0.0, 1e4)?,
            "noise" => self.noise_factor = noise_factor(Some(value)),
            _ if self.air.set(key, value)? => {}
            _ => return unknown(key),
        }
        Ok(())
    }
}

pub const SGP4X: Model = Model {
    name: "SGP4x",
    roles: &["VDD", "VDDH", "GND", "SCL", "SDA", "NC"],
    required: &["VDD", "VDDH", "GND", "SCL", "SDA"],
    supplies: &[("VDD", "GND"), ("VDDH", "GND")],
    needs: &[
        "supply",
        "supply_max",
        "signal_headroom",
        "input_levels",
        "i2c_addresses",
        "start_up_us",
        "measure_us",
        "measure_max_us",
        "self_test_us",
        "command_us",
        "feature_set",
        "voc_clean",
        "voc_per_doubling",
        "humidity_per_doubling",
    ],
    ..I2C
};

board::module! { parts: { &SGP4X => new } }

#[cfg(test)]
mod tests {
    use super::*;
    use kit::bus::sensirion::ticks;

    #[test]
    fn default_parameters_are_the_reference_air() {
        assert_eq!([ticks(50.0, 0.0, 100.0), ticks(25.0, -45.0, 175.0)], DEFAULTS);
    }
}
