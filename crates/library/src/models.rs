//! The model table of DESIGN.md: which models there are, their pin roles and the figures they need from an entry.

pub use board::Model;

mod power;
mod sound;

pub(crate) const CHIP: Model = Model::CHIP;
const PLUG: Model = Model::PLUG;

/// Every pin name in `library/logic/`.
const LOGIC_PINS: &[&str] = &[
    "A", "B", "C", "D", "E", "F", "G", "H", "S", "W", "Y", "1A", "1B", "1C", "1D", "1G", "1Q", "1Y", "2A", "2B", "2C", "2D",
    "2G", "2Q", "2Y", "3A", "3B", "3C", "3D", "3Q", "3Y", "4A", "4B", "4D", "4Q", "4Y", "5A", "5D", "5Q", "5Y", "6A", "6D", "6Q",
    "6Y", "7D", "7Q", "8D", "8Q", "A1", "A2", "A3", "A4", "A5", "A6", "A7", "A8", "B1", "B2", "B3", "B4", "B5", "B6", "B7", "B8",
    "CO", "D0", "D1", "D2", "D3", "D4", "D5", "D6", "D7", "G1", "LE", "NC", "OE", "Q0", "Q1", "Q2", "Q3", "Q4", "Q5", "Q6", "Q7",
    "Q8", "Q9", "QA", "QB", "QC", "QD", "QE", "QF", "QG", "QH", "QI", "QJ", "QK", "QL", "Y0", "Y1", "Y2", "Y3", "Y4", "Y5", "Y6",
    "Y7", "Y8", "1A1", "1A2", "1A3", "1A4", "1A5", "1A6", "1A7", "1A8", "1B1", "1B2", "1B3", "1B4", "1B5", "1B6", "1B7", "1B8",
    "1C0", "1C1", "1C2", "1C3", "1OE", "1QA", "1QB", "1QC", "1QD", "1QN", "1Y0", "1Y1", "1Y2", "1Y3", "1Y4", "2A1", "2A2", "2A3",
    "2A4", "2A5", "2A6", "2A7", "2A8", "2B1", "2B2", "2B3", "2B4", "2B5", "2B6", "2B7", "2B8", "2C0", "2C1", "2C2", "2C3", "2OE",
    "2QA", "2QB", "2QC", "2QD", "2QN", "2Y0", "2Y1", "2Y2", "2Y3", "2Y4", "3OE", "4OE", "CLK", "CLR", "DIR", "ENP", "ENT", "G2A",
    "G2B", "GND", "OE1", "OE2", "QHN", "QHS", "RCO", "SER", "VCC", "1CLK", "1CLR", "1DIR", "1PRE", "2CLK", "2CLR", "2DIR",
    "2PRE", "DIR1", "DIR2", "LOAD", "RCLK", "SHLD", "VCCA", "VCCB", "CLKEN", "SRCLK", "SRCLR", "CLKINH",
];

const AMPLIFIER_PINS: &[&str] =
    &["V+", "V-", "1IN+", "1IN-", "1OUT", "2IN+", "2IN-", "2OUT", "3IN+", "3IN-", "3OUT", "4IN+", "4IN-", "4OUT"];

/// Figures a logic family must have.
pub const FAMILY_FIGURES: &[&str] = &["supply", "levels", "ohms"];

