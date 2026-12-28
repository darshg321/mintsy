//! Noise of sensors, the same in every run.
use serde_json::Value;

/// Repeatable white noise: `SplitMix64` through Box-Muller, seeded by the part's reference.
pub struct Noise {
    state: u64,
}

impl Noise {
    pub fn new(name: &str) -> Self {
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
    pub fn gauss(&mut self) -> f64 {
        let radius = (-2.0 * (1.0 - self.uniform()).ln()).sqrt();
        radius * (std::f64::consts::TAU * self.uniform()).cos()
    }
}

/// `noise` as a param or setting: true, false or a factor on the datasheet value.
pub fn noise_factor(value: Option<&Value>) -> f64 {
    value.map_or(0.0, |v| v.as_f64().unwrap_or(if v.as_bool() == Some(true) { 1.0 } else { 0.0 })).max(0.0)
}
