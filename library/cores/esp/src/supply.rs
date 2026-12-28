//! What the chip draws from its supply, by what it does. The figures are those of its library entry, which has them from the
//! datasheet: typical values at 3.3 V and 25 C with the clocks of the peripherals off. Owner: espio.
//!
//! Not in them, and so not here: single peripherals (up to 15 mA together), the flash while it is read (about 10 mA), PSRAM, and
//! what single packets look like. While the radio is in use its transmitter takes its peak current for one look at the supply in every
//! tenth of a second, as the search for networks does: that is what a supply has to stand. What pins deliver comes on top, from the pins.
use crate::clock::Ticks;
use crate::rtc::reg;
use crate::soc::Soc;
use board::{Ns, PartSpec};
use serde_json::Value;

/// FreeRTOS wakes the cores a thousand times a second. An ammeter shows the average, and so does the board.
const WINDOW: Ns = 10_000_000;
/// Smaller changes are not worth solving the board for.
const STEP: f64 = 0.02;
/// `RTC_CNTL_WIFI_FORCE_PD`
const RADIO_OFF: u32 = 1 << 17;

/// A clock in MHz, and milliamperes with both cores idle, one running and both running.
type Row = [f64; 4];

#[derive(Debug, Default)]
pub(crate) struct Figures {
    active: Vec<Row>,
    /// With the receiver on and idle cores.
    radio: f64,
    /// With the transmitter on.
    transmit: f64,
    /// Microamperes in light sleep, in deep sleep and switched off by `CHIP_PU`.
    asleep: [f64; 3],
}

/// What the chip as a whole is doing.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Mode {
    /// Each core runs this share of the time.
    Active([f64; 2]),
    LightSleep,
    DeepSleep,
    Off,
}

#[derive(Debug, Default)]
pub(crate) struct Meter {
    figures: Figures,
    /// Time each core has run since the window began.
    ran: [Ticks; 2],
    from: Ticks,
    /// What was last said to the board.
    pub amps: f64,
    /// When the transmitter was last on, and whether it is.
    sent: Ticks,
    sends: bool,
}

impl Figures {
    pub fn of(part: &PartSpec) -> Self {
        let list = |key: &str| part.params.get(key).and_then(Value::as_array).into_iter().flatten();
        let numbers = |value: &Value| value.as_array().map(|row| row.iter().filter_map(Value::as_f64).collect::<Vec<_>>());
        let active = list("current_ma").filter_map(|row| numbers(row)?.try_into().ok()).collect();
        let asleep: Vec<f64> = list("sleep_ua").filter_map(Value::as_f64).collect();
        Self {
            active,
            radio: part.param_f64("radio_ma", 0.0),
            transmit: part.param_f64("transmit_ma", 0.0),
            asleep: asleep.try_into().unwrap_or_default(),
        }
    }

    /// Milliamperes at a clock, on a straight line between the rows. Below the lowest one the chip draws no less than there.
    fn row(&self, mhz: f64) -> Row {
        let after = self.active.iter().position(|row| row[0] >= mhz).unwrap_or(self.active.len());
        match (after.checked_sub(1).and_then(|n| self.active.get(n)), self.active.get(after)) {
            (Some(low), Some(high)) => {
                let share = (mhz - low[0]) / (high[0] - low[0]);
                std::array::from_fn(|n| low[n] + share * (high[n] - low[n]))
            }
            (Some(only), None) | (None, Some(only)) => *only,
            (None, None) => [0.0; 4],
        }
    }

    fn amps(&self, mode: Mode, mhz: f64, radio: bool) -> f64 {
        let ran = match mode {
            Mode::Active(ran) => ran,
            Mode::LightSleep => return self.asleep[0] / 1e6,
            Mode::DeepSleep => return self.asleep[1] / 1e6,
            Mode::Off => return self.asleep[2] / 1e6,
        };
        let [_, idle, one, both] = self.row(mhz);
        let (more, less) = (ran[0].max(ran[1]), ran[0].min(ran[1]));
        // the figure of the receiver holds the idle cores at full clock
        let receiver = if radio { (self.radio - self.row(240.0)[1]).max(0.0) } else { 0.0 };
        (idle + more * (one - idle) + less * (both - one) + receiver) / 1e3
    }
}

impl Meter {
    pub fn new(part: &PartSpec) -> Self {
        Self { figures: Figures::of(part), ..Self::default() }
    }
}

