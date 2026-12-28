//! BMP280 barometer. Section and table numbers refer to Bosch BST-BMP280-DS001 rev 1.19.
//!
//! The model is given a pressure and a temperature and looks for the raw ADC words that Bosch's own compensation
//! formula turns back into them, so the firmware's maths is exercised for real.
use board::{Ctx, I2cTarget, Lanes, Level, Ns, Part, PartSpec, PinId, Setting, Severity, SpiTarget};
use library::Figures;
use serde_json::{Value, json};

const US: Ns = 1_000;
const MS: Ns = 1_000_000;

/// 4.3.3: the trimming is copied again before every conversion. Duration not specified.
const TRIM_COPY: Ns = 100 * US;

const SKIPPED: u32 = 0x80000;

/// The datasheet's sample trimming values, page 23: T1..T3, P1..P9. T1 and P1 are unsigned.
const TRIM: [i32; 12] = [27504, 26435, -1000, 36477, -10685, 3024, 2855, 140, -7, 15500, -14600, 6000];

// Timer tokens
const READY: u32 = 0;
const MEASURED: u32 = 1;
const STANDBY_OVER: u32 = 2;

/// 3.11.3, 32-bit integer version. Returns `t_fine`; the temperature in 0.01 C is `(t_fine * 5 + 128) >> 8`.
fn fine_temperature(adc: u32) -> i32 {
    let adc = adc as i32;
    let near = (((adc >> 3) - (TRIM[0] << 1)) * TRIM[1]) >> 11;
    let offset = (adc >> 4) - TRIM[0];
    near + ((((offset * offset) >> 12) * TRIM[2]) >> 14)
}

/// 3.11.3, 64-bit integer version. Pascal in Q24.8.
fn pressure_q8(adc: u32, t_fine: i32) -> i64 {
    let trim = |n: usize| i64::from(TRIM[2 + n]); // P1 is trim(1)
    let t = i64::from(t_fine) - 128_000;
    let offset = t * t * trim(6) + ((t * trim(5)) << 17) + (trim(4) << 35);
    let gain = ((t * t * trim(3)) >> 8) + ((t * trim(2)) << 12);
    let gain = (((1_i64 << 47) + gain) * trim(1)) >> 33;
    if gain == 0 {
        return 0;
    }
    let p = ((((1_048_576 - i64::from(adc)) << 31) - offset) * 3125) / gain;
    let square = (trim(9) * (p >> 13) * (p >> 13)) >> 25;
    let linear = (trim(8) * p) >> 19;
    ((p + square + linear) >> 8) + (trim(7) << 4)
}

