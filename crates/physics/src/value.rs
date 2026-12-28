//! A result is never a bare number: it carries its unit, the range it lies in and the method it came from.
use crate::method::Method;
use serde::Serialize;

/// SI units. Positions and lengths on the board are in millimetres and say so in their names; results never are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Unit {
    Ohm,
    OhmPerMetre,
    Henry,
    HenryPerMetre,
    Farad,
    FaradPerMetre,
    Volt,
    Ampere,
    AmperePerSquareMetre,
    Watt,
    /// A difference of temperatures.
    Kelvin,
    KelvinPerWatt,
    Second,
    SecondPerMetre,
    Metre,
    Hertz,
    Decibel,
    /// Gain of an antenna against one that sends the same in all directions.
    DecibelIsotropic,
    DecibelMilliwatt,
    /// Loss along a line.
    DecibelPerMetre,
    /// Field strength, decibels above 1 µV/m.
    DecibelMicrovoltPerMetre,
    Ratio,
}

impl Unit {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Ohm => "Ω",
            Self::OhmPerMetre => "Ω/m",
            Self::Henry => "H",
            Self::HenryPerMetre => "H/m",
            Self::Farad => "F",
            Self::FaradPerMetre => "F/m",
            Self::Volt => "V",
            Self::Ampere => "A",
            Self::AmperePerSquareMetre => "A/m²",
            Self::Watt => "W",
            Self::Kelvin => "K",
            Self::KelvinPerWatt => "K/W",
            Self::Second => "s",
            Self::SecondPerMetre => "s/m",
            Self::Metre => "m",
            Self::Hertz => "Hz",
            Self::Decibel => "dB",
            Self::DecibelIsotropic => "dBi",
            Self::DecibelMilliwatt => "dBm",
            Self::DecibelPerMetre => "dB/m",
            Self::DecibelMicrovoltPerMetre => "dBµV/m",
            Self::Ratio => "",
        }
    }
}

/// The best number, and the range that holds it in about nine cases of ten.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Value {
    pub value: f64,
    pub low: f64,
    pub high: f64,
    pub unit: Unit,
    pub method: Method,
    /// The input lies beyond the limits of the method; the range is wider for it, but not certain.
    pub outside: bool,
}

impl Value {
    /// With the range the method is known for.
    pub fn new(value: f64, unit: Unit, method: Method) -> Self {
        let (down, up) = method.error();
        let (a, b) = (value * down, value * up);
        Self { value, low: a.min(b), high: a.max(b), unit, method, outside: false }
    }

    /// With a range that was worked out.
    pub fn between(value: f64, low: f64, high: f64, unit: Unit, method: Method) -> Self {
        Self { value, low: low.min(value), high: high.max(value), unit, method, outside: false }
    }

    /// Adds an independent relative uncertainty, for example of a thickness that had to be assumed.
    #[must_use]
    pub fn spread(self, relative: f64) -> Self {
        self.stretched(|width| width.hypot(relative.abs().ln_1p()))
    }

    /// Marks the result as found beyond the limits of its method, and doubles the range.
    #[must_use]
    pub fn beyond(self, beyond: bool) -> Self {
        if !beyond || self.outside {
            return self;
        }
        Self { outside: true, ..self.stretched(|width| 2.0 * width) }
    }

    /// Changes both sides of the range, given and returned as logarithms of a factor: so a resistance stays positive.
    fn stretched(self, wider: impl Fn(f64) -> f64) -> Self {
        let wide = |edge: f64, other: f64| {
            let ratio = (edge / other).ln();
            if ratio.is_finite() { wider(ratio.max(0.0)).exp() } else { 1.0 }
        };
        // from the number outwards, whichever sign it has
        let (inner, outer) = if self.value < 0.0 { (self.high, self.low) } else { (self.low, self.high) };
        let (inner, outer) = (self.value / wide(self.value, inner), self.value * wide(outer, self.value));
        Self { low: inner.min(outer), high: inner.max(outer), ..self }
    }

