//! How hot a driver gets: one lump of heat between the chip and the air.
use board::{Ns, PartSpec};

const AIR: f64 = 25.0;

pub struct Heat {
    /// Watts for each squared ampere (peak) of the motor: the data sheets give the loss with a turning motor, everything included.
    loss_ohms: f64,
    kelvin_per_watt: f64,
    seconds: f64,
    celsius: f64,
    watts: f64,
    at: Ns,
}

impl Heat {
    pub fn new(spec: &PartSpec) -> Self {
        Self {
            loss_ohms: spec.param_f64("loss_ohms", 0.7),
            kelvin_per_watt: spec.param_f64("kelvin_per_watt", 30.0),
            // Not in the data sheets. A chip of this size on a board settles within half a minute or so.
            seconds: spec.param_f64("heat_seconds", 15.0),
            celsius: AIR,
            watts: 0.0,
            at: 0,
        }
    }
    /// With the loss as it was lately.
    pub fn celsius(&self, now: Ns) -> f64 {
        let end = AIR + self.watts * self.kelvin_per_watt;
        end + (self.celsius - end) * (-(now.saturating_sub(self.at) as f64) * 1e-9 / self.seconds).exp()
    }
    /// The current (squared, both coils together) since the last call. Returns the loss in watts.
    pub fn take(&mut self, now: Ns, amps_squared: f64) -> f64 {
        self.watts = amps_squared * self.loss_ohms;
        (self.celsius, self.at) = (self.celsius(now), now);
        self.watts
    }
    pub fn last(&self) -> f64 {
        self.celsius
    }
}
