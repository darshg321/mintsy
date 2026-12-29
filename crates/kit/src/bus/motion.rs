//! How a gyro and accelerometer is moved.
use super::{number_in, vector};
use board::Setting;
use serde_json::{Value, json};

/// Rotation and acceleration in the sensor's own axes, and its temperature.
#[derive(Debug, Clone, Copy)]
pub struct Motion {
    pub gyro_dps: [f64; 3],
    pub accel_g: [f64; 3],
    pub temperature_c: f64,
}

impl Default for Motion {
    /// Lying flat and still: +1 g on Z.
    fn default() -> Self {
        Self { gyro_dps: [0.0; 3], accel_g: [0.0, 0.0, 1.0], temperature_c: 25.0 }
    }
}

impl Motion {
    pub const SETTINGS: [Setting; 3] = [
        Setting::vector("gyro_dps", "Rotation", 2000.0, 1.0, "°/s"),
        Setting::vector("accel_g", "Acceleration", 4.0, 0.01, "g"),
        Setting::number("temperature_c", "Temperature", [-40.0, 85.0], 0.1, "°C"),
    ];
    /// True if the setting was one of these.
    pub fn set(&mut self, key: &str, value: &Value) -> Result<bool, String> {
        match key {
            "gyro_dps" => self.gyro_dps = vector(key, value)?,
            "accel_g" => self.accel_g = vector(key, value)?,
            "temperature_c" => self.temperature_c = number_in(key, value, -100.0, 200.0)?,
            _ => return Ok(false),
        }
        Ok(true)
    }
    pub fn describe(&self, state: &mut Value) {
        state["gyro_dps"] = json!(self.gyro_dps);
        state["accel_g"] = json!(self.accel_g);
        state["temperature_c"] = json!(self.temperature_c);
    }
}
