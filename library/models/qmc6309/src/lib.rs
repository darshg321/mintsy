//! QMC6309 magnetometer. Section and table numbers refer to QST's preliminary datasheet 13-52-22, revision A.
use board::{Figures, Kind, Model, Ns, Part, PartSpec, Setting, Severity};
use kit::bus::I2C;
use kit::bus::shell::{self, Device, Framing, Io, REGISTERS};
use kit::bus::{Field, Sampler, unknown};
use kit::noise::{Noise, noise_factor};
use serde_json::{Value, json};

// Table 12
const DATA: usize = 0x01;
const STATUS: usize = 0x09;
const CONTROL_1: usize = 0x0A;
const CONTROL_2: usize = 0x0B;
const CONTROL_3: usize = 0x0E;
const SELF_TEST_DATA: usize = 0x13;

// Table 14
const DATA_READY: u8 = 0x01;
const OVERFLOW: u8 = 0x02;
const SELF_TEST_READY: u8 = 0x04;
const MEMORY_LOADED: u8 = 0x18;

const SOFT_RESET: u8 = 0x80;
const SELF_TEST: u8 = 0x80;

const SELF_TEST_DONE: u32 = 0;

const MICROTESLA_PER_GAUSS: f64 = 100.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Suspend,
    Normal,
    Single,
    Continuous,
}

struct Qmc6309 {
    chip_id: u8,
    /// LSB per gauss in the ranges of 32, 16 and 8 G.
    sensitivity: Vec<f64>,
    continuous_hz: f64,
    self_test: Ns,
    /// Standard deviation in gauss with an `OSR1` of 8 and no low-pass filter.
    noise_gauss: f64,

    registers: [u8; 0x20],
    sampler: Sampler,
    field: Field,
    noise: Noise,
    noise_factor: f64,
    samples: u64,
    /// The last sample went beyond the end of the range.
    beyond: bool,
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let device = Qmc6309 {
        chip_id: figures.number("chip_id") as u8,
        sensitivity: figures.list("sensitivity"),
        continuous_hz: figures.number("continuous_hz").max(1.0),
        self_test: figures.micros("self_test_us"),
        noise_gauss: figures.number("noise_gauss"),
        registers: [0; 0x20],
        sampler: Sampler::default(),
        field: Field::default(),
        noise: Noise::new(&spec.reference),
        noise_factor: noise_factor(spec.params.get("noise")),
        samples: 0,
        beyond: false,
    };
    shell::part(spec, &QMC6309, device)
}

impl Qmc6309 {
    /// Everything back to table 12, except the reset bit itself.
    fn clear(&mut self) {
        self.registers = [0; 0x20];
        self.registers[0] = self.chip_id;
        self.registers[STATUS] = MEMORY_LOADED;
        self.sampler.stop();
    }

    fn mode(&self) -> Mode {
        [Mode::Suspend, Mode::Normal, Mode::Single, Mode::Continuous][usize::from(self.registers[CONTROL_1] & 3)]
    }

    /// Start or stop measuring as the control registers say.
    fn configure(&mut self, now: Ns) {
        let rate = match self.mode() {
            _ if self.registers[CONTROL_2] & SOFT_RESET != 0 => 0.0,
            Mode::Suspend => 0.0,
            Mode::Normal => [1.0, 10.0, 50.0, 100.0, 200.0, 200.0, 200.0, 200.0][usize::from(self.registers[CONTROL_2] >> 4 & 7)],
            Mode::Single | Mode::Continuous => self.continuous_hz,
        };
        self.sampler.run(now, if rate > 0.0 { (1e9 / rate) as Ns } else { 0 });
    }

    /// Take the newest of the samples that came due.
    fn update(&mut self, now: Ns) {
        let due = self.sampler.due(now);
        if due == 0 {
            return;
        }
        if self.mode() == Mode::Single {
            self.registers[CONTROL_1] &= !3; // 6.2.2
            self.sampler.stop();
            self.samples += 1;
        } else {
            self.samples += due;
        }
        let range = usize::from(self.registers[CONTROL_2] >> 2 & 3) % 3; // code 3 is 32 G as well
        let scale = self.sensitivity.get(range).copied().unwrap_or_default();
        // both filters average, OSR1 over 8 to 1 readings and OSR2 over 1 to 16
        let readings = f64::from(8 >> (self.registers[CONTROL_1] >> 3 & 3)) / 8.0;
        let depth = f64::from(1 << (self.registers[CONTROL_1] >> 5).min(4));
        let sigma = self.noise_gauss / (readings * depth).sqrt() * self.noise_factor;
        self.beyond = false;
        for (axis, field) in self.field.ut.into_iter().enumerate() {
            let noise = if sigma > 0.0 { self.noise.gauss() * sigma } else { 0.0 };
            let counts = ((field / MICROTESLA_PER_GAUSS + noise) * scale).round();
            if counts.abs() > 32000.0 {
                self.registers[STATUS] |= OVERFLOW;
                self.beyond = true;
            }
            let bytes = (counts.clamp(-32768.0, 32767.0) as i16).to_le_bytes();
            self.registers[DATA + 2 * axis..DATA + 2 * axis + 2].copy_from_slice(&bytes);
        }
        self.registers[STATUS] |= DATA_READY;
    }
}

