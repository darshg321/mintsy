//! What parts say about themselves, in words of somebody at a bench: a name, a number and its unit. Models call their figures
//! by the names in their code; what is not known here stays as it is, and is shown last.
use crate::glance::{amps, volts, watts};
use serde_json::Value;

/// A line about a part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fact {
    pub name: String,
    pub value: String,
    /// Says something without knowing the model.
    pub is_clear: bool,
}

/// Endings of a name that are its unit.
const UNITS: [(&str, &str); 22] = [
    ("c", "°C"),
    ("pa", "Pa"),
    ("lux", "lx"),
    ("mah", "mAh"),
    ("mhz", "MHz"),
    ("mw", "mW"),
    ("rh", "%"),
    ("percent", "%"),
    ("ppb", "ppb"),
    ("ppm", "ppm"),
    ("g", "g"),
    ("dps", "°/s"),
    ("ut", "µT"),
    ("db", "dB"),
    ("mb", "MB"),
    ("kb", "kB"),
    ("bytes", "bytes"),
    ("rpm", "rpm"),
    ("ms", "ms"),
    ("deg", "°"),
    ("m", "m"),
    ("ohms", "Ω"),
];

/// Names that say too little: what a person calls it, and the unit that belongs to it.
const NAMES: [(&str, &str, &str); 24] = [
    ("target", "Set to", "volts"),
    ("volts in", "Input voltage", "volts"),
    ("volts out", "Output voltage", "volts"),
    ("vdd", "Supply", "volts"),
    ("vgs", "Gate to source", "volts"),
    ("charge set", "Charging current allowed", "amps"),
    ("input limit", "Input current allowed", "amps"),
    ("level", "Charge", "%"),
    ("quality", "Link quality", "%"),
    ("altitude", "Altitude", "m"),
    ("altitude m", "Altitude", "m"),
    ("lat", "Latitude", "°"),
    ("lon", "Longitude", "°"),
    ("heading", "Heading", "°"),
    ("sample rate", "Sample rate", "hz"),
    ("baud", "Speed", "baud"),
    ("speed", "Speed", "×"),
    ("satellites", "Satellites", ""),
    ("samples", "Samples taken", ""),
    ("measurements", "Measurements taken", ""),
    ("frames", "Frames", ""),
    ("flash mb", "Flash", "MB"),
    ("firmware", "Program", ""),
    ("clock source", "Clock from", ""),
];
/// States that only the author of a model would call so.
const STATES: [(&str, &str); 9] = [
    ("holding", "holds its voltage"),
    ("suspend", "suspended"),
    ("sleep", "asleep"),
    ("dropout", "input too low to hold it"),
    ("limiting", "at its current limit"),
    ("supplement", "battery helps the input"),
    ("off", "off"),
    ("good", "good"),
    ("none", "none"),
];

/// "12", "1 234 567", "0.1235"
pub fn number(value: f64) -> String {
    let trimmed =
        |text: String| if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text };
    if value.fract() != 0.0 || value.abs() > 1e15 {
        let digits = (3 - value.abs().max(1e-9).log10().floor() as i32).clamp(0, 9) as usize;
        let text = trimmed(format!("{value:.digits$}"));
        return if text == "-0" { "0".into() } else { text };
    }
    let digits = format!("{:.0}", value.abs());
    let groups: Vec<&str> = digits.as_bytes().rchunks(3).rev().filter_map(|group| std::str::from_utf8(group).ok()).collect();
    format!("{}{}", if value < 0.0 { "-" } else { "" }, if digits.len() > 4 { groups.join("\u{a0}") } else { digits })
}
fn hertz(value: f64) -> String {
    let (factor, unit) = if value >= 1e6 {
        (1e-6, "MHz")
    } else if value >= 1e3 {
        (1e-3, "kHz")
    } else {
        (1.0, "Hz")
    };
    format!("{} {unit}", number((value * factor * 1000.0).round() / 1000.0))
}
/// "usb clock" is "USB clock".
fn capital(text: &str) -> String {
    const SHORT: [&str; 22] = [
        "usb", "hse", "hsi", "pll", "sysclk", "hclk", "pclk", "spi", "i2c", "i2s", "uart", "adc", "dac", "dma", "rx", "tx",
        "dtr", "rts", "cts", "nfc", "gps", "id",
    ];
    let words = text.split(' ').map(|word| if SHORT.contains(&word) { word.to_uppercase() } else { word.to_owned() });
    let text = words.collect::<Vec<_>>().join(" ");
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| first.to_uppercase().chain(letters).collect())
}