impl Soc {
    /// The cores have run, or not, for this long. A core that fell asleep or woke on the way counts half.
    #[inline]
    pub(crate) fn meter_cores(&mut self, time: Ticks, ran: [(bool, bool); 2]) {
        for (sum, (before, after)) in self.meter.ran.iter_mut().zip(ran) {
            *sum += time * u64::from(u8::from(before) + u8::from(after)) / 2;
        }
    }

    /// Passes the supply current on to the board when it has changed. `mode` without shares of time: they are filled in here.
    pub(crate) fn meter_update(&mut self, mode: Mode) {
        self.meter_radio(mode);
        let window = self.now - self.meter.from;
        let mode = match mode {
            Mode::Active(_) if window < crate::clock::ticks_at(WINDOW) => return,
            Mode::Active(_) => Mode::Active(self.meter.ran.map(|ran| (ran as f64 / window as f64).min(1.0))),
            other => other,
        };
        (self.meter.ran, self.meter.from) = ([0; 2], self.now);
        let radio = self.radio.reported && self.rtc.reg(reg::DIG_PWC) & RADIO_OFF == 0;
        let amps = self.meter.figures.amps(mode, self.clocks.cpu_hz() as f64 / 1e6, radio);
        let before = self.meter.amps;
        if (amps - before).abs() > STEP * before.max(amps) {
            self.meter.amps = amps;
            if let Some(pin) = self.supply_pin {
                // the board may not have heard of the chip for a while
                self.fabric.advance_to(self.ns());
                self.fabric.load(pin, amps);
            }
        }
    }
    /// A packet now and then, from one look at the board to the next.
    fn meter_radio(&mut self, mode: Mode) {
        /// Between two packets while an ESP32 looks for networks: it stays about this long on each channel.
        const EVERY: Ns = 100_000_000;
        let transmit = self.meter.figures.transmit / 1e3;
        let is_on = self.radio.reported && self.rtc.reg(reg::DIG_PWC) & RADIO_OFF == 0 && matches!(mode, Mode::Active(_));
        let sends = is_on && transmit > 0.0 && self.now - self.meter.sent >= crate::clock::ticks_at(EVERY);
        if sends {
            self.meter.sent = self.now;
        }
        if std::mem::replace(&mut self.meter.sends, sends) != sends
            && let Some(pin) = self.supply_pin
        {
            self.fabric.load(pin, if sends { transmit } else { self.meter.amps });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Datasheet v2.2, tables 5-7, 5-9 and 5-10.
    fn figures() -> Figures {
        let mut part = PartSpec::default();
        let rows = json!([[40, 13.2, 16.2, 18.7], [80, 22.0, 28.4, 33.1], [160, 27.6, 39.9, 49.6], [240, 32.9, 51.2, 66.2]]);
        part.params.extend([
            ("current_ma".into(), rows),
            ("radio_ma".into(), json!(88)),
            ("sleep_ua".into(), json!([240, 8, 1])),
        ]);
        Figures::of(&part)
    }

    #[test]
    fn the_figures_of_the_datasheet_come_out_again() {
        let figures = figures();
        for (mode, mhz, radio, milliamperes) in [
            (Mode::Active([0.0; 2]), 240.0, false, 32.9),
            (Mode::Active([1.0, 0.0]), 240.0, false, 51.2),
            (Mode::Active([1.0, 1.0]), 240.0, false, 66.2),
            (Mode::Active([0.0, 1.0]), 80.0, false, 28.4),
            (Mode::Active([0.5, 0.0]), 160.0, false, f64::midpoint(27.6, 39.9)),
            (Mode::Active([0.0; 2]), 20.0, false, 13.2),
            (Mode::Active([0.0; 2]), 240.0, true, 88.0),
            (Mode::LightSleep, 240.0, false, 0.24),
            (Mode::DeepSleep, 240.0, true, 0.008),
            (Mode::Off, 20.0, false, 0.001),
        ] {
            let amps = figures.amps(mode, mhz, radio);
            assert!((amps * 1e3 - milliamperes).abs() < 1e-9, "{mode:?} at {mhz} MHz: {amps}");
        }
        assert_eq!(Figures::default().amps(Mode::Active([1.0; 2]), 240.0, true), 0.0, "no figures, no guess");
    }
}
