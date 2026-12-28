//! What a pin is like electrically, where the entry of the part does not say: usual values for the kind of part, all in one place, with
//! where they come from. An entry says it better: `pin_pf`, `rise_ns`.
use board::PartSpec;

/// Input of a CMOS chip in a small package. Data sheets give 5 pF (STM32F405, table 48, C_IO), 6 pF at most (W25Q128JV, section 9.2), up
/// to 10 pF for sensors on I2C (their largest).
const CHIP_FARAD: f64 = 5e-12;
/// A wire of a plug-in: about 10 cm of cable with 50 to 100 pF/m and an input at its end.
const PLUG_FARAD: f64 = 12e-12;
/// End caps of small resistors, capacitors and connectors.
const PASSIVE_FARAD: f64 = 0.5e-12;

/// From 0 to 100 % for an output about which nothing is known.
pub const USUAL_RISE: f64 = 3e-9;
/// Microcontrollers and FPGAs with their usual speed setting: 2.5 to 4 ns from 10 to 90 % into 30 pF for the STM32F405 at its fastest
/// (table 50), about 2 ns for others of this size. From 0 to 100 % is a quarter more.
const PROCESSOR_RISE: f64 = 3e-9;
/// Logic of the LVC and AUP families and USB chips.
const LOGIC_RISE: f64 = 2e-9;
/// A chip whose bus runs up to a clock cannot take longer for an edge than about this part of a period.
const PERIOD_SHARE: f64 = 0.15;
const SLOWEST_RISE: f64 = 10e-9;

pub fn input_farad(part: &PartSpec) -> f64 {
    let usual = match part.model.as_str() {
        "Resistor" | "Ferrite" | "Capacitor" | "Connector" | "TestPoint" | "Crystal" | "Unmodelled" | "Led" => PASSIVE_FARAD,
        _ if part.external => PLUG_FARAD,
        _ => CHIP_FARAD,
    };
    part.params.get("pin_pf").and_then(serde_json::Value::as_f64).map_or(usual, |pf| pf * 1e-12)
}

pub fn output_rise(part: &PartSpec, is_processor: bool) -> f64 {
    if let Some(ns) = part.params.get("rise_ns").and_then(serde_json::Value::as_f64) {
        return ns * 1e-9;
    }
    let hz = part.param_f64("max_hz", 0.0);
    if is_processor {
        PROCESSOR_RISE
    } else if hz > 0.0 {
        (PERIOD_SHARE / hz).min(SLOWEST_RISE)
    } else if part.model.starts_with("Logic") {
        LOGIC_RISE
    } else {
        USUAL_RISE
    }
}