/// A number with a unit of the simulator. `None`: that is no unit.
fn measured(unit: &str, value: f64) -> Option<String> {
    Some(match unit {
        "volts" => volts(Some(value as f32)),
        "amps" => amps(value),
        "milliamps" => amps(value / 1000.0),
        "watts" => watts(value),
        "hz" => hertz(value),
        "ns" => format!("{} ms", number(value / 1e6)),
        _ => {
            let (_, sign) = UNITS.iter().find(|(known, _)| *known == unit)?;
            let gap = if sign.starts_with('°') && *sign == "°" { "" } else { " " };
            format!("{}{gap}{sign}", number(value))
        }
    })
}
/// What a value with this unit is called when its name says no more.
fn quantity(unit: &str) -> &str {
    match unit {
        "volts" => "voltage",
        "amps" | "milliamps" => "current",
        "watts" => "power",
        "hz" | "mhz" => "frequency",
        "rpm" => "speed",
        "c" => "temperature",
        "pa" => "pressure",
        "lux" => "light",
        _ => "",
    }
}

/// A state as lines; long lists are left out.
pub fn facts(state: &Value) -> Vec<Fact> {
    let mut found = Vec::new();
    walk("", state, &mut found);
    // what says something first, otherwise in its own order
    found.sort_by_key(|fact| !fact.is_clear);
    found
}
fn walk(key: &str, value: &Value, out: &mut Vec<Fact>) {
    let is_raw = key.split(' ').any(|word| word == "raw" || word == "noise");
    match value {
        Value::Null => {}
        Value::String(text) if text.is_empty() => {}
        Value::Array(list) if list.is_empty() || list.len() > 16 => {}
        Value::Array(list) if list.iter().any(|value| value.is_object() || value.is_array()) => {
            list.iter().enumerate().for_each(|(i, value)| walk(&format!("{key} {}", i + 1), value, out));
        }
        Value::Array(list) => {
            let (name, unit) = key.rsplit_once(' ').unwrap_or((key, ""));
            let sign = UNITS.iter().find(|(known, _)| *known == unit).map(|(_, sign)| *sign);
            let values =
                list.iter().map(|value| value.as_f64().map_or_else(|| short(value), number)).collect::<Vec<_>>().join("  ");
            let (name, value) = sign.map_or_else(|| (key, values.clone()), |sign| (name, format!("{values} {sign}")));
            out.push(Fact { name: capital(name), value, is_clear: sign.is_some() && !is_raw });
        }
        Value::Object(fields) => {
            fields.iter().for_each(|(name, value)| walk(format!("{key} {}", name.replace('_', " ")).trim(), value, out));
        }
        _ => {
            let mut fact = fact(key, value);
            fact.is_clear &= !is_raw;
            out.push(fact);
        }
    }
}
fn short(value: &Value) -> String {
    match value {
        Value::Bool(yes) => if *yes { "yes" } else { "no" }.into(),
        Value::Number(n) => number(n.as_f64().unwrap_or(0.0)),
        Value::String(text) => STATES.iter().find(|(state, _)| state == text).map_or_else(
            || if text.bytes().all(|b| b.is_ascii_lowercase() || b == b'_') { text.replace('_', " ") } else { text.clone() },
            |(_, words)| (*words).to_owned(),
        ),
        other => other.to_string(),
    }
}
fn fact(key: &str, value: &Value) -> Fact {
    let known = NAMES.iter().find(|(name, ..)| *name == key);
    let Some(size) = value.as_f64() else {
        return Fact {
            name: known.map_or_else(|| capital(key), |(_, name, _)| (*name).to_owned()),
            value: short(value),
            is_clear: true,
        };
    };
    if let Some((_, name, unit)) = known {
        let value = measured(unit, size).unwrap_or_else(|| match *unit {
            "" => number(size),
            "°" => format!("{}°", number(size)),
            unit => format!("{} {unit}", number(size)),
        });
        return Fact { name: (*name).to_owned(), value, is_clear: true };
    }
    // a unit at the end of a name belongs to the number: "charge amps" is a current
    let (name, unit) = key.rsplit_once(' ').unwrap_or(("", key));
    if let Some(value) = measured(unit, size).filter(|_| !name.is_empty() || !quantity(unit).is_empty()) {
        let what = quantity(unit);
        let name = if name.is_empty() || what.is_empty() || name.ends_with(what) {
            if name.is_empty() { what.to_owned() } else { name.to_owned() }
        } else {
            format!("{name} {what}")
        };
        return Fact { name: capital(&name), value, is_clear: true };
    }
    if let Some((unit @ ("volts" | "amps"), rest)) = key.split_once(' ') {
        return Fact {
            name: capital(&format!("{rest} {}", quantity(unit))),
            value: measured(unit, size).unwrap_or_default(),
            is_clear: true,
        };
    }
    Fact { name: capital(key), value: number(size), is_clear: false }
}

