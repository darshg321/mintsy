//! Ceramic capacitors as they are, not as they are called: less capacitance under voltage, some resistance, some inductance.
use crate::matter::EPS_0;
use crate::method::Method;
use crate::value::{Unit, Value};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dielectric {
    /// C0G, NP0 and other class 1: does not change with the voltage.
    Stable,
    /// X7R, X5R, X6S and other class 2.
    Ferroelectric,
}

/// Size of the body in millimetres, from the metric or imperial name of a case.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Case {
    pub length: f64,
    pub width: f64,
    pub height: f64,
}

impl Case {
    /// The usual body for an imperial size code such as "0402". Height is that of the larger values of the size.
    pub fn imperial(code: &str) -> Option<Self> {
        let (length, width, height) = match code {
            "01005" => (0.4, 0.2, 0.2),
            "0201" => (0.6, 0.3, 0.3),
            "0402" => (1.0, 0.5, 0.5),
            "0603" => (1.6, 0.8, 0.8),
            "0805" => (2.0, 1.25, 1.25),
            "1206" => (3.2, 1.6, 1.6),
            "1210" => (3.2, 2.5, 2.0),
            "1812" => (4.5, 3.2, 2.0),
            _ => return None,
        };
        Some(Self { length, width, height })
    }
}

/// The capacitance that is left under a direct voltage.
///
/// Barium titanate loses permittivity with the field inside it. The field follows from how thin the layers must be to get this value into this
/// body: C = ε₀·εr·V/d² for the volume V between the electrodes. The loss, 1/(1 + (E/E₁)ⁿ), is fitted to the measurements of 4.7 µF X7R parts
/// of four sizes at 12 V by Fortunato (Maxim tutorial 5527, table 2).
pub fn under_voltage(farad: f64, volts: f64, dielectric: Dielectric, case: Case) -> Value {
    const ER: f64 = 3000.0;
    /// Part of the body between electrodes.
    const ACTIVE: f64 = 0.5;
    const FIELD: f64 = 3.3e6;
    const POWER: f64 = 3.6;
    if dielectric == Dielectric::Stable || farad <= 0.0 {
        return Value::between(farad, farad * 0.95, farad * 1.05, Unit::Farad, Method::CapacitorBias);
    }
    let volume = case.length * case.width * case.height * 1e-9 * ACTIVE;
    // more than this is not made in class 2: the value would be zero anyway
    let layer = (EPS_0 * ER * volume / farad).sqrt().min(20e-6);
    let left = 1.0 / (1.0 + (volts.abs() / layer / FIELD).powf(POWER));
    // the less is left, the more the makers differ
    let doubt = 0.1 + 0.6 * (1.0 - left);
    Value::new(farad * left, Unit::Farad, Method::CapacitorBias).spread(doubt)
}

/// Inductance of the body, without its mounting: 394.7 pH · 1.052^L · 1.317^(L/W) with the length in units of 10 mil, fitted by Cain (AVX,
/// Parasitic Inductance of Multilayer Ceramic Capacitors, eq. 6) to bodies from 0402 to 1210 within 12 %. Makers of today give less for the small
/// sizes, 0.3 to 0.5 nH for 0402.
pub fn body_inductance(case: Case) -> Value {
    const UNIT_MM: f64 = 0.254;
    let pico = 394.727 * 1.052_f64.powf(case.length / UNIT_MM) * 1.317_f64.powf(case.length / case.width);
    Value::new(pico * 1e-12, Unit::Henry, Method::CapacitorBody)
}

/// Series resistance around the resonance. Makers' curves of class 2 parts lie at 20 to 40 mΩ for 100 nF and at 2 to 5 mΩ for 10 µF.
pub fn series_resistance(farad: f64) -> Value {
    let ohms = 0.009 * (farad / 1e-6).powf(-0.45);
    Value::new(ohms.clamp(0.002, 1.0), Unit::Ohm, Method::CapacitorLoss)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_large_value_in_a_small_case_loses_most() {
        // Maxim tutorial 5527, table 2: 4.7 µF X7R at 12 V has 32.6 % left in 0805, 73 % in 1206, 88.5 % in 1210, 88.9 % in 1812
        for (code, left) in [("0805", 0.326), ("1206", 0.73), ("1210", 0.885)] {
            let found = under_voltage(4.7e-6, 12.0, Dielectric::Ferroelectric, Case::imperial(code).unwrap());
            assert!((found.value / 4.7e-6 - left).abs() < 0.05, "{code}: {:.3}", found.value / 4.7e-6);
            assert!(found.holds(left * 4.7e-6));
        }
        // the same source, figure 2: 1 µF in 0603 keeps more than 4.7 µF in 0805, 1 µF in 0805 and 1206 more than 4.7 µF in 1210
        let one = |code: &str| under_voltage(1e-6, 12.0, Dielectric::Ferroelectric, Case::imperial(code).unwrap()).value;
        assert!(one("0603") > 0.326e-6 && one("0805") > 0.85e-6 && one("1206") > 0.885e-6);
        // 100 nF at 3.3 V has nearly all of it
        assert!(under_voltage(100e-9, 3.3, Dielectric::Ferroelectric, Case::imperial("0402").unwrap()).value > 95e-9);
        assert!((under_voltage(1e-9, 50.0, Dielectric::Stable, Case::imperial("0402").unwrap()).value - 1e-9).abs() < 1e-18);
    }

    #[test]
    fn inductance_follows_the_size() {
        let of = |code: &str| body_inductance(Case::imperial(code).unwrap()).value;
        // measured, same table
        for (code, pico) in [("0603", 870e-12), ("0805", 1050e-12), ("1206", 1250e-12), ("1210", 980e-12)] {
            assert!((of(code) / pico - 1.0).abs() < 0.13, "{code}: {:.0} pH", of(code) * 1e12);
        }
        assert!(of("0201") < of("0402") && of("0402") < of("0603"));
    }
}