    /// The same quantity after a multiplication with something exact.
    #[must_use]
    pub fn times(self, factor: f64, unit: Unit) -> Self {
        let (a, b) = (self.low * factor, self.high * factor);
        Self { value: self.value * factor, low: a.min(b), high: a.max(b), unit, ..self }
    }

    /// Sum of two quantities whose errors have nothing to do with each other.
    #[must_use]
    pub fn plus(self, other: Self) -> Self {
        let value = self.value + other.value;
        let down = (self.value - self.low).hypot(other.value - other.low);
        let up = (self.high - self.value).hypot(other.high - other.value);
        let method = if self.value.abs() >= other.value.abs() { self.method } else { other.method };
        Self { value, low: value - down, high: value + up, unit: self.unit, method, outside: self.outside || other.outside }
    }

    /// Relative half width of the range.
    pub fn uncertainty(&self) -> f64 {
        if self.value == 0.0 { 0.0 } else { (self.high - self.low).abs() / 2.0 / self.value.abs() }
    }

    pub fn holds(&self, number: f64) -> bool {
        (self.low..=self.high).contains(&number)
    }
}

/// 1.5e-9 H reads "1.5 nH".
impl std::fmt::Display for Value {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "{}", readable(self.value, self.unit))
    }
}

/// Three figures and a prefix, as an engineer writes it.
pub fn readable(value: f64, unit: Unit) -> String {
    const PREFIXES: [(f64, &str); 9] =
        [(1e9, "G"), (1e6, "M"), (1e3, "k"), (1.0, ""), (1e-3, "m"), (1e-6, "µ"), (1e-9, "n"), (1e-12, "p"), (1e-15, "f")];
    let plain = matches!(
        unit,
        Unit::Ratio
            | Unit::Decibel
            | Unit::DecibelIsotropic
            | Unit::DecibelMilliwatt
            | Unit::DecibelPerMetre
            | Unit::DecibelMicrovoltPerMetre
            | Unit::Kelvin
            | Unit::KelvinPerWatt
    );
    let size = value.abs();
    let (factor, prefix) = if plain || size == 0.0 || !size.is_finite() {
        (1.0, "")
    } else {
        // 999.6 m would be rounded to "1000 m"
        PREFIXES.into_iter().find(|(factor, _)| size >= factor * 0.9995).unwrap_or(PREFIXES[8])
    };
    let scaled = value / factor;
    let digits = match scaled.abs() {
        size if size >= 99.95 => 0,
        size if size >= 9.995 => 1,
        size if size >= 0.9995 || size == 0.0 => 2,
        _ => 3,
    };
    let number = format!("{scaled:.digits$}");
    if unit == Unit::Ratio { number } else { format!("{number} {prefix}{}", unit.symbol()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_read_as_an_engineer_writes_them() {
        assert_eq!(readable(1.234e-9, Unit::Henry), "1.23 nH");
        assert_eq!(readable(0.9996, Unit::Ohm), "1.00 Ω");
        assert_eq!(readable(0.0123, Unit::Ohm), "12.3 mΩ");
        assert_eq!(readable(1.0e8, Unit::Hertz), "100 MHz");
        assert_eq!(readable(42.13, Unit::Kelvin), "42.1 K");
    }

    #[test]
    fn a_range_grows_and_keeps_its_number() {
        let value = Value::between(100.0, 95.0, 110.0, Unit::Ohm, Method::FieldSolver);
        let wider = value.spread(0.12);
        assert!(wider.low < 89.3 && wider.low > 87.0 && wider.high > 115.0, "{wider:?}");
        assert!(value.beyond(true).high > 119.0 && value.beyond(true).outside);
        let sum = value.plus(value);
        assert!((sum.value - 200.0).abs() < 1e-9 && sum.low > 190.0);
        // however unsure, a resistance is not negative
        assert!(value.spread(3.0).low > 0.0);
    }
}
