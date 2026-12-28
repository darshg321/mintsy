//! TCS3400 and TCS3472 (TCS34725) colour sensors. Figure numbers refer to the ams datasheet TCS3400 v1-06, table numbers to
//! TAOS135 of August 2012. The registers of both are the same but for a few; the older one has a command byte in front.
use board::{Figures, Kind, Model, Ns, Part, PartSpec, Setting, Severity, Story};
use kit::bus::I2C;
use kit::bus::shell::{self, Device, Framing, Io, REGISTERS};
use kit::bus::{Light, Line, unknown};
use kit::noise::{Noise, noise_factor};
use serde_json::{Value, json};

// Figure 19, without the highest bit
const ENABLE: usize = 0x00;
const ATIME: usize = 0x01;
const WTIME: usize = 0x03;
const LOW_THRESHOLD: usize = 0x04;
const HIGH_THRESHOLD: usize = 0x06;
const PERSISTENCE: usize = 0x0C;
const CONFIG: usize = 0x0D;
const CONTROL: usize = 0x0F;
const AUX: usize = 0x10;
const REVISION: usize = 0x11;
const ID: usize = 0x12;
const STATUS: usize = 0x13;
const DATA: usize = 0x14;
const LAST: usize = 0x1B;
const IR: usize = 0x40;
const FORCE_INTERRUPT: usize = 0x64;
const CLEAR_CHANNEL: usize = 0x66;
const CLEAR_ALL: usize = 0x67;

// ENABLE, figure 20
const POWER: u8 = 0x01;
const ADC: u8 = 0x02;
const WAIT: u8 = 0x08;
const INTERRUPT: u8 = 0x10;
const SLEEP_AFTER_INTERRUPT: u8 = 0x40;
// STATUS, figure 30
const VALID: u8 = 0x01;
const OUT_OF_RANGE: u8 = 0x10;
const SATURATED: u8 = 0x80;

/// A register address that does not exist.
const NOWHERE: u16 = u16::MAX;

const CYCLE_DONE: u32 = 0;

struct Tcs34xx {
    /// TCS3472: a command byte selects register and protocol.
    has_command: bool,
    chip_id: u8,
    step: Ns,
    init: Ns,
    /// Relative to the setting "16x".
    gains: Vec<f64>,
    /// Counts per uW/cm2 of the clear channel for red, green, blue and infrared light, at 16x and ten steps. The last one
    /// is what the infrared channel sees; the filter keeps it off the others.
    responsivity: Vec<f64>,
    /// Shares of the clear counts in the red, green and blue channel, for red, green and blue light in turn.
    shares: Vec<f64>,

    interrupt: Line,
    registers: [u8; 0x20],
    infrared: bool,
    /// High byte that belongs to the low byte read last.
    shadow: u8,
    repeat: bool,
    out_of_range: u8,
    asleep: bool,
    light: Light,
    noise: Noise,
    noise_factor: f64,
    cycles: u64,
    /// The last result went beyond the end of the range.
    saturated: bool,
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let device = Tcs34xx {
        has_command: figures.value("command_byte").and_then(Value::as_bool).unwrap_or(false),
        chip_id: figures.number("chip_id") as u8,
        step: figures.micros("step_us"),
        init: figures.micros("init_us"),
        gains: figures.list("gains"),
        responsivity: figures.list("responsivity"),
        shares: figures.list("color_shares"),
        interrupt: Line::default(),
        registers: [0; 0x20],
        infrared: false,
        shadow: 0,
        repeat: false,
        out_of_range: 0,
        asleep: false,
        light: Light::default(),
        noise: Noise::new(&spec.reference),
        noise_factor: noise_factor(spec.params.get("noise")),
        cycles: 0,
        saturated: false,
    };
    shell::part(spec, &TCS34XX, device)
}

