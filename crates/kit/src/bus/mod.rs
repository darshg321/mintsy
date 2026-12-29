//! Sensors, displays, expanders and memories on I2C and SPI. `shell` holds what they share.
//!
//! What a chip measures is set from outside, with the same names everywhere: `temperature_c`, `humidity_rh`,
//! `pressure_pa`, `light_lux`, `field_ut`, `accel_g`, `gyro_dps`... See DESIGN.md, "Settings of sensors".
pub mod motion;
pub mod port;
pub mod sensirion;
pub mod shell;
pub mod warn;

use board::{Branch, Model, Ns, PinId, Setting};
use serde_json::{Value, json};
use shell::Io;

/// The row of an I2C chip, to be completed with its name, pins and figures.
pub const I2C: Model = Model {
    required: &["VDD", "GND", "SCL", "SDA"],
    supplies: &[("VDD", "GND")],
    needs: &["supply", "supply_max", "signal_headroom", "input_levels", "i2c_addresses", "start_up_us"],
    ..Model::CHIP
};

// ---- values from outside ----------------------------------------------------------------------------------
pub fn number(key: &str, value: &Value) -> Result<f64, String> {
    value.as_f64().filter(|number| number.is_finite()).ok_or_else(|| format!("{key} needs a number"))
}
/// A number within the physical or the simulated range.
pub fn number_in(key: &str, value: &Value, low: f64, high: f64) -> Result<f64, String> {
    let number = number(key, value)?;
    if (low..=high).contains(&number) { Ok(number) } else { Err(format!("{key} must be between {low} and {high}")) }
}
pub fn vector(key: &str, value: &Value) -> Result<[f64; 3], String> {
    let numbers: Vec<f64> = value.as_array().into_iter().flatten().filter_map(Value::as_f64).collect();
    numbers.try_into().map_err(|_| format!("{key} needs three numbers [x, y, z]"))
}
pub fn unknown(key: &str) -> Result<(), String> {
    Err(format!("no setting named {key}"))
}

/// Air as the humidity and gas sensors see it.
#[derive(Debug, Clone, Copy)]
pub struct Air {
    pub temperature_c: f64,
    pub humidity_rh: f64,
}

impl Default for Air {
    fn default() -> Self {
        Self { temperature_c: 25.0, humidity_rh: 50.0 }
    }
}

impl Air {
    pub const SETTINGS: [Setting; 2] = [
        Setting::number("temperature_c", "Air temperature", [-40.0, 125.0], 0.1, "°C"),
        Setting::number("humidity_rh", "Humidity", [0.0, 100.0], 0.5, "%"),
    ];
    /// True if the setting was one of the air's.
    pub fn set(&mut self, key: &str, value: &Value) -> Result<bool, String> {
        match key {
            "temperature_c" => self.temperature_c = number_in(key, value, -100.0, 200.0)?,
            "humidity_rh" => self.humidity_rh = number_in(key, value, 0.0, 100.0)?,
            _ => return Ok(false),
        }
        Ok(true)
    }
    /// Pressure of saturated water vapour in hPa, Magnus formula over water (WMO No. 8, annex 4.B).
    pub fn saturation(celsius: f64) -> f64 {
        6.112 * (17.62 * celsius / (243.12 + celsius)).exp()
    }
    /// The same air warmed up: its relative humidity falls.
    pub fn at(self, celsius: f64) -> Self {
        let share = Self::saturation(self.temperature_c) / Self::saturation(celsius);
        Self { temperature_c: celsius, humidity_rh: (self.humidity_rh * share).clamp(0.0, 100.0) }
    }
    /// Water in the air, g/m3.
    pub fn absolute_humidity(self) -> f64 {
        216.7 * self.humidity_rh / 100.0 * Self::saturation(self.temperature_c) / (273.15 + self.temperature_c)
    }
}

/// A magnetic field in the sensor's own axes, microtesla.
#[derive(Debug, Clone, Copy)]
pub struct Field {
    pub ut: [f64; 3],
    /// Compass heading that led to it.
    pub heading: Option<f64>,
}

impl Default for Field {
    fn default() -> Self {
        Self::pointing(0.0)
    }
}

impl Field {
    pub const SETTINGS: [Setting; 1] = [Setting::number("heading", "Heading", [0.0, 360.0], 1.0, "°")];
    /// Mid-latitude field, 20 uT along the ground and 45 uT into it, on a level sensor with X forward, Y left and Z up
    /// that points `degrees` clockwise from north.
    pub fn pointing(degrees: f64) -> Self {
        let (sin, cos) = degrees.to_radians().sin_cos();
        Self { ut: [20.0 * cos, 20.0 * sin, -45.0], heading: Some(degrees) }
    }
    pub fn set(&mut self, key: &str, value: &Value) -> Result<bool, String> {
        match key {
            "heading" => *self = Self::pointing(number(key, value)?),
            "field_ut" => *self = Self { ut: vector(key, value)?, heading: None },
            _ => return Ok(false),
        }
        Ok(true)
    }
    pub fn describe(&self, state: &mut Value) {
        state["field_ut"] = json!(self.ut);
        state["heading"] = json!(self.heading);
    }
}