/// "4 to 7, 9": numbers of pins that follow each other are one word.
pub fn ranges(numbers: &[&str]) -> String {
    let mut found: Vec<(&str, &str)> = Vec::new();
    let follows = |a: &str, b: &str| a.parse::<u32>().is_ok_and(|a| b.parse() == Ok(a + 1));
    for number in numbers {
        match found.last_mut() {
            Some((_, last)) if follows(last, number) => *last = number,
            _ => found.push((number, number)),
        }
    }
    let words = found.iter().flat_map(|(first, last)| match (first == last, follows(first, last)) {
        (true, _) => vec![(*first).to_owned()],
        (_, true) => vec![(*first).to_owned(), (*last).to_owned()],
        _ => vec![format!("{first} to {last}")],
    });
    words.collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_as_a_person_writes_them() {
        assert_eq!(
            [12.0, 1234.0, 1_234_567.0, 0.123_45, -2.5].map(number),
            ["12", "1234", "1\u{a0}234\u{a0}567", "0.1235", "-2.5"]
        );
    }

    #[test]
    fn a_state_becomes_lines_with_units() {
        let state = json!({
            "volts_in": 5.0, "input_amps": 0.012, "mode": "holding", "target": 4.946_36, "ok": true, "nothing": null, "hz": 48_000.0,
            "accel_g": [0.0, 0.5, 1.0], "channels": { "a": { "levels": 3 } }, "raw": { "temperature": 7 }, "humidity_rh": 50, "charge_set": 0.4944,
            "temperature_c": 25.0, "rail_volts": 3.3, "usb_clock_ok": true, "file": "a_b.HEX", "long": (0..100).collect::<Vec<_>>(),
        });
        let lines = |clear: bool| {
            let mut lines: Vec<String> = facts(&state)
                .into_iter()
                .filter(|fact| fact.is_clear == clear)
                .map(|fact| format!("{}: {}", fact.name, fact.value))
                .collect();
            lines.sort();
            lines
        };
        assert_eq!(
            lines(true),
            [
                "Accel: 0  0.5  1 g",
                "Charging current allowed: 494 mA",
                "File: a_b.HEX",
                "Frequency: 48 kHz",
                "Humidity: 50 %",
                "Input current: 12 mA",
                "Input voltage: 5.00 V",
                "Mode: holds its voltage",
                "Ok: yes",
                "Rail voltage: 3.30 V",
                "Set to: 4.95 V",
                "Temperature: 25 °C",
                "USB clock ok: yes",
            ]
        );
        // a number without a unit is for those who know the model
        assert_eq!(lines(false), ["Channels a levels: 3", "Raw temperature: 7"]);
    }

    #[test]
    fn pins_in_a_row_are_one_word() {
        assert_eq!(ranges(&["4", "5", "6", "7", "9"]), "4 to 7, 9");
        assert_eq!(ranges(&["1", "2", "A4", "B5"]), "1, 2, A4, B5");
        assert_eq!(ranges(&[]), "");
    }
}
