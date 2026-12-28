//! What the chip takes from its supply. The figures of its library entry are typical values at a few clocks and voltages; between
//! them the current goes with the product of both, as it does in the datasheets ("Typical Characteristics").
use board::PartSpec;
use serde_json::Value;

/// Smaller changes are not worth solving the board for.
const STEP: f64 = 0.02;

#[derive(Debug, Default)]
pub(crate) struct Meter {
    /// Megahertz times volts, milliamperes when active and when idle, from the lowest up.
    rows: Vec<[f64; 3]>,
    down_ua: f64,
    /// What was last said to the board.
    pub amps: f64,
}

impl Meter {
    /// `run_ma`: rows of megahertz, volts, milliamperes active and idle. `down_ua`: in power-down.
    pub fn new(spec: &PartSpec) -> Self {
        let rows = spec.params.get("run_ma").and_then(Value::as_array).into_iter().flatten();
        let numbers = |row: &Value| -> Option<[f64; 4]> {
            row.as_array()?.iter().filter_map(Value::as_f64).collect::<Vec<_>>().try_into().ok()
        };
        let mut rows: Vec<[f64; 3]> =
            rows.filter_map(numbers).map(|[megahertz, volts, active, idle]| [megahertz * volts, active, idle]).collect();
        rows.sort_by(|a, b| a[0].total_cmp(&b[0]));
        Self { rows, down_ua: spec.param_f64("down_ua", 0.0), amps: 0.0 }
    }
    /// Milliamperes at so many megahertz times volts, on straight lines through the rows and on from the ends.
    fn at(&self, product: f64, column: usize) -> f64 {
        let Some(last) = self.rows.last() else { return 0.0 };
        let mut below = [0.0; 3];
        for row in &self.rows {
            if product <= row[0] {
                return below[column] + (product - below[0]) / (row[0] - below[0]) * (row[column] - below[column]);
            }
            below = *row;
        }
        last[column] * product / last[0]
    }
    /// The new current in amperes, if it differs from the last one by enough. `idle` and `down` are shares of the time.
    pub fn change(&mut self, hz: u64, volts: f64, idle: f64, down: f64) -> Option<f64> {
        let product = hz as f64 / 1e6 * volts;
        let (active, resting) = (self.at(product, 1), self.at(product, 2));
        let amps = (active * (1.0 - idle - down) + resting * idle) / 1e3 + self.down_ua * down / 1e6;
        ((amps - self.amps).abs() > STEP * amps.max(self.amps)).then(|| {
            self.amps = amps;
            amps
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_figures_of_the_datasheet_come_out_again() {
        // DS40002061 table 29-8, ATmega328P
        let mut part = PartSpec::default();
        part.params.insert("run_ma".into(), json!([[1, 2, 0.3, 0.04], [4, 3, 1.7, 0.3], [8, 5, 5.2, 1.2]]));
        part.params.insert("down_ua".into(), json!(0.1));
        let milliamperes = |hz, volts, idle, down| Meter::new(&part).change(hz, volts, idle, down).unwrap() * 1e3;
        for (hz, volts, idle, down, expected) in [
            (1_000_000, 2.0, 0.0, 0.0, 0.3),
            (4_000_000, 3.0, 0.0, 0.0, 1.7),
            (8_000_000, 5.0, 1.0, 0.0, 1.2),
            (8_000_000, 5.0, 0.0, 1.0, 0.0001),
            // figure 30-331: some 9 to 10 mA at 16 MHz and 5 V
            (16_000_000, 5.0, 0.0, 0.0, 10.4),
        ] {
            assert!((milliamperes(hz, volts, idle, down) - expected).abs() < 1e-6, "{hz} Hz at {volts} V");
        }
        assert_eq!(Meter::new(&PartSpec::default()).change(1_000_000, 5.0, 0.0, 0.0), None, "no figures, no guess");
    }
}