/// The clock of a sensor that measures by itself. Counts samples when somebody looks, so that a chip nobody talks to
/// costs nothing.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sampler {
    pub start: Ns,
    /// 0 while it stands still.
    pub period: Ns,
    pub taken: u64,
}

impl Sampler {
    /// Starts now; the first sample is done one period later.
    pub fn run(&mut self, now: Ns, period: Ns) {
        *self = Self { start: now, period, taken: 0 };
    }
    pub fn stop(&mut self) {
        self.period = 0;
    }
    pub fn is_running(&self) -> bool {
        self.period > 0
    }
    /// Samples finished since the last call.
    pub fn due(&mut self, now: Ns) -> u64 {
        if self.period == 0 {
            return 0;
        }
        let total = (now - self.start) / self.period;
        total - std::mem::replace(&mut self.taken, total)
    }
}

/// Light on a sensor: brightness and colour of the visible part, and infrared, which adds nothing to the brightness.
#[derive(Debug, Clone, Copy)]
pub struct Light {
    pub lux: f64,
    /// Shares of red (615 nm), green (525 nm) and blue (465 nm) in the irradiance.
    pub color: [f64; 3],
    /// Infrared around 850 nm, uW/cm2.
    pub ir_uw_cm2: f64,
}

impl Default for Light {
    fn default() -> Self {
        Self { lux: 300.0, color: [1.0; 3], ir_uw_cm2: 0.0 } // a lit room
    }
}

impl Light {
    pub const SETTINGS: [Setting; 3] = [
        Setting::number("light_lux", "Light", [0.0, 100e3], 1.0, "lux"),
        Setting::color("light_color", "Colour of the light"),
        Setting::number("ir_uw_cm2", "Infrared", [0.0, 1000.0], 1.0, "µW/cm²"),
    ];
    /// Lumen per watt at the three wavelengths: 683 times the CIE 1931 luminosity function.
    pub const EFFICACY: [f64; 3] = [301.3, 541.7, 50.5];

    /// uW/cm2 of red, green, blue and infrared.
    pub fn irradiance(&self) -> [f64; 4] {
        let lumens: f64 = self.color.iter().zip(Self::EFFICACY).map(|(share, lumens)| share * lumens).sum();
        let [red, green, blue] = self.color.map(|share| if lumens > 0.0 { self.lux * share / lumens * 100.0 } else { 0.0 });
        [red, green, blue, self.ir_uw_cm2]
    }
    pub fn set(&mut self, key: &str, value: &Value) -> Result<bool, String> {
        match key {
            "light_lux" => self.lux = number_in(key, value, 0.0, 200_000.0)?,
            "light_color" => {
                let color = vector(key, value)?;
                if color.iter().any(|share| *share < 0.0) || color.iter().sum::<f64>() <= 0.0 {
                    return Err("light_color is [red, green, blue], none negative and not all zero".into());
                }
                self.color = color;
            }
            "ir_uw_cm2" => self.ir_uw_cm2 = number_in(key, value, 0.0, 1e5)?,
            _ => return Ok(false),
        }
        Ok(true)
    }
    pub fn describe(&self, state: &mut Value) {
        state["light_lux"] = json!(self.lux);
        state["light_color"] = json!(self.color);
        state["ir_uw_cm2"] = json!(self.ir_uw_cm2);
    }
}

/// An interrupt or alert output, which a board may leave open.
#[derive(Debug, Clone, Copy, Default)]
pub struct Line {
    pub pin: Option<PinId>,
    pub high: Option<Branch>,
}

/// Resistance of an output that is high, in the absence of a better figure.
pub const OUTPUT_OHMS: f64 = 30.0;

impl Line {
    /// Only in `attach`.
    pub fn find(io: &mut Io, name: &str) -> Self {
        let pin = io.pin(name);
        Self { pin, high: pin.and_then(|pin| io.output(pin)) }
    }
    /// Open drain: pull the wire low or let go of it.
    pub fn pull_low(self, io: &mut Io, active: bool) {
        self.show(io, !active, false);
    }
    /// A level, by a driver that is push-pull or can only pull low.
    pub fn show(self, io: &mut Io, high: bool, push_pull: bool) {
        let (Some(pin), Some(branch)) = (self.pin, self.high) else { return };
        if high {
            io.release(pin);
        } else {
            io.drive_logic(pin, false);
        }
        if high && push_pull {
            io.close_branch(branch, OUTPUT_OHMS, 0.0);
        } else {
            io.open_branch(branch);
        }
    }
}
