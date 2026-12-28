//! What the chip takes from its supply: the figures of its library entry, typical values at 3.3 V and 25 C (DS8626 tables 20 and 22),
//! by clock, by how many peripherals have a clock, and by whether the core sleeps.
//!
//! Not in them, and so not here: which peripheral takes how much (all count the same), the 1.6 mA of each ADC, and the current of programs
//! that run with the flash accelerator off. What pins deliver comes on top, from the pins.
use board::PartSpec;
use serde_json::Value;

/// A clock in MHz, then milliamperes with the clocks of all peripherals off and with all on.
type Row = [f64; 3];

/// Smaller changes are not worth solving the board for.
const STEP: f64 = 0.02;

#[derive(Debug, Default)]
pub(crate) struct Meter {
    run: Vec<Row>,
    sleep: Vec<Row>,
    /// Bits of the enable registers that switch the clock of a peripheral of this chip.
    gates: [u32; 5],
    /// What was last said to the board.
    pub amps: f64,
}

impl Meter {
    pub fn new(part: &PartSpec, gates: [u32; 5]) -> Self {
        let rows = |key: &str| {
            let list = part.params.get(key).and_then(Value::as_array).into_iter().flatten();
            let numbers = |row: &Value| -> Option<Row> {
                row.as_array()?.iter().filter_map(Value::as_f64).collect::<Vec<_>>().try_into().ok()
            };
            list.filter_map(numbers).collect()
        };
        Self { run: rows("run_ma"), sleep: rows("sleep_ma"), gates, amps: 0.0 }
    }
    /// The new current in amperes, if it differs from the last one by enough.
    pub fn change(&mut self, hz: u64, enabled: &[u32; 5], asleep: f64) -> Option<f64> {
        let on: u32 = enabled.iter().zip(self.gates).map(|(bits, exist)| (bits & exist).count_ones()).sum();
        let share = f64::from(on) / f64::from(self.gates.map(u32::count_ones).iter().sum::<u32>().max(1));
        let megahertz = hz as f64 / 1e6;
        let (run, sleep) = (at(&self.run, megahertz, share), at(&self.sleep, megahertz, share));
        let amps = (run + asleep * (sleep - run)) / 1e3;
        ((amps - self.amps).abs() > STEP * amps.max(self.amps)).then(|| {
            self.amps = amps;
            amps
        })
    }
}

/// Milliamperes on a straight line between the rows, which go from the highest clock down. Outside of them the nearest row counts.
fn at(rows: &[Row], megahertz: f64, share: f64) -> f64 {
    let row = |row: &Row| row[1] + share * (row[2] - row[1]);
    let below = rows.iter().position(|row| row[0] <= megahertz).unwrap_or(rows.len());
    match (below.checked_sub(1).and_then(|above| rows.get(above)), rows.get(below)) {
        (Some(high), Some(low)) => row(low) + (megahertz - low[0]) / (high[0] - low[0]) * (row(high) - row(low)),
        (Some(only), None) | (None, Some(only)) => row(only),
        (None, None) => 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The STM32F405, RM0090 section 7.3.
    const PERIPHERALS: [u32; 5] = [0x6074_11FF, 0xC0, 0x1, 0x36FE_C9FF, 0x0007_5F33];

    #[test]
    fn the_figures_of_the_datasheet_come_out_again() {
        let mut part = PartSpec::default();
        let run = json!([[168, 40, 87], [144, 31, 67], [16, 5, 9], [2, 2, 2]]);
        let sleep = json!([[168, 12, 59], [16, 2, 6], [2, 1, 2]]);
        part.params.extend([("run_ma".into(), run), ("sleep_ma".into(), sleep)]);
        for (hz, enabled, asleep, milliamperes) in [
            (168_000_000, [0; 5], 0.0, 40.0),
            (168_000_000, PERIPHERALS, 0.0, 87.0),
            (156_000_000, PERIPHERALS, 0.0, 77.0),
            (168_000_000, [0; 5], 1.0, 12.0),
            (168_000_000, PERIPHERALS, 0.5, 73.0),
            (16_000_000, [u32::MAX; 5], 0.0, 9.0),
            (1_000_000, [0; 5], 0.0, 2.0),
        ] {
            let amps = Meter::new(&part, PERIPHERALS).change(hz, &enabled, asleep).unwrap();
            assert!((amps * 1e3 - milliamperes).abs() < 1e-9, "{hz} Hz: {amps}");
        }
        assert_eq!(
            Meter::new(&PartSpec::default(), PERIPHERALS).change(168_000_000, &PERIPHERALS, 0.0),
            None,
            "no figures, no guess"
        );
    }
}