pub const MODELS: &[Model] = &[
    Model {
        name: "Ldo",
        roles: &["IN", "OUT", "EN", "GND", "PG", "FB", "NC"],
        required: &["IN", "OUT", "GND"],
        supplies: &[("IN", "GND")],
        outputs: &["OUT"],
        needs: &["volts", "dropout", "vin_min", "vin_max"],
        ..CHIP
    },
    Model {
        name: "Buck",
        roles: &["VIN", "VOUT", "SW", "FB", "EN", "GND", "DNC"],
        required: &["VIN", "VOUT", "FB", "GND"],
        supplies: &[("VIN", "GND")],
        outputs: &["VOUT", "SW"],
        needs: &["vref", "vin_min", "vin_max"],
        ..CHIP
    },
    Model {
        // the ends of the first resistor are 1.1 and 1.2; an array with one common pad has 1.1, 2.1 and COM
        name: "ResistorPack",
        roles: &[
            "COM", "1.1", "1.2", "2.1", "2.2", "3.1", "3.2", "4.1", "4.2", "5.1", "5.2", "6.1", "6.2", "7.1", "7.2", "8.1",
            "8.2", "9.1", "9.2",
        ],
        required: &["1.1", "2.1"],
        ..CHIP
    },
    Model { name: "Resistor", roles: &["1", "2"], required: &["1", "2"], ..CHIP },
    Model { name: "Capacitor", roles: &["1", "2"], required: &["1", "2"], ..CHIP },
    Model { name: "Ferrite", roles: &["1", "2"], required: &["1", "2"], ..CHIP },
    Model { name: "Diode", roles: &["A", "K"], required: &["A", "K"], ..CHIP },
    Model { name: "Led", roles: &["A", "K"], required: &["A", "K"], ..CHIP },
    Model { name: "PMosfet", roles: &["G", "S", "D"], required: &["G", "S", "D"], ..CHIP },
    Model { name: "NMosfet", roles: &["G", "S", "D"], required: &["G", "S", "D"], ..CHIP },
    Model { name: "Switch", roles: &["1", "2"], required: &["1", "2"], ..CHIP },
    Model { name: "Crystal", roles: &["OSC1", "OSC2", "GND"], required: &["OSC1", "OSC2"], ..CHIP },
    Model {
        name: "UsbConnector",
        roles: &["VBUS", "DP", "DM", "ID", "CC1", "CC2", "GND", "SBU1", "SBU2", "SHIELD"],
        required: &["VBUS", "GND"], // some sockets are only there for the supply
        ..CHIP
    },
    Model { name: "Connector", ..CHIP },
    Model { name: "TestPoint", ..CHIP },
    // a small board; its entry says what is on it (`kicad::inside`)
    Model { name: "Module", ..CHIP },
    Model { name: "Unmodelled", ..CHIP },
    Model {
        name: "Logic",
        roles: LOGIC_PINS,
        required: &["GND"],
        supplies: &[("VCC", "GND"), ("VCCA", "GND"), ("VCCB", "GND")],
        needs: &["cells"],
        ..CHIP
    },
    Model {
        name: "DiodeArray",
        roles: &["A", "K", "COM", "A1", "A2", "K1", "K2", "R", "G", "B", "IO1", "IO2", "IO3", "IO4", "VBUS", "GND", "NC"],
        ..CHIP
    },
    Model { name: "Npn", roles: &["B", "C", "E"], required: &["B", "C", "E"], ..CHIP },
    Model { name: "Pnp", roles: &["B", "C", "E"], required: &["B", "C", "E"], ..CHIP },
    Model {
        name: "BuckSw",
        roles: &["VIN", "SW", "FB", "EN", "GND", "BST", "NC"],
        required: &["VIN", "SW", "FB", "GND"],
        supplies: &[("VIN", "GND")],
        outputs: &["SW"],
        needs: &["vref", "vin_min", "vin_max"],
        ..CHIP
    },
    Model {
        name: "LoadSwitch",
        roles: &["IN", "OUT", "EN", "GND", "FAULT", "NC"],
        required: &["IN", "OUT", "EN", "GND"],
        supplies: &[("IN", "GND")],
        needs: &["rds_on", "volts_min", "volts_max", "enable_volts"],
        ..CHIP
    },
    Model {
        name: "Supervisor",
        roles: &["VDD", "GND", "RESET", "MR", "NC"],
        required: &["VDD", "GND", "RESET"],
        supplies: &[("VDD", "GND")],
        needs: &["volts", "delay_ms"],
        ..CHIP
    },
    Model {
        name: "Oscillator",
        roles: &["VDD", "GND", "OUT", "OE", "NC"],
        required: &["VDD", "GND", "OUT"],
        supplies: &[("VDD", "GND")],
        ..CHIP
    },
    Model {
        name: "OpAmp",
        roles: AMPLIFIER_PINS,
        required: &["V+", "V-", "1IN+", "1IN-", "1OUT"],
        supplies: &[("V+", "V-")],
        needs: &["volts_min", "volts_max", "drop_high", "drop_low", "headroom"],
        ..CHIP
    },
    Model {
        name: "Comparator",
        roles: AMPLIFIER_PINS,
        required: &["V+", "V-", "1IN+", "1IN-", "1OUT"],
        supplies: &[("V+", "V-")],
        needs: &["volts_min", "volts_max", "headroom"],
        ..CHIP
    },
    Model { name: "Thermistor", roles: &["1", "2"], required: &["1", "2"], ..CHIP },
    Model { name: "Potentiometer", roles: &["1", "W", "3"], required: &["1", "W", "3"], ..CHIP },
    Model {
        name: "Selector",
        roles: &["COM", "T1", "T2", "T3", "T4", "T5", "T6", "T7", "T8", "T9", "T10", "T11", "T12"],
        required: &["COM", "T1"],
        ..CHIP
    },
    Model { name: "Encoder", roles: &["A", "B", "C"], required: &["A", "B", "C"], ..CHIP },
    Model { name: "Relay", roles: &["COIL1", "COIL2", "COM", "NO", "NC"], required: &["COIL1", "COIL2", "COM"], ..CHIP },
    Model { name: "Battery", roles: &["POS", "NEG"], supplies: &[("POS", "NEG")], ..PLUG },
    Model { name: "Supply", roles: &["POS", "NEG"], supplies: &[("POS", "NEG")], ..PLUG },
    Model { name: "UsbHost", roles: &["VBUS", "DP", "DM", "CC", "GND"], supplies: &[("VBUS", "GND")], ..PLUG },
];

