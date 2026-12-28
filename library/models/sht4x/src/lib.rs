//! `SHT4x` humidity and temperature sensors. Section and table numbers refer to Sensirion datasheet version 7.3.
use board::{Figures, Kind, Model, Ns, Part, PartSpec, Setting};
use kit::bus::I2C;
use kit::bus::sensirion::{Answer, Wait, serial, ticks};
use kit::bus::shell::{self, Device, Io};
use kit::bus::{Air, unknown};
use kit::noise::{Noise, noise_factor};
use serde_json::{Value, json};

const MEASURED: u32 = 0;

/// What a command starts: repeatability (0 = high) and heater.
#[derive(Clone, Copy)]
struct Job {
    precision: usize,
    heater: Option<Heater>,
}
#[derive(Clone, Copy)]
struct Heater {
    watts: f64,
    long: bool,
}

/// Table 8.
fn job(command: u8) -> Option<Job> {
    let plain = |precision| Some(Job { precision, heater: None });
    let heated = |watts, long| Some(Job { precision: 0, heater: Some(Heater { watts, long }) });
    match command {
        0xFD => plain(0),
        0xF6 => plain(1),
        0xE0 => plain(2),
        0x39 => heated(0.2, true),
        0x32 => heated(0.2, false),
        0x2F => heated(0.11, true),
        0x24 => heated(0.11, false),
        0x1E => heated(0.02, true),
        0x15 => heated(0.02, false),
        _ => None,
    }
}

struct Sht4x {
    /// High, medium and low repeatability.
    durations: [Ns; 3],
    longest: [Ns; 3],
    /// Three standard deviations, in the same order.
    temperature_noise: Vec<f64>,
    humidity_noise: Vec<f64>,
    /// Long and short pulse.
    heater_times: [Ns; 2],
    /// Kelvin per watt.
    thermal_resistance: f64,
    /// Supply voltage and share of the nominal heater power there.
    heater_shares: Vec<[f64; 2]>,
    /// That share for the pulse that runs.
    heating: f64,
    serial: [u16; 3],

    air: Air,
    noise: Noise,
    noise_factor: f64,
    busy: Option<Job>,
    answer: Answer,
    wait: Wait,
    measurements: u64,
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let micros = |list: Vec<f64>| list.into_iter().map(|us| (us * 1e3) as Ns).collect::<Vec<_>>();
    let shares = figures.value("heater_shares").and_then(Value::as_array).into_iter().flatten();
    let pair = |pair: &Value| Some([pair.get(0)?.as_f64()?, pair.get(1)?.as_f64()?]);
    let device = Sht4x {
        durations: micros(figures.list("measure_us")).try_into().unwrap_or_default(),
        longest: micros(figures.list("measure_max_us")).try_into().unwrap_or_default(),
        temperature_noise: figures.list("temperature_repeatability"),
        humidity_noise: figures.list("humidity_repeatability"),
        heater_times: micros(figures.list("heater_us")).try_into().unwrap_or_default(),
        thermal_resistance: figures.number("thermal_resistance"),
        heater_shares: shares.filter_map(pair).collect(),
        heating: 1.0,
        serial: serial(&spec.reference),
        air: Air::default(),
        noise: Noise::new(&spec.reference),
        noise_factor: noise_factor(spec.params.get("noise")),
        busy: None,
        answer: Answer::default(),
        wait: Wait::default(),
        measurements: 0,
    };
    shell::part(spec, &SHT4X, device)
}

impl Sht4x {
    /// Share of the nominal heater power at this supply voltage, straight lines between the known points.
    fn heater_share(&self, volts: f64) -> f64 {
        let after = self.heater_shares.iter().position(|[at, _]| volts < *at);
        match (after, &self.heater_shares[..]) {
            (_, []) => 1.0,
            (Some(0), [[_, share], ..]) | (None, [.., [_, share]]) => *share,
            (Some(next), points) => {
                let ([from, low], [to, high]) = (points[next - 1], points[next]);
                low + (high - low) * (volts - from) / (to - from)
            }
        }
    }

