//! What the app says about a board in a few words.
use crate::live::{Board, Now};
use serde_json::Value;

/// Nets of the top sheet start with a slash, which says nothing to a reader.
pub fn plain(net: &str) -> &str {
    net.strip_prefix('/').unwrap_or(net)
}
pub fn count(number: usize, one: &str) -> String {
    if number == 1 { format!("1 {one}") } else { format!("{number} {one}s") }
}

pub fn volts(value: Option<f32>) -> String {
    let Some(value) = value else { return "floating".into() };
    let size = value.abs();
    if size < 0.0005 {
        "0.00 V".into() // and never "-0.00"
    } else if size < 0.01 {
        format!("{:.1} mV", value * 1000.0)
    } else if size < 0.1 {
        format!("{:.0} mV", value * 1000.0)
    } else {
        format!("{value:.2} V")
    }
}
/// Three digits that say something: 1230, 12.3, 0.0123.
fn three(value: f64) -> String {
    let digits = if value == 0.0 { 0 } else { (2 - value.abs().log10().floor() as i32).clamp(0, 9) as usize };
    let text = format!("{value:.digits$}");
    if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text }
}
fn small(value: f64, unit: &str) -> String {
    let size = value.abs();
    let (factor, prefix) = match size {
        _ if size < 1e-6 => return format!("0 {unit}"), // below what a bench meter shows
        _ if size >= 1.0 => (1.0, ""),
        _ if size >= 1e-3 => (1e3, "m"),
        _ => (1e6, "µ"),
    };
    format!("{} {prefix}{unit}", three(value * factor))
}
pub fn amps(value: f64) -> String {
    small(value, "A")
}
pub fn watts(value: f64) -> String {
    small(value, "W")
}
/// "0:07", "12:30", "2:05:00": what has passed on the board. While it stands still, to the microsecond.
pub fn clock(ns: u64, running: bool) -> String {
    let seconds = ns / 1_000_000_000;
    let (hours, minutes, rest) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let part = if running { String::new() } else { format!(".{:06}", ns / 1000 % 1_000_000) };
    if hours > 0 { format!("{hours}:{minutes:02}:{rest:02}{part}") } else { format!("{minutes}:{rest:02}{part}") }
}

pub fn is_supply(board: &Board, net: usize) -> bool {
    let name = plain(board.net_name(net)).to_ascii_uppercase();
    board.supplies.contains(&net) || ["GND", "AGND", "DGND", "PGND", "VSS", "0V"].contains(&name.as_str())
}
/// "high", "low" or between, and nothing for a supply or where there is no logic. CMOS inputs change at 30 to 70 % of their
/// supply; that is the lowest one of the parts on the net.
pub fn level(board: &Board, now: &Now, net: usize) -> &'static str {
    let Some(value) = now.volts(net).filter(|_| !is_supply(board, net)) else { return "" };
    let supplies = board.pins_on(net).flat_map(|(part, _)| &part.pins).filter_map(|pin| board.net(pin.net.as_ref()?));
    let volts = supplies.filter(|net| board.supplies.contains(net)).filter_map(|net| now.volts(net)).filter(|volts| *volts > 0.5);
    let supply = volts.fold(f32::MAX, f32::min);
    if supply == f32::MAX {
        ""
    } else if value >= 0.7 * supply {
        "high"
    } else if value <= 0.3 * supply {
        "low"
    } else {
        "between low and high"
    }
}

/// Nothing on the board gets a voltage.
pub fn is_off(board: &Board, now: &Now) -> bool {
    !board.supplies.is_empty() && !board.supplies.iter().any(|net| now.volts(*net).unwrap_or(0.0).abs() > 0.5)
}
/// How it is, in a few words.
pub fn state(board: &Board, now: &Now) -> &'static str {
    match () {
        () if now.trouble.is_some() => "Stopped",
        () if !now.running => "Paused",
        () if is_off(board, now) => "No power",
        () => "Running",
    }
}

/// "USB-C cable to a computer" is a USB-C cable: what fits on a small sign.
pub fn short_name(name: &str, longest: usize) -> String {
    let ends = [",", " to ", " with ", " for ", "("].iter().filter_map(|end| name.find(end)).min();
    let start = name[..ends.unwrap_or(name.len())].trim();
    if start.chars().count() <= longest {
        return start.to_owned();
    }
    let cut: String = start.chars().take(longest - 1).collect();
    format!("{}…", cut.trim_end())
}
/// What a hand would call it: "SW2 RESET", by the signal it is on, or else by its value.
pub fn hand_name(board: &Board, part: &str) -> String {
    let Some(spec) = board.part(part) else { return part.to_owned() };
    let is_named = |net: &&str| {
        let nameless = ["Net-(", "unconnected-("].iter().any(|start| plain(net).starts_with(start));
        !nameless && board.net(net).is_none_or(|net| !is_supply(board, net))
    };
    let signal = spec.pins.iter().filter_map(|pin| pin.net.as_deref()).find(is_named);
    let is_word = |value: &str| value.len() > 1 && value.starts_with(|c: char| c.is_ascii_uppercase()) && value[1..].bytes().all(|b| b.is_ascii_lowercase());
    match signal {
        Some(net) => format!("{part} {}", plain(net).rsplit('/').next().unwrap_or_default()),
        None if is_word(&spec.value) => format!("{part} {}", spec.value),
        None => part.to_owned(),
    }
}