/// Smallest 20-bit ADC word for which `reached` holds. `reached` must flip once from false to true.
fn search(reached: impl Fn(u32) -> bool) -> u32 {
    let (mut low, mut high) = (0, 0xF_FFFF);
    while low < high {
        let middle = u32::midpoint(low, high);
        if reached(middle) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

fn temperature_word(celsius: f64) -> u32 {
    let wanted = (celsius * 5120.0).round() as i32;
    search(|adc| fine_temperature(adc) >= wanted)
}

fn pressure_word(pascal: f64, t_fine: i32) -> u32 {
    let wanted = (pascal * 256.0).round() as i64;
    // The last word at or above the target: firmware drops the fraction, so aiming low would lose a pascal.
    search(|adc| pressure_q8(adc, t_fine) < wanted).saturating_sub(1)
}

/// Tables 4 and 5: register code to number of samples.
fn oversampling(code: u8) -> u32 {
    [0, 1, 2, 4, 8, 16, 16, 16][usize::from(code & 7)]
}

/// International standard atmosphere, sea level 1013.25 hPa.
fn altitude_to_pressure(metres: f64) -> f64 {
    101_325.0 * (1.0 - metres / 44_330.77).max(0.0).powf(1.0 / 0.190_263)
}

/// Repeatable white noise: `SplitMix64` through Box-Muller, seeded by the part's reference.
pub(crate) struct Noise {
    state: u64,
}

impl Noise {
    pub(crate) fn new(name: &str) -> Self {
        let seed = name.bytes().fold(0xCBF2_9CE4_8422_2325, |h: u64, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3));
        Self { state: seed }
    }
    fn uniform(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((z ^ (z >> 31)) >> 11) as f64 / (1_u64 << 53) as f64
    }
    /// Mean 0, standard deviation 1.
    pub(crate) fn gauss(&mut self) -> f64 {
        let radius = (-2.0 * (1.0 - self.uniform()).ln()).sqrt();
        radius * (std::f64::consts::TAU * self.uniform()).cos()
    }
}

/// `noise` as a param or setting: true, false or a factor on the datasheet value.
pub(crate) fn noise_factor(value: Option<&Value>) -> f64 {
    value.map_or(0.0, |v| v.as_f64().unwrap_or(if v.as_bool() == Some(true) { 1.0 } else { 0.0 })).max(0.0)
}

/// One output channel with its IIR memory (3.3.3), kept in 1/256 of an ADC step.
#[derive(Clone, Copy, Default)]
struct Channel {
    memory: Option<i64>,
}

impl Channel {
    fn filter(&mut self, word: u32, coefficient: i64) -> u32 {
        let fresh = i64::from(word) << 8;
        let value = self.memory.map_or(fresh, |old| (old * (coefficient - 1) + fresh) / coefficient);
        self.memory = Some(value);
        ((value + 128) >> 8).clamp(0, 0xF_FFFF) as u32
    }
}

#[derive(Clone, Copy)]
struct Pins {
    vdd: PinId,
    vddio: PinId,
    gnd: PinId,
    csb: PinId,
    sck: PinId,
    sdi: PinId,
    sdo: PinId,
}

impl Pins {
    fn find(ctx: &Ctx) -> Option<Self> {
        Some(Self {
            vdd: ctx.pin("VDD")?,
            vddio: ctx.pin("VDDIO")?,
            gnd: ctx.pin("GND")?,
            csb: ctx.pin("CSB")?,
            sck: ctx.pin("SCK")?,
            sdi: ctx.pin("SDI")?,
            sdo: ctx.pin("SDO")?,
        })
    }
    fn limit_signals(self, ctx: &mut Ctx, highest: f64) {
        for pin in [self.csb, self.sck, self.sdi, self.sdo] {
            ctx.limit_volts(pin, -0.3, highest);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Address,
    Read,
    Write,
}

/// The figures of its entry in `library/`, times in nanoseconds.
#[derive(Debug, Clone, Copy)]
struct Sheet {
    supply_vdd: [f64; 2],
    supply_vddio: [f64; 2],
    supply_max: f64,
    signal_headroom: f64,
    input_levels: [f64; 2],
    csb_pull_up: f64,
    spi_max_hz: u32,
    addresses: [u8; 2],
    start_up: Ns,
    trim_copied: Ns,
    chip_id: u8,
}

impl Sheet {
    fn read(spec: &PartSpec) -> Self {
        let figures = Figures::of(&spec.model, &spec.params);
        Self {
            supply_vdd: figures.range("supply_vdd"),
            supply_vddio: figures.range("supply_vddio"),
            supply_max: figures.number("supply_max"),
            signal_headroom: figures.number("signal_headroom"),
            input_levels: figures.range("input_levels"),
            csb_pull_up: figures.number("csb_pull_up"),
            spi_max_hz: figures.number("spi_max_hz") as u32,
            addresses: figures.range("i2c_addresses").map(|address| address as u8),
            start_up: figures.micros("start_up_us"),
            trim_copied: figures.micros("trim_copied_us"),
            chip_id: figures.number("chip_id") as u8,
        }
    }
}

pub struct Bmp280 {
    sheet: Sheet,
    reference: String,
    pins: Option<Pins>,
    ready: bool,
    powered_at: Ns,
    /// 5.1: CSB seen low once turns I2C off until the next power-on reset.
    spi_only: bool,
    phase: Phase,
    address: u8,
    ctrl_meas: u8,
    config: u8,
    data: [u8; 6],
    /// Copy taken at the start of a burst, so it stays coherent (3.10).
    shadow: [u8; 6],
    measuring: Option<Ns>,
    /// 3.6.4: one command waits for the running measurement, later ones are dropped.
    queued: Option<u8>,
    temperature: Channel,
    pressure: Channel,

    pressure_pa: f64,
    temperature_c: f64,
    noise: Noise,
    noise_factor: f64,
    measurements: u64,
}

pub fn new(spec: &PartSpec) -> Box<dyn Part> {
    Box::new(Bmp280 {
        sheet: Sheet::read(spec),
        reference: spec.reference.clone(),
        pins: None,
        ready: false,
        powered_at: 0,
        spi_only: false,
        phase: Phase::Address,
        address: 0,
        ctrl_meas: 0,
        config: 0,
        data: [0; 6],
        shadow: [0; 6],
        measuring: None,
        queued: None,
        temperature: Channel::default(),
        pressure: Channel::default(),
        pressure_pa: 101_325.0,
        temperature_c: 25.0,
        noise: Noise::new(&spec.reference),
        noise_factor: noise_factor(spec.params.get("noise")),
        measurements: 0,
    })
}

impl Bmp280 {
    fn reset(&mut self, ctx: &mut Ctx) {
        for token in [READY, MEASURED, STANDBY_OVER] {
            ctx.cancel(token);
        }
        self.ready = false;
        self.powered_at = ctx.now();
        self.phase = Phase::Address;
        self.ctrl_meas = 0;
        self.config = 0;
        self.data = [0x80, 0, 0, 0x80, 0, 0]; // table 18
        self.shadow = self.data;
        self.measuring = None;
        self.queued = None;
        self.temperature = Channel::default();
        self.pressure = Channel::default();
        ctx.after(self.sheet.start_up, READY);
    }

    // ---- measuring --------------------------------------------------------------------------------------
    fn command(&mut self, ctx: &mut Ctx, value: u8) {
        if self.measuring.is_some() {
            self.queued.get_or_insert(value);
            return;
        }
        ctx.cancel(STANDBY_OVER);
        self.ctrl_meas = value;
        if value & 3 != 0 {
            self.measure(ctx);
        }
    }

    fn measure(&mut self, ctx: &mut Ctx) {
        // Typical times behind table 13: 1 ms, 2 ms per sample and 0.5 ms to switch to pressure.
        let temperature = Ns::from(oversampling(self.ctrl_meas >> 5));
        let pressure = Ns::from(oversampling(self.ctrl_meas >> 2));
        let switching = if pressure > 0 { 500 * US } else { 0 };
        self.measuring = Some(ctx.now());
        ctx.after(MS + 2 * MS * (temperature + pressure) + switching, MEASURED);
    }

    fn finish(&mut self, ctx: &mut Ctx) {
        self.measuring = None;
        self.measurements += 1;
        self.convert();
        if self.ctrl_meas & 3 != 3 {
            self.ctrl_meas &= !3; // forced mode falls back to sleep
        }
        if let Some(value) = self.queued.take() {
            self.command(ctx, value);
        } else if self.ctrl_meas & 3 == 3 {
            const STANDBY_US: [Ns; 8] = [500, 62_500, 125_000, 250_000, 500_000, 1_000_000, 2_000_000, 4_000_000]; // table 11
            ctx.after(STANDBY_US[usize::from(self.config >> 5)] * US, STANDBY_OVER);
        }
    }

    fn convert(&mut self) {
        let coefficient = [1, 2, 4, 8, 16, 16, 16, 16][usize::from(self.config >> 2 & 7)]; // table 6
        let samples = [oversampling(self.ctrl_meas >> 5), oversampling(self.ctrl_meas >> 2)];
        // Tables 4 and 5: 16 bits and one more per doubling; the filter output always has 20.
        let resolution = |word: u32, samples: u32| if coefficient > 1 { word } else { word & !((16 / samples.max(1)) - 1) };
        let (mut celsius, mut pascal) = (self.temperature_c, self.pressure_pa);
        if self.noise_factor > 0.0 {
            // Tables 8 and 9, filter off
            let level = |table: [f64; 5], samples: u32| table[samples.max(1).ilog2().min(4) as usize];
            celsius += self.noise.gauss() * self.noise_factor * level([0.005, 0.004, 0.003, 0.003, 0.002], samples[0]);
            pascal += self.noise.gauss() * self.noise_factor * level([3.3, 2.6, 2.1, 1.6, 1.3], samples[1]);
        }
        let mut words = [SKIPPED; 2];
        if samples[0] > 0 {
            words[0] = resolution(self.temperature.filter(temperature_word(celsius), coefficient), samples[0]);
        }
        if samples[1] > 0 {
            // The pressure word depends on the temperature the firmware is going to compute.
            let t_fine = fine_temperature(words[0]);
            words[1] = resolution(self.pressure.filter(pressure_word(pascal, t_fine), coefficient), samples[1]);
        }
        for (at, word) in [(0, words[1]), (3, words[0])] {
            self.data[at..at + 3].copy_from_slice(&(word << 4).to_be_bytes()[1..]);
        }
    }

    /// Somebody talks to a chip that is still starting.
    #[cold]
    fn too_early(&self, ctx: &mut Ctx) {
        let name = &self.reference;
        ctx.report(Severity::Warning, "baro-not-started", &[name], || {
            format!("{name} was addressed within 2 ms of power-up or a reset, when it does not answer yet")
        });
    }

    // ---- registers (chapter 4) --------------------------------------------------------------------------
    fn status(&self, now: Ns) -> u8 {
        let copying =
            now < self.powered_at + self.sheet.trim_copied || self.measuring.is_some_and(|start| now < start + TRIM_COPY);
        u8::from(self.measuring.is_some()) << 3 | u8::from(copying)
    }

    fn begin(&mut self, address: u8) {
        self.address = address;
        self.shadow = self.data;
    }

    fn read_next(&mut self, now: Ns) -> u8 {
        let value = self.peek(now);
        self.address = self.address.wrapping_add(1);
        value
    }
    fn peek(&self, now: Ns) -> u8 {
        let address = self.address;
        match address {
            0x88..=0x9F => {
                let word = TRIM[usize::from(address - 0x88) / 2] as u16;
                word.to_le_bytes()[usize::from(address & 1)]
            }
            0xD0 => self.sheet.chip_id,
            0xF3 => self.status(now),
            0xF4 => self.queued.unwrap_or(self.ctrl_meas),
            0xF5 => self.config,
            0xF7..=0xFC => self.shadow[usize::from(address - 0xF7)],
            _ => 0,
        }
    }

    fn write_register(&mut self, ctx: &mut Ctx, value: u8) {
        match self.address {
            0xE0 if value == 0xB6 => self.reset(ctx),
            0xF4 => self.command(ctx, value),
            0xF5 if self.ctrl_meas & 3 == 3 => {
                let name = &self.reference;
                ctx.report(Severity::Warning, "baro-config-ignored", &[name], || {
                    format!("{name}: config was written in normal mode, where the BMP280 may ignore it; go to sleep mode first")
                });
            }
            0xF5 => {
                self.config = value & 0xFD;
                self.temperature = Channel::default(); // 3.3.3: writing the filter setting restarts it
                self.pressure = Channel::default();
            }
            _ => {}
        }
    }
}

impl Part for Bmp280 {
    fn start(&mut self, ctx: &mut Ctx) {
        let Some(pins) = Pins::find(ctx) else {
            let name = &self.reference;
            ctx.report(Severity::Error, "part-pins-missing", &[name], || {
                format!("{name}: supply or bus pins are not identified")
            });
            return;
        };
        // Lowest operating voltage (table 2) up to the absolute maximum (table 3).
        let Sheet { supply_vdd, supply_vddio, supply_max, .. } = self.sheet;
        for (supply, [lowest, _]) in [(pins.vdd, supply_vdd), (pins.vddio, supply_vddio)] {
            ctx.require_power(supply, pins.gnd, lowest, supply_max);
            ctx.limit_volts(supply, -0.3, supply_max);
        }
        self.pins = Some(pins);
        ctx.pull(pins.csb, pins.vddio, self.sheet.csb_pull_up);
        pins.limit_signals(ctx, supply_vddio[1] + self.sheet.signal_headroom);
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        let Some(pins) = self.pins else { return };
        if !on {
            self.ready = false;
            self.measuring = None;
            for token in [READY, MEASURED, STANDBY_OVER] {
                ctx.cancel(token);
            }
            return;
        }
        let volts = ctx.volts(pins.vddio).unwrap_or(3.3);
        let [low, high] = self.sheet.input_levels;
        ctx.set_io(volts, low * volts, high * volts);
        pins.limit_signals(ctx, volts + self.sheet.signal_headroom);
        if volts.max(ctx.volts(pins.vdd).unwrap_or(0.0)) > self.sheet.supply_vdd[1] + 0.05 {
            let (name, limit) = (&self.reference, self.sheet.supply_vdd[1]);
            ctx.report(Severity::Error, "supply-too-high", &[name], || {
                format!("{name} runs above its {limit:.1} V limit and may be damaged")
            });
        }
        self.spi_only = ctx.level(pins.csb) == Level::Low;
        self.reset(ctx);
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        match token {
            READY => self.ready = true,
            MEASURED => self.finish(ctx),
            _ => self.measure(ctx),
        }
    }

    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        self.pins.is_some().then_some(self as &mut dyn SpiTarget)
    }
    fn i2c(&mut self) -> Option<&mut dyn I2cTarget> {
        self.pins.is_some().then_some(self as &mut dyn I2cTarget)
    }

    fn describe(&self) -> Value {
        let word =
            |at: usize| u32::from(self.data[at]) << 12 | u32::from(self.data[at + 1]) << 4 | u32::from(self.data[at + 2]) >> 4;
        let mode = ["sleep", "forced", "forced", "normal"][usize::from(self.ctrl_meas & 3)];
        json!({
            "ready": self.ready,
            "interface": if self.spi_only { "spi" } else { "i2c" },
            "pressure_pa": self.pressure_pa,
            "temperature_c": self.temperature_c,
            "noise": self.noise_factor,
            "mode": mode,
            "raw": { "pressure": word(0), "temperature": word(3) },
            "measurements": self.measurements,
        })
    }

    fn settings(&self) -> Vec<Setting> {
        vec![
            Setting::number("pressure_pa", "Air pressure", [30e3, 110e3], 10.0, "Pa"),
            Setting::number("temperature_c", "Temperature", [-40.0, 85.0], 0.1, "°C"),
        ]
    }
    fn set(&mut self, _ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        if key == "noise" {
            self.noise_factor = noise_factor(Some(value));
            return Ok(());
        }
        let number = value.as_f64().ok_or_else(|| format!("{key} needs a number"))?;
        match key {
            "pressure_pa" if number >= 0.0 => self.pressure_pa = number,
            "pressure_pa" => return Err("pressure_pa cannot be negative".into()),
            "altitude_m" => self.pressure_pa = altitude_to_pressure(number),
            "temperature_c" => self.temperature_c = number.clamp(-100.0, 200.0),
            _ => return Err(format!("no setting named {key}")),
        }
        Ok(())
    }
}

impl SpiTarget for Bmp280 {
    fn pins(&self) -> [PinId; 4] {
        self.pins.map_or([PinId(u32::MAX); 4], |p| [p.csb, p.sck, p.sdi, p.sdo])
    }
    fn max_hz(&self) -> u32 {
        self.sheet.spi_max_hz
    }
    fn supports_mode(&self, mode: u8) -> bool {
        matches!(mode, 0 | 3)
    }
    fn select(&mut self, _ctx: &mut Ctx, selected: bool) {
        self.spi_only |= selected;
        self.phase = Phase::Address;
    }
    fn exchange(&mut self, ctx: &mut Ctx, mosi: u8) -> u8 {
        if !self.ready {
            self.too_early(ctx);
            return 0xFF;
        }
        match self.phase {
            Phase::Address => {
                self.begin(mosi | 0x80); // 5.3: bit 7 of the address is replaced by read/write
                self.phase = if mosi & 0x80 != 0 { Phase::Read } else { Phase::Write };
            }
            Phase::Read => return self.read_next(ctx.now()),
            Phase::Write => {
                self.phase = Phase::Address; // register and data alternate
                self.write_register(ctx, mosi);
            }
        }
        0xFF
    }
    fn next_out(&self, ctx: &Ctx) -> u8 {
        if self.ready && self.phase == Phase::Read { self.peek(ctx.now()) } else { 0xFF }
    }
    /// `spi3w_en` moves the answer to SDI and leaves SDO floating.
    fn lanes(&self) -> Lanes {
        Lanes { count: 1, reads: self.config & 1 == 0 || self.phase != Phase::Read }
    }
}

impl I2cTarget for Bmp280 {
    fn pins(&self) -> [PinId; 2] {
        self.pins.map_or([PinId(u32::MAX); 2], |p| [p.sck, p.sdi])
    }
    fn start(&mut self, ctx: &mut Ctx, address: u8, read: bool) -> bool {
        let Some(pins) = self.pins else { return false };
        if !self.sheet.addresses.contains(&address) {
            return false;
        }
        let name = &self.reference;
        if self.spi_only {
            ctx.report(Severity::Error, "baro-locked-to-spi", &[name], || {
                format!("{name}: CSB was low once, so I2C is off until the next power cycle; tie CSB to VDDIO for I2C")
            });
            return false;
        }
        let own = match ctx.level(pins.sdo) {
            Level::Low => self.sheet.addresses[0],
            Level::High => self.sheet.addresses[1],
            Level::Floating => {
                ctx.report(Severity::Error, "baro-address-floating", &[name], || {
                    format!("{name}: SDO floats, so its I2C address is undefined; tie it to GND (0x76) or VDDIO (0x77)")
                });
                return false;
            }
        };
        if own != address {
            return false;
        }
        if !self.ready {
            self.too_early(ctx);
            return false;
        }
        if read {
            self.begin(self.address);
        }
        self.phase = if read { Phase::Read } else { Phase::Address };
        true
    }
    fn write(&mut self, ctx: &mut Ctx, value: u8) -> bool {
        if self.phase == Phase::Address {
            self.address = value;
            self.phase = Phase::Write;
        } else {
            self.phase = Phase::Address; // 5.2.1: register and data alternate
            self.write_register(ctx, value);
        }
        true
    }
    fn read(&mut self, ctx: &mut Ctx) -> u8 {
        self.read_next(ctx.now())
    }
    fn stop(&mut self, _ctx: &mut Ctx) {
        self.phase = Phase::Address;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Page 23: UT 519888 and UP 415148 give 25.08 C and 100653 Pa.
    #[test]
    fn compensation_matches_the_datasheet_example() {
        let t_fine = fine_temperature(519_888);
        assert_eq!((t_fine * 5 + 128) >> 8, 2508);
        assert_eq!(pressure_q8(415_148, t_fine) / 256, 100_653);
    }

    /// The inverse is only valid if the forward formula is monotonic over the whole operating range.
    #[test]
    fn inverse_round_trips_over_the_operating_range() {
        for celsius in [-40.0, -5.0, 0.0, 20.0, 25.0, 65.0, 85.0] {
            let t_fine = fine_temperature(temperature_word(celsius)); // moves in steps of 0.0025 C
            assert!((f64::from(t_fine) / 5120.0 - celsius).abs() < 0.003, "{celsius} C");
            for pascal in [30_000.0, 55_000.0, 87_654.0, 101_325.0, 110_000.0] {
                let back = pressure_q8(pressure_word(pascal, t_fine), t_fine) as f64 / 256.0;
                assert!((back - pascal).abs() < 0.3, "{pascal} Pa at {celsius} C gives {back}");
            }
        }
    }
}