    fn finish(&mut self, io: &Io, job: Job) {
        let mut air = self.air;
        if let Some(heater) = job.heater {
            // 4.9: the measurement is taken while the heater is still on
            let watts = heater.watts * self.heater_share(io.io_volts());
            air = air.at(air.temperature_c + watts * self.thermal_resistance);
        }
        if self.noise_factor > 0.0 {
            let sigma = |list: &[f64]| list.get(job.precision).copied().unwrap_or_default() / 3.0 * self.noise_factor;
            let (temperature, humidity) = (sigma(&self.temperature_noise), sigma(&self.humidity_noise));
            air.temperature_c += self.noise.gauss() * temperature;
            air.humidity_rh += self.noise.gauss() * humidity;
        }
        // 4.6: the scale of the humidity goes from -6 to 119 %RH
        self.answer = Answer::new(&[ticks(air.temperature_c, -45.0, 175.0), ticks(air.humidity_rh, -6.0, 125.0)]);
        self.measurements += 1;
    }
}

impl Device for Sht4x {
    const GENERAL_CALL: bool = true;

    fn reset(&mut self, io: &mut Io) {
        io.cancel(MEASURED);
        self.busy = None;
        self.answer = Answer::default();
    }

    /// 4.1: no answer to a read header while busy, nor when there is nothing to read.
    fn begin(&mut self, io: &mut Io, read: bool) -> bool {
        if read {
            self.wait.asked(io, self.busy.is_none());
        }
        !read || (self.busy.is_none() && self.answer.open())
    }

    fn write(&mut self, io: &mut Io, command: u8) -> bool {
        // 4.8: a soft reset works at any time
        if command == 0x94 {
            self.reset(io);
            io.restart(io.start_up());
            return true;
        }
        if self.busy.is_some() {
            return false;
        }
        self.answer = Answer::default();
        if command == 0x89 {
            self.answer = Answer::new(&self.serial[1..]);
            self.wait = Wait::default();
            return true;
        }
        let Some(job) = job(command) else {
            io.warn(Kind::Signal, |name| format!("{name} does not know the command 0x{command:02X}"));
            return false;
        };
        let heating = job.heater.map_or(0, |heater| self.heater_times[usize::from(!heater.long)]);
        self.busy = Some(job);
        self.heating = self.heater_share(io.io_volts());
        self.wait.begin(io, heating + self.longest[job.precision]);
        io.after(heating + self.durations[job.precision], MEASURED);
        true
    }

    fn read(&mut self, _io: &mut Io) -> u8 {
        self.answer.next()
    }

    fn timer(&mut self, io: &mut Io, _token: u32) {
        if let Some(job) = self.busy.take() {
            self.finish(io, job);
        }
    }

    fn drawing(&self) -> [(&'static str, f64); 2] {
        match self.busy {
            None => [("idle", 1.0), ("", 0.0)],
            // The figure of the heater is the one for 200 mW, and the current is taken to follow the power.
            Some(Job { heater: Some(heater), .. }) => [("heater", heater.watts / 0.2 * self.heating), ("", 0.0)],
            Some(_) => [("measure", 1.0), ("", 0.0)],
        }
    }
    fn describe(&self) -> Value {
        json!({
            "temperature_c": self.air.temperature_c,
            "humidity_rh": self.air.humidity_rh,
            "noise": self.noise_factor,
            "busy": self.busy.is_some(),
            "heater": self.busy.is_some_and(|job| job.heater.is_some()),
            "measurements": self.measurements,
        })
    }
    fn settings(&self) -> Vec<Setting> {
        Air::SETTINGS.to_vec()
    }
    fn set(&mut self, _io: &mut Io, key: &str, value: &Value) -> Result<(), String> {
        if key == "noise" {
            self.noise_factor = noise_factor(Some(value));
        } else if !self.air.set(key, value)? {
            return unknown(key);
        }
        Ok(())
    }
}

pub const SHT4X: Model = Model {
    name: "SHT4x",
    roles: &["VDD", "GND", "SCL", "SDA", "EP"],
    needs: &[
        "supply",
        "supply_max",
        "signal_headroom",
        "input_levels",
        "i2c_addresses",
        "start_up_us",
        "measure_us",
        "measure_max_us",
        "heater_us",
        "heater_shares",
        "thermal_resistance",
    ],
    ..I2C
};

board::module! { parts: { &SHT4X => new } }
