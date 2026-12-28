//! From the power at one antenna to the power at another one, and how far that reaches.
use crate::matter::LIGHT;
use crate::method::Method;
use crate::value::{Unit, Value};
use serde::Serialize;
use std::f64::consts::{PI, TAU};

/// What lies between the two antennas.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Between {
    /// Nothing, not even a floor.
    Nothing,
    /// Open ground, with the height of both antennas over it in metres.
    Ground { one: f64, other: f64 },
    /// Rooms of the same floor of a dwelling.
    Home,
    /// Rooms of the same floor of an office.
    Office,
}

/// One end of a connection.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct End {
    /// Gain of the antenna in its best direction with its losses, dBi.
    pub gain: Value,
    /// Between the radio and the antenna, dB.
    pub loss: Value,
}

impl End {
    /// An antenna of which nothing is known: a small one in the hand of somebody.
    pub fn unknown() -> Self {
        Self {
            gain: Value::between(0.0, -6.0, 3.0, Unit::DecibelIsotropic, Method::LinkBudget),
            loss: Value::between(0.0, 0.0, 1.0, Unit::Decibel, Method::LinkBudget),
        }
    }

    fn net(&self) -> Value {
        let loss = self.loss;
        self.gain.plus(Value { value: -loss.value, low: -loss.high, high: -loss.low, ..loss })
    }
}

/// Loss of the way in dB, with the range in which nine of ten places lie.
pub fn way_loss(metres: f64, hertz: f64, between: Between) -> Value {
    let metres = metres.max(LIGHT / hertz / TAU);
    let free = 20.0 * (4.0 * PI * metres * hertz / LIGHT).log10();
    let megahertz = hertz / 1e6;
    // ITU-R P.1238: L = 20 log f + N log d - 28; the spread around it is that of its table 3
    let rooms = |per_decade: f64, spread: f64| {
        let loss = (20.0 * megahertz.log10() + per_decade * metres.max(1.0).log10() - 28.0).max(free);
        Value::between(loss, (loss - 1.64 * spread).max(free - 3.0), loss + 1.64 * spread, Unit::Decibel, Method::IndoorLoss)
    };
    match between {
        Between::Nothing => Value::between(free, free - 0.5, free + 0.5, Unit::Decibel, Method::LinkBudget),
        Between::Ground { one, other } => {
            let direct = metres.hypot(one - other);
            let around = metres.hypot(one + other);
            // the wave from the ground arrives turned over at a flat angle, less so at a steep one (ground of εr 15, both polarisations between)
            let sine = (one + other) / around;
            let root = (15.0 - 1.0 + sine * sine).sqrt();
            let turned = f64::midpoint((sine - root) / (sine + root), -(root - 15.0 * sine) / (root + 15.0 * sine));
            let phase = TAU * (around - direct) * hertz / LIGHT;
            let (re, im) = (1.0 + turned * phase.cos() * direct / around, turned * phase.sin() * direct / around);
            let loss = free - 20.0 * re.hypot(im).max(0.03 * phase.min(1.0)).log10();
            Value::between(loss, loss - 6.0, loss + 10.0, Unit::Decibel, Method::LinkBudget)
        }
        // 2.4 GHz: N = 28 for dwellings, 30 for offices; spread 8 and 10 dB
        Between::Home => rooms(28.0, 8.0),
        Between::Office => rooms(30.0, 10.0),
    }
}

/// Power at the receiver in dBm.
pub fn received(sent_dbm: f64, sender: &End, receiver: &End, metres: f64, hertz: f64, between: Between) -> Value {
    let loss = way_loss(metres, hertz, between);
    let away = Value { value: -loss.value, low: -loss.high, high: -loss.low, ..loss };
    let gains = sender.net().plus(receiver.net());
    let sum = away.plus(gains);
    let value = |x: f64| x + sent_dbm;
    Value::between(value(sum.value), value(sum.low), value(sum.high), Unit::DecibelMilliwatt, loss.method)
}

/// Distance in metres at which the receiver has just as much as it needs.
pub fn reach(sent_dbm: f64, sender: &End, receiver: &End, needs_dbm: f64, hertz: f64, between: Between) -> Value {
    let far = |pick: fn(&Value) -> f64| {
        let enough = |metres: f64| pick(&received(sent_dbm, sender, receiver, metres, hertz, between)) >= needs_dbm;
        // from far away inwards, because over ground there are holes near the sender
        let (mut near, mut out) = (0.01, 1e6);
        if !enough(near) {
            return 0.0;
        }
        let steps = (0..=320).map(|i| 1e6 * 10f64.powf(-f64::from(i) / 40.0));
        for metres in steps {
            if enough(metres) {
                near = metres;
                break;
            }
            out = metres;
        }
        for _ in 0..30 {
            let middle: f64 = (near * out).sqrt();
            if enough(middle) { near = middle } else { out = middle }
        }
        near
    };
    let method = if matches!(between, Between::Home | Between::Office) { Method::IndoorLoss } else { Method::LinkBudget };
    Value::between(far(|v| v.value), far(|v| v.low), far(|v| v.high), Unit::Metre, method)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn exact(gain: f64) -> End {
        let value = |x: f64, unit| Value::between(x, x, x, unit, Method::LinkBudget);
        End { gain: value(gain, Unit::DecibelIsotropic), loss: value(0.0, Unit::Decibel) }
    }

    #[test]
    fn losses_are_those_of_the_books() {
        // 2.45 GHz over 1 m: 40.2 dB; over 100 m: 80.2 dB (Friis)
        assert!((way_loss(1.0, 2.45e9, Between::Nothing).value - 40.23).abs() < 0.05);
        assert!((way_loss(100.0, 2.45e9, Between::Nothing).value - 80.23).abs() < 0.05);
        // far away over ground it falls with the fourth power, by the heights alone: 40 log d - 20 log(h1 h2) (Rappaport, eq. 4.53)
        let flat = way_loss(5000.0, 868e6, Between::Ground { one: 1.5, other: 2.0 }).value;
        assert!((flat - (40.0 * 5000f64.log10() - 20.0 * 3f64.log10())).abs() < 1.0, "{flat}");
        // P.1238 for an office at 10 m and 2.4 GHz: 67.6 + 30 - 28
        assert!((way_loss(10.0, 2.4e9, Between::Office).value - 69.6).abs() < 0.1);
    }

    #[test]
    fn reach_and_power_agree() {
        // 0 dBm, -101 dBm, no gain, free space at 868 MHz: by the formula of Friis
        let far = reach(0.0, &exact(0.0), &exact(0.0), -101.0, 868e6, Between::Nothing);
        let known = LIGHT / 868e6 / (4.0 * PI) * 10f64.powf(101.0 / 20.0);
        assert!((far.value / known - 1.0).abs() < 1e-3, "{far:?} {known}");
        let there = received(0.0, &exact(0.0), &exact(0.0), far.value, 868e6, Between::Nothing);
        assert!((there.value + 101.0).abs() < 0.01);
        let home = reach(20.0, &End::unknown(), &End::unknown(), -90.0, 2.45e9, Between::Home);
        assert!(home.low < home.value && home.value < home.high && home.high < far.value * 20.0, "{home:?}");
        // nothing gets through at all
        assert_eq!(reach(-200.0, &exact(0.0), &exact(0.0), -50.0, 1e9, Between::Nothing).value, 0.0);
    }
}