// ---- a state as lines ---------------------------------------------------------------------------------------------------
/// Units that stand at the end of a name.
fn with_unit(unit: &str, value: f64) -> Option<String> {
    Some(match unit {
        "volts" => volts(Some(value as f32)),
        "amps" => amps(value),
        "milliamps" => amps(value / 1000.0),
        "watts" => watts(value),
        "hz" => hertz(value),
        "ns" => format!("{} ms", number(value / 1e6)),
        "ms" | "bytes" | "rpm" => format!("{} {unit}", number(value)),
        "c" => format!("{} °C", number(value)),
        "pa" => format!("{} Pa", number(value)),
        "lux" => format!("{} lx", number(value)),
        "mah" => format!("{} mAh", number(value)),
        "mhz" => format!("{} MHz", number(value)),
        "mw" => format!("{} mW", number(value)),
        _ => return None,
    })
}
fn alone(unit: &str) -> &str {
    match unit {
        "volts" => "voltage",
        "amps" | "milliamps" => "current",
        "watts" => "power",
        "hz" => "frequency",
        "rpm" => "speed",
        other => other,
    }
}
fn hertz(value: f64) -> String {
    let (factor, unit) = if value >= 1e6 { (1e-6, "MHz") } else if value >= 1e3 { (1e-3, "kHz") } else { (1.0, "Hz") };
    let text = format!("{:.3}", value * factor);
    format!("{} {unit}", text.trim_end_matches('0').trim_end_matches('.'))
}
/// "1 234 567", "0.1235"
pub fn number(value: f64) -> String {
    if value.fract() != 0.0 || value.abs() > 1e15 {
        let digits = (3 - value.abs().max(1e-9).log10().floor() as i32).clamp(0, 9) as usize;
        let text = format!("{value:.digits$}");
        return if text.contains('.') { text.trim_end_matches('0').trim_end_matches('.').to_owned() } else { text };
    }
    let digits = format!("{:.0}", value.abs());
    let groups: Vec<&str> = digits.as_bytes().rchunks(3).rev().filter_map(|group| std::str::from_utf8(group).ok()).collect();
    format!("{}{}", if value < 0.0 { "-" } else { "" }, if digits.len() > 4 { groups.join("\u{a0}") } else { digits })
}
fn short(value: &Value) -> String {
    match value {
        Value::Bool(yes) => if *yes { "yes" } else { "no" }.into(),
        Value::Number(n) => number(n.as_f64().unwrap_or(0.0)),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// A state as lines of name and value; long lists are left out.
pub fn facts(key: &str, value: &Value, out: &mut Vec<(String, String)>) {
    match value {
        Value::Null => {}
        Value::String(text) if text.is_empty() => {}
        Value::Array(list) if list.len() > 16 => {}
        Value::Array(list) if list.iter().any(|value| value.is_object() || value.is_array()) => {
            list.iter().enumerate().for_each(|(i, value)| facts(&format!("{key} {}", i + 1), value, out));
        }
        Value::Array(list) if list.is_empty() => {}
        Value::Array(list) => out.push((key.into(), list.iter().map(short).collect::<Vec<_>>().join("  "))),
        Value::Object(fields) => {
            fields.iter().for_each(|(name, value)| facts(format!("{key} {}", name.replace('_', " ")).trim(), value, out));
        }
        _ => out.push(fact(key, value)),
    }
}
fn fact(key: &str, value: &Value) -> (String, String) {
    let Some(size) = value.as_f64() else { return (key.into(), short(value)) };
    // a unit at the end of a name belongs to the number
    let (name, unit) = key.rsplit_once(' ').unwrap_or(("", key));
    if let Some(text) = with_unit(unit, size) {
        return (if name.is_empty() { alone(unit) } else { name }.into(), text);
    }
    if let Some((first @ ("volts" | "amps"), rest)) = key.split_once(' ') {
        return (format!("{} {rest}", alone(first)), with_unit(first, size).unwrap_or_default());
    }
    (key.into(), short(value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_as_on_a_meter() {
        assert_eq!([Some(3.3), Some(0.0), Some(-0.0002), Some(0.0421), Some(0.0042), None].map(volts), ["3.30 V", "0.00 V", "0.00 V", "42 mV", "4.2 mV", "floating"]);
        assert_eq!([1.234, 0.00904, 0.000_012, 0.0, -0.5].map(amps), ["1.23 A", "9.04 mA", "12 µA", "0 A", "-500 mA"]);
        assert_eq!([12.0, 1234.0, 1_234_567.0, 0.123_45, -2.5].map(number), ["12", "1234", "1\u{a0}234\u{a0}567", "0.1235", "-2.5"]);
        assert_eq!((clock(7_900_000_000, true), clock(3_725_000_001_000, false)), ("0:07".into(), "1:02:05.000001".into()));
    }

    #[test]
    fn a_state_becomes_lines_with_units() {
        let mut lines = Vec::new();
        facts("", &json!({ "volts_in": 5.0, "input_amps": 0.012, "mode": "holding", "on": true, "nothing": null, "hz": 48_000.0, "list": [1, 2.5], "cells": [{ "volts": 4.1 }] }), &mut lines);
        let mut lines: Vec<String> = lines.iter().map(|(name, value)| format!("{name}: {value}")).collect();
        lines.sort();
        assert_eq!(lines, ["cells 1: 4.10 V", "frequency: 48 kHz", "input: 12 mA", "list: 1  2.5", "mode: holding", "on: yes", "voltage in: 5.00 V"]);
    }

    #[test]
    fn names_that_fit_on_a_sign() {
        assert_eq!(short_name("USB-C cable to a computer", 20), "USB-C cable");
        assert_eq!(short_name("SoloGood M10-180C compass", 20), "SoloGood M10-180C c…");
    }
}
