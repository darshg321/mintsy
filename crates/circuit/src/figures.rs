//! What a pin is like electrically, where the entry of the part does not say: usual values for the kind of part, all in one place, with
//! where they come from. An entry says it better: `pin_pf`, `rise_ns`.
use board::PartSpec;
use physics::ferrite::Bead;

/// Input of a CMOS chip in a small package. Data sheets give 5 pF (STM32F405, table 48, `C_IO`), 6 pF at most (W25Q128JV, section 9.2), up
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
/// Logic of the LVC family and USB chips; entries of logic families have theirs from the IBIS models of TI, 0.4 to 1.7 ns.
const LOGIC_RISE: f64 = 0.6e-9;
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

// ---- supplies ----------------------------------------------------------------------------------------------------------------------

/// What a regulator looks like above the frequencies at which it regulates, as an inductance. Load steps in data sheets give 80 to 400 nH for
/// usual LDOs and 280 to 2750 nH for small converters (the entries that have `source_nh` say where); far more for the slowest LDOs.
const LDO_HENRY: f64 = 300e-9;
const CONVERTER_HENRY: f64 = 1000e-9;
/// A pair of wires has about 0.7 µH for a metre: USB cable of a metre, leads of a battery of 10 cm.
const CABLE_HENRY: f64 = 0.7e-6;
const LEADS_HENRY: f64 = 70e-9;
/// A bead gives way with the current through it; this much is usual behind one, amperes.
const BEAD_AMPS: f64 = 0.1;
/// A switch, a diode, a coil that nobody has named: the way to the supply behind it.
const PASSED_HENRY: f64 = 20e-9;
pub const ELECTROLYTIC_OHMS: f64 = 0.3;
pub const ELECTROLYTIC_HENRY: f64 = 3e-9;

pub fn source_henry(part: &PartSpec) -> f64 {
    if let Some(nh) = part.params.get("source_nh").and_then(serde_json::Value::as_f64) {
        return nh * 1e-9;
    }
    match part.model.as_str() {
        "UsbHost" | "UsbSupply" | "UsbCharger" => CABLE_HENRY,
        _ if part.external => LEADS_HENRY,
        "Ldo" | "PowerPathCharger" | "LinearCharger" => LDO_HENRY,
        "Buck" | "BuckSw" | "Boost" => CONVERTER_HENRY,
        "Ferrite" => Bead::read(&part.value).map_or(PASSED_HENRY, |bead| bead.henry(BEAD_AMPS).value),
        _ => PASSED_HENRY,
    }
}

/// It holds its output by a loop.
pub fn regulates(part: &PartSpec) -> bool {
    matches!(part.model.as_str(), "Ldo" | "Buck" | "BuckSw" | "Boost" | "PowerPathCharger" | "LinearCharger")
}

/// Something that takes its current from a supply in steps.
pub fn is_chip(part: &PartSpec) -> bool {
    !matches!(
        part.model.as_str(),
        "Resistor"
            | "Ferrite"
            | "Capacitor"
            | "Connector"
            | "TestPoint"
            | "Crystal"
            | "Unmodelled"
            | "Led"
            | "Diode"
            | "DiodeArray"
            | "Switch"
    )
}

/// The chip behind its supply pins: about 1 nH of bond wire or lead frame for each pin (JEDEC and maker values: 0.5 to 2 nH), and the
/// capacitance of its die and package, about 1 nF for a small chip and 10 nF for a microcontroller (Smith and Bogatin, Principles of
/// Power Integrity, 9.5: 10 to 100 nF for large ones). Entries say it better: `die_nf`.
pub fn load(part: &PartSpec, is_processor: bool, pins: usize) -> physics::rail::Member {
    let usual = if is_processor { 10.0 } else { 1.0 };
    let farad = part.param_f64("die_nf", usual) * 1e-9 / pins.max(1) as f64;
    physics::rail::Member::Load { farad, ohms: 0.1 * pins.max(1) as f64, henry: 1e-9 }
}

/// Length of the cable that a plug-in brings: a USB cable has a metre, everything else sits near the board.
pub fn cable_metres(part: &PartSpec) -> f64 {
    let usual = if part.model.starts_with("Usb") || part.model == "VgaMonitor" { 1.0 } else { 0.1 };
    part.param_f64("cable_m", usual)
}

/// Inputs that are tied to a supply, like EN or CS, take no current from it. Supply pins have a V in their name in all entries, or are the
/// input of a regulator or the contact of a battery.
pub fn is_supply_pin(name: &str) -> bool {
    name.contains('V') || name.contains("IN") || matches!(name, "POS" | "BAT" | "OUT")
}

/// Frequency of a switching converter and the inductance of its coil, where nobody says it: 1 MHz and 2.2 µH for a module with its coil
/// inside, which are usual for a few volts and amperes. `None` for everything that does not switch.
pub fn converter(part: &PartSpec) -> Option<(f64, f64)> {
    let switches = matches!(part.model.as_str(), "Buck" | "BuckSw" | "Boost");
    switches.then(|| (part.param_f64("switching_hz", 1e6), part.param_f64("coil_uh", 2.2) * 1e-6))
}

/// The inductance in the value of a coil: "4.7uH", "10 µH", "2u2".
pub fn henry(value: &str) -> Option<f64> {
    let value = value.trim();
    let end = value.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(value.len());
    let (number, rest) = value.split_at(end);
    let number: f64 = number.parse().ok()?;
    let mut rest = rest.trim_start().chars();
    let factor = match rest.next()? {
        'n' => 1e-9,
        'u' | 'µ' | 'μ' => 1e-6,
        'm' => 1e-3,
        _ => return None,
    };
    // "2u2" has its decimals behind the unit
    let decimals: String = rest.take_while(char::is_ascii_digit).collect();
    let decimals = format!("0.{decimals}0").parse::<f64>().unwrap_or(0.0);
    Some((number + decimals) * factor)
}

/// From the ground of the die through one pin to the plane, with half a nanohenry for the via. Usual values of packages (JEDEC, makers'
/// application notes such as TI SCBA004): 15 nH for DIP, 5 for SO, 3 for TSSOP and QFP, 1 for packages without leads. An entry: `pin_nh`.
pub fn ground_henry(part: &PartSpec, footprint: &str) -> f64 {
    let name = footprint.to_ascii_uppercase();
    let is = |kinds: &[&str]| kinds.iter().any(|kind| name.contains(kind));
    let usual = if is(&["DIP-", "PDIP"]) {
        15.0
    } else if is(&["TSSOP", "SSOP", "QFP", "MSOP", "VSSOP", "SOT"]) {
        3.0
    } else if is(&["SOIC", "SOP", "SO-"]) {
        5.0
    } else {
        1.0
    };
    (part.param_f64("pin_nh", usual) + 0.5) * 1e-9
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coils_are_read() {
        for (text, expected) in [("4.7uH", 4.7e-6), ("10 µH", 10e-6), ("2u2", 2.2e-6), ("470nH/3A", 470e-9)] {
            assert!((henry(text).unwrap() / expected - 1.0).abs() < 1e-9, "{text}");
        }
        assert_eq!(henry("600R@100MHz"), None);
    }
}