impl Device for Qmc6309 {
    const FRAMING: Option<Framing> = Some(REGISTERS);

    fn reset(&mut self, io: &mut Io) {
        io.cancel(SELF_TEST_DONE);
        self.clear();
    }

    fn latch(&mut self, io: &mut Io, _address: u16) {
        self.update(io.now());
    }
    fn peek(&self, address: u16) -> u8 {
        self.registers.get(usize::from(address)).copied().unwrap_or(0)
    }
    fn taken(&mut self, io: &mut Io, address: u16) {
        if usize::from(address) == DATA && self.beyond {
            io.tell(Severity::Warning, Kind::Limits, |name| {
                format!("{name} is read at the end of its range: the magnetic field is stronger than its settings allow")
            });
        }
        if usize::from(address) == STATUS {
            self.registers[STATUS] &= !(DATA_READY | OVERFLOW); // 9.2.2
        }
    }

    fn poke(&mut self, io: &mut Io, address: u16, value: u8) -> bool {
        let address = usize::from(address);
        self.update(io.now());
        if address == CONTROL_2 && value & SOFT_RESET != 0 {
            self.reset(io);
            self.registers[CONTROL_2] = SOFT_RESET;
            return true;
        }
        if address != CONTROL_2 && self.registers[CONTROL_2] & SOFT_RESET != 0 {
            io.warn(Kind::Silent, |name| format!("{name} is still in its soft reset, because nothing ended it"));
            return true;
        }
        match address {
            CONTROL_1 => {
                let before = self.mode();
                self.registers[CONTROL_1] = value & 0xFB;
                if before != Mode::Suspend && self.mode() != Mode::Suspend && before != self.mode() {
                    io.warn(Kind::Signal, |name| {
                        format!("{name} is switched from one measuring mode to another directly, which its datasheet forbids")
                    });
                }
                self.configure(io.now());
            }
            CONTROL_2 => {
                self.registers[CONTROL_2] = value;
                self.configure(io.now());
            }
            // 9.2.5: only in continuous mode
            CONTROL_3 if value & SELF_TEST != 0 && self.mode() == Mode::Continuous => {
                self.registers[CONTROL_3] = SELF_TEST;
                self.registers[STATUS] &= !SELF_TEST_READY;
                io.cancel(SELF_TEST_DONE);
                io.after(self.self_test, SELF_TEST_DONE);
            }
            _ => {}
        }
        true
    }

    fn timer(&mut self, io: &mut Io, _token: u32) {
        self.update(io.now());
        // 7.3: good chips answer between -50 and -1
        self.registers[SELF_TEST_DATA..SELF_TEST_DATA + 3].copy_from_slice(&[-25_i8 as u8; 3]);
        self.registers[STATUS] |= SELF_TEST_READY;
        self.registers[CONTROL_3] = 0;
        self.registers[CONTROL_1] &= !3; // 6.2.3
        self.sampler.stop();
    }

    fn drawing(&self) -> [(&'static str, f64); 2] {
        // Table 2 gives five rates for normal mode, all on one line through zero, and two currents for each: OSR1 of 8 takes
        // ten parts where 1 takes three. The steps between are taken to be on a line as well.
        let rate = [1.0, 10.0, 50.0, 100.0, 200.0, 200.0, 200.0, 200.0][usize::from(self.registers[CONTROL_2] >> 4 & 7)];
        let readings = f64::from(8 >> (self.registers[CONTROL_1] >> 3 & 3));
        match self.mode() {
            _ if !self.sampler.is_running() => [("suspend", 1.0), ("", 0.0)],
            Mode::Normal => [("suspend", 1.0), ("normal_100hz", rate / 100.0 * (2.0 + readings) / 10.0)],
            _ => [("continuous", 1.0), ("", 0.0)],
        }
    }
    fn describe(&self) -> Value {
        let mut state = json!({
            "mode": match self.mode() {
                Mode::Suspend => "suspend",
                Mode::Normal => "normal",
                Mode::Single => "single",
                Mode::Continuous => "continuous",
            },
            "measuring": self.sampler.is_running(),
            "noise": self.noise_factor,
            "samples": self.samples,
        });
        self.field.describe(&mut state);
        state
    }
    fn settings(&self) -> Vec<Setting> {
        Field::SETTINGS.to_vec()
    }
    fn set(&mut self, _io: &mut Io, key: &str, value: &Value) -> Result<(), String> {
        if key == "noise" {
            self.noise_factor = noise_factor(Some(value));
        } else if !self.field.set(key, value)? {
            return unknown(key);
        }
        Ok(())
    }
}

pub const QMC6309: Model = Model {
    name: "QMC6309",
    roles: &["VDD", "GND", "SCL", "SDA"],
    needs: &[
        "supply",
        "supply_max",
        "signal_headroom",
        "input_levels",
        "i2c_addresses",
        "start_up_us",
        "chip_id",
        "sensitivity",
        "continuous_hz",
        "self_test_us",
    ],
    ..I2C
};

board::module! { parts: { &QMC6309 => new } }