impl Tcs34xx {
    fn word(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.registers[at], self.registers[at + 1]])
    }
    /// ATIME and WTIME count down to 256.
    fn steps(&self, register: usize) -> u32 {
        256 - u32::from(self.registers[register])
    }

    /// Time until the next result, without the warm-up.
    fn cycle(&self) -> Ns {
        let enable = self.registers[ENABLE];
        let long = if self.registers[CONFIG] & 2 != 0 { 12 } else { 1 };
        let wait = if enable & WAIT != 0 { Ns::from(self.steps(WTIME)) * long } else { 0 };
        self.init + self.step * (wait + Ns::from(self.steps(ATIME)))
    }

    /// Clear, red, green, blue and infrared counts, and whether the converter reached its end.
    fn counts(&mut self) -> ([u16; 5], bool) {
        let gain = self.gains.get(usize::from(self.registers[CONTROL] & 3)).copied().unwrap_or(1.0) / 16.0;
        let scale = gain * f64::from(self.steps(ATIME)) / 10.0;
        let light = self.light.irradiance();
        let mut channels = [0.0; 5];
        for (color, irradiance) in light.into_iter().take(3).enumerate() {
            let clear = irradiance * self.responsivity.get(color).copied().unwrap_or(0.0) * scale;
            channels[0] += clear;
            for channel in 0..3 {
                channels[1 + channel] += clear * self.shares.get(3 * color + channel).copied().unwrap_or(0.0);
            }
        }
        channels[4] = light[3] * self.responsivity.get(3).copied().unwrap_or(0.0) * scale;
        let highest = f64::from(self.steps(ATIME) * 1024).min(65535.0); // figure 21
        let saturated = channels.iter().any(|counts| *counts > highest);
        let counts = channels.map(|counts| {
            // figure 11: the dark count wanders by about one
            let noise = if self.noise_factor > 0.0 { self.noise.gauss() * self.noise_factor } else { 0.0 };
            (counts + noise).round().clamp(0.0, highest) as u16
        });
        (counts, saturated)
    }

    fn finish_cycle(&mut self, io: &mut Io) {
        let (mut counts, saturated) = self.counts();
        if self.infrared {
            counts[0] = counts[4]; // figure 32
        }
        for (channel, value) in counts.into_iter().take(4).enumerate() {
            self.registers[DATA + 2 * channel..DATA + 2 * channel + 2].copy_from_slice(&value.to_le_bytes());
        }
        self.cycles += 1;
        self.saturated = saturated;
        self.registers[STATUS] |= VALID;
        if saturated && !self.has_command {
            self.registers[STATUS] |= SATURATED;
        }

        let outside = counts[0] < self.word(LOW_THRESHOLD) || counts[0] > self.word(HIGH_THRESHOLD);
        self.out_of_range = if outside { self.out_of_range.saturating_add(1) } else { 0 };
        let needed = match self.registers[PERSISTENCE] & 0x0F {
            few @ 0..=3 => few,
            more => 5 * (more - 3), // figure 24
        };
        if self.out_of_range >= needed {
            self.registers[STATUS] |= OUT_OF_RANGE;
        }
        let sleeps = self.registers[ENABLE] & SLEEP_AFTER_INTERRUPT != 0 && !self.has_command;
        self.asleep = self.show_interrupt(io) && sleeps;
        if !self.asleep {
            io.after(self.cycle(), CYCLE_DONE);
        }
    }

    /// True if the output is active.
    fn show_interrupt(&self, io: &mut Io) -> bool {
        let status = self.registers[STATUS];
        let active = (status & OUT_OF_RANGE != 0 && self.registers[ENABLE] & INTERRUPT != 0)
            || (status & SATURATED != 0 && self.registers[AUX] & 0x20 != 0);
        self.interrupt.pull_low(io, active);
        active
    }

    fn clear_interrupt(&mut self, io: &mut Io, flags: u8) {
        self.registers[STATUS] &= !flags;
        self.out_of_range = 0;
        if !self.show_interrupt(io) && std::mem::take(&mut self.asleep) {
            io.after(self.cycle(), CYCLE_DONE);
        }
    }

    fn enable(&mut self, io: &mut Io, value: u8) {
        let running = |enable: u8| enable & (POWER | ADC) == POWER | ADC;
        let before = self.registers[ENABLE];
        self.registers[ENABLE] = value;
        if running(value) && !running(before) {
            let warm_up = if before & POWER == 0 { self.init } else { 0 };
            io.after(warm_up + self.cycle(), CYCLE_DONE);
        } else if !running(value) {
            io.cancel(CYCLE_DONE);
            self.asleep = false;
            self.registers[STATUS] &= !(VALID | SATURATED);
        }
        self.show_interrupt(io);
    }
}

impl Device for Tcs34xx {
    const FRAMING: Option<Framing> = Some(REGISTERS);

    fn attach(&mut self, io: &mut Io) {
        self.interrupt = Line::find(io, "INT");
    }

    fn reset(&mut self, io: &mut Io) {
        io.cancel(CYCLE_DONE);
        self.registers = [0; 0x20];
        self.registers[ATIME] = 0xFF;
        self.registers[WTIME] = 0xFF;
        self.registers[ID] = self.chip_id;
        if !self.has_command {
            self.registers[CONFIG] = 0x40;
        }
        (self.infrared, self.shadow, self.repeat, self.out_of_range, self.asleep) = (false, 0, false, 0, false);
    }