/// Models in the base. The others are in modules, see `loader`.
pub fn all() -> impl Iterator<Item = &'static Model> {
    MODELS.iter().chain(power::MODELS).chain(sound::MODELS)
}

/// Loads the module of a model that is not in the base.
pub fn find(name: &str) -> Option<&'static Model> {
    need(name).ok()
}
/// The same, with the reason why there is none.
pub fn need(name: &str) -> Result<&'static Model, String> {
    if let Some(model) = all().find(|model| model.name == name) {
        return Ok(model);
    }
    loader::find(name)?.map(|(model, _)| model).ok_or_else(|| format!("nobody has a model called {name}"))
}
/// A model that can be asked about without loading anything.
pub fn known(name: &str) -> Option<&'static Model> {
    all().find(|model| model.name == name).or_else(|| loader::loaded(name))
}

/// "PA0" from "PA0", "`PA0_WKUP`", "PC14-OSC32_IN" or "PB2/BOOT1".
pub fn gpio_name(function: &str) -> Option<String> {
    let bytes = function.as_bytes();
    let digits = bytes.get(2..)?.iter().take_while(|b| b.is_ascii_digit()).count();
    let is_port = bytes[0].eq_ignore_ascii_case(&b'P') && matches!(bytes[1].to_ascii_uppercase(), b'A'..=b'L');
    let ends = bytes.get(2 + digits).is_none_or(|b| !b.is_ascii_alphanumeric());
    (is_port && matches!(digits, 1 | 2) && ends).then(|| function[..2 + digits].to_ascii_uppercase())
}

/// What the models without code of their own do, for somebody who looks for one.
pub fn about(name: &str) -> &'static str {
    match name {
        "Ldo" => "Voltage regulator, linear (LDO)",
        "Buck" => "Switching regulator, down, with its coil inside",
        "BuckSw" => "Switching regulator, down, with a coil outside",
        "Boost" => "Switching regulator, up",
        "LoadSwitch" => "Switch for a supply (load switch)",
        "Supervisor" => "Watches a supply and holds the reset",
        "Logic" => "Logic: gates, buffers, level shifters, flip-flops",
        "OpAmp" => "Operational amplifier",
        "Comparator" => "Comparator",
        "Oscillator" => "Clock with its own supply",
        "Crystal" => "Crystal or resonator",
        "Resistor" => "Resistor",
        "ResistorPack" => "Several resistors in one case",
        "Capacitor" => "Capacitor",
        "Ferrite" => "Coil or ferrite bead",
        "Diode" => "Diode",
        "DiodeArray" => "Several diodes in one case, also against static electricity",
        "Led" => "LED",
        "NMosfet" => "MOSFET, N channel",
        "PMosfet" => "MOSFET, P channel",
        "Npn" => "Transistor, NPN",
        "Pnp" => "Transistor, PNP",
        "Switch" => "Button, switch or jumper with two contacts",
        "Selector" => "Switch with several positions",
        "Potentiometer" => "Potentiometer",
        "Encoder" => "Rotary encoder, two contacts one after the other",
        "Relay" => "Relay",
        "Thermistor" => "Thermistor, NTC",
        "PtcFuse" => "Fuse that comes back",
        "Speaker" => "Speaker",
        "UsbConnector" => "USB socket",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gpio_names() {
        assert_eq!(gpio_name("PA0_WKUP").as_deref(), Some("PA0"));
        assert_eq!(gpio_name("PC14-OSC32_IN").as_deref(), Some("PC14"));
        assert_eq!(gpio_name("PH0").as_deref(), Some("PH0"));
        assert_eq!(gpio_name("PL7").as_deref(), Some("PL7"));
        for other in ["PG", "P1", "PAD", "VDD", "PB1X", ""] {
            assert_eq!(gpio_name(other), None, "{other}");
        }
    }

    #[test]
    fn table_is_consistent() {
        for model in all() {
            let known = |role: &&str| model.roles.contains(role) || gpio_name(role).is_some();
            assert!(model.required.iter().all(&known), "{}", model.name);
            assert!(model.supplies.iter().all(|(plus, minus)| known(plus) && known(minus)), "{}", model.name);
            assert!(model.outputs.iter().all(known), "{}", model.name);
        }
    }
}
