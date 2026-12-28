//! Ferrite beads as they are in a supply: an inductor at low frequency, a resistor in the middle, and much less of both when current flows.
use crate::complex::{Complex, ONE};
use crate::method::Method;
use crate::value::{Unit, Value};
use serde::{Deserialize, Serialize};
use std::f64::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Bead {
    /// Impedance at 100 MHz without current, which is in its name.
    pub ohms: f64,
    /// Current at which it is warm, by its maker. It has lost most of its inductance long before.
    pub rated: f64,
    /// Resistance to direct current.
    pub direct: f64,
}

impl Bead {
    /// Reads "600R@100MHz", "600 Ω", "BLM18PG121SN1 120R 2A". The current is taken as 500 mA if nothing says it.
    pub fn read(text: &str) -> Option<Self> {
        let words = text.split([' ', '@', '/', ',', '_']).filter(|word| !word.is_empty());
        let number = |word: &str, ends: &[&str]| {
            let upper = word.to_ascii_uppercase();
            let digits = ends.iter().find_map(|end| upper.strip_suffix(&end.to_ascii_uppercase()))?;
            digits.replace(',', ".").parse::<f64>().ok()
        };
        let mut found = None;
        let mut rated = 0.5;
        let mut last: Option<f64> = None;
        for word in words {
            if let Some(ohms) =
                number(word, &["kΩ", "kohm", "k"]).map(|k| k * 1e3).or_else(|| number(word, &["Ω", "ohm", "ohms", "R"]))
            {
                found = found.or(Some(ohms));
            } else if let Some(amps) = number(word, &["mA"]).map(|m| m / 1e3).or_else(|| number(word, &["A"])) {
                rated = amps;
            } else if let (Some(plain), true) = (last, matches!(word, "Ω" | "ohm" | "R")) {
                found = found.or(Some(plain));
            }
            last = word.parse().ok();
        }
        let ohms = found.filter(|ohms| (1.0..=10_000.0).contains(ohms))?;
        // small parts with a high impedance have thin wires: 0.3 Ω for 1 kΩ and 0.5 A, 0.03 Ω for 100 Ω and 3 A
        let direct = 0.02 + 0.15 * (ohms / 1000.0) * (0.5 / rated).max(0.1) * 2.0;
        Some(Self { ohms, rated, direct })
    }

    /// What is left of the inductance with a direct current through it.
    ///
    /// Without current about Z / (2π · 130 MHz): 1.2 µH for a bead of 1 kΩ. At a fifth of the rated current half of it is left, at half of the rated
    /// current as little as a tenth (Eco and Limjoco, Ferrite Beads Demystified, Analog Dialogue 50 (2016), figures 1 and 3).
    pub fn henry(&self, amps: f64) -> Value {
        const POWER: f64 = 2.4;
        const HALF: f64 = 0.2;
        let whole = self.ohms / (TAU * 130e6);
        let left = 1.0 / (1.0 + (amps.abs() / (HALF * self.rated)).powf(POWER));
        // the less is left, the more the makers differ
        Value::new(whole * left.max(0.01), Unit::Henry, Method::FerriteBead).spread(0.3 + 0.7 * (1.0 - left))
    }

    /// Inductance, loss and capacitance side by side, behind the resistance of the wire.
    pub fn impedance(&self, hertz: f64, amps: f64) -> Complex {
        const FARAD: f64 = 1.5e-12;
        let omega = TAU * hertz;
        let henry = self.henry(amps).value;
        // the losses in the ferrite fall with it
        let left = henry / self.henry(0.0).value;
        let across = Complex::new(1.0 / (1.1 * self.ohms * left.sqrt()), omega * FARAD - 1.0 / (omega * henry));
        ONE / across + Complex::from(self.direct)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn beads_are_what_their_names_say() {
        for (text, ohms, rated) in
            [("600R@100MHz", 600.0, 0.5), ("120R 2A", 120.0, 2.0), ("1kΩ@100MHz 300mA", 1000.0, 0.3), ("220 Ω", 220.0, 0.5)]
        {
            let bead = Bead::read(text).unwrap();
            assert!((bead.ohms - ohms).abs() < 1e-9 && (bead.rated - rated).abs() < 1e-9, "{text}: {bead:?}");
            // at 100 MHz without current it has what it is sold for
            let size = bead.impedance(100e6, 0.0).size();
            assert!((size / ohms - 1.0).abs() < 0.35, "{text}: {size}");
        }
        assert!(Bead::read("4.7uH").is_none() && Bead::read("Ferrite_Bead").is_none());
    }

    #[test]
    fn current_takes_the_inductance_away() {
        let bead = Bead::read("1000R 500mA").unwrap();
        // a bead of 1 kΩ whose losses take over at 100 to 160 MHz has 1 to 1.6 µH
        assert!(bead.henry(0.0).holds(1.2e-6), "{:?}", bead.henry(0.0));
        let share = |amps: f64| bead.henry(amps).value / bead.henry(0.0).value;
        assert!((0.4..0.6).contains(&share(0.1)) && (0.05..0.15).contains(&share(0.25)));
    }
}