    /// TCS3400: the address has its highest bit set. TCS3472, table 4: bit 7 marks a command, bits 5 and 6 its type.
    fn locate(&mut self, io: &mut Io, first: u8, _spi: bool) -> u16 {
        self.repeat = self.has_command && first & 0x60 == 0;
        match first {
            0x80.. if !self.has_command => u16::from(first & 0x7F),
            0x80..=0xBF => u16::from(first & 0x1F),
            0xE6 => {
                self.clear_interrupt(io, OUT_OF_RANGE);
                NOWHERE
            }
            _ => NOWHERE,
        }
    }
    /// The "repeated byte" protocol stays at one register. Many drivers read both bytes of a result with it, and that
    /// works, so a result counts as one register.
    fn next(&self, address: u16) -> u16 {
        match usize::from(address) {
            DATA..=LAST if self.repeat => address ^ 1,
            _ if self.repeat || address == NOWHERE => address,
            _ => address + 1,
        }
    }

    fn peek(&self, address: u16) -> u8 {
        match usize::from(address) {
            // figure 31: the high byte that goes with the low byte read before
            high @ DATA..=LAST if high % 2 == 1 => self.shadow,
            AUX | REVISION if self.has_command => 0,
            register @ 0..=LAST => self.registers[register],
            IR if !self.has_command => u8::from(self.infrared) << 7,
            _ => 0,
        }
    }
    fn taken(&mut self, io: &mut Io, address: u16) {
        let address = usize::from(address);
        if (DATA..LAST).contains(&address) && address % 2 == 0 {
            self.shadow = self.registers[address + 1];
            if self.saturated {
                let limit = (self.steps(ATIME) * 1024).min(65535);
                io.tell(Severity::Warning, Kind::Limits, |name| {
                    Story::new(format!("{name} is read at the end of its range: there is more light than its settings allow"))
                        .shows("highest count", limit.to_string())
                });
            }
        }
    }

    fn poke(&mut self, io: &mut Io, address: u16, value: u8) -> bool {
        match usize::from(address) {
            ENABLE => self.enable(io, value),
            register @ (ATIME | WTIME | LOW_THRESHOLD..=0x07 | PERSISTENCE | CONFIG | CONTROL) => {
                self.registers[register] = value;
            }
            AUX if !self.has_command => {
                self.registers[AUX] = value;
                self.show_interrupt(io);
            }
            IR if !self.has_command => self.infrared = value & 0x80 != 0,
            FORCE_INTERRUPT if !self.has_command => {
                self.registers[STATUS] |= OUT_OF_RANGE;
                self.show_interrupt(io);
            }
            CLEAR_CHANNEL | CLEAR_ALL if !self.has_command => self.clear_interrupt(io, OUT_OF_RANGE | SATURATED),
            _ => {}
        }
        true
    }

    fn timer(&mut self, io: &mut Io, _token: u32) {
        self.finish_cycle(io);
    }

    fn drawing(&self) -> [(&'static str, f64); 2] {
        let mode = match self.registers[ENABLE] & (POWER | ADC) {
            0 | ADC => "sleep",
            POWER => "wait",
            _ => "measure",
        };
        [(mode, 1.0), ("", 0.0)]
    }
    fn describe(&self) -> Value {
        let channels = [0, 1, 2, 3].map(|channel| self.word(DATA + 2 * channel));
        let mut state = json!({
            "on": self.registers[ENABLE] & (POWER | ADC) == POWER | ADC,
            "raw": { "clear": channels[0], "red": channels[1], "green": channels[2], "blue": channels[3] },
            "interrupt": self.registers[STATUS] & OUT_OF_RANGE != 0,
            "noise": self.noise_factor,
            "measurements": self.cycles,
        });
        self.light.describe(&mut state);
        state
    }
    fn settings(&self) -> Vec<Setting> {
        Light::SETTINGS.to_vec()
    }
    fn set(&mut self, _io: &mut Io, key: &str, value: &Value) -> Result<(), String> {
        if key == "noise" {
            self.noise_factor = noise_factor(Some(value));
        } else if !self.light.set(key, value)? {
            return unknown(key);
        }
        Ok(())
    }
}

pub const TCS34XX: Model = Model {
    name: "TCS34xx",
    roles: &["VDD", "GND", "SCL", "SDA", "INT", "NC"],
    needs: &[
        "supply",
        "supply_max",
        "signal_max",
        "i2c_addresses",
        "chip_id",
        "step_us",
        "init_us",
        "gains",
        "responsivity",
        "color_shares",
    ],
    ..I2C
};

board::module! { parts: { &TCS34XX => new } }
