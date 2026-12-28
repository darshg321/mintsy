//! Results for people: the same JSON as everywhere, laid out for a terminal.
#![allow(clippy::format_push_string)] // text for a terminal needs no speed
use serde_json::{Map, Value};

/// Longest list of short values that is put on one line.
const LINE: usize = 100;

pub fn render(value: &Value) -> String {
    let mut out = String::new();
    match value {
        Value::Object(map) => object(map, 0, &mut out),
        other => out = format!("{}\n", short(other)),
    }
    out
}

fn words(key: &str) -> String {
    key.replace('_', " ")
}

/// A value on one line.
fn short(value: &Value) -> String {
    match value {
        Value::Null => "-".into(),
        Value::Bool(true) => "yes".into(),
        Value::Bool(false) => "no".into(),
        Value::String(text) => text.trim_end().to_owned(),
        Value::Array(list) => list.iter().map(short).collect::<Vec<_>>().join(", "),
        Value::Object(map) => {
            map.iter().map(|(key, value)| format!("{} {}", words(key), short(value))).collect::<Vec<_>>().join(", ")
        }
        Value::Number(number) => number.to_string(),
    }
}

fn is_simple(value: &Value) -> bool {
    match value {
        Value::Array(list) => list.iter().all(|value| !value.is_array() && !value.is_object()) && short(value).len() <= LINE,
        Value::Object(_) => false,
        Value::String(text) => !text.contains('\n'),
        _ => true,
    }
}
fn is_empty(value: &Value) -> bool {
    value.as_array().is_some_and(Vec::is_empty) || value.as_object().is_some_and(|map| map.values().all(is_empty))
}

fn object(map: &Map<String, Value>, indent: usize, out: &mut String) {
    let margin = " ".repeat(indent);
    let shown: Vec<_> = map.iter().filter(|(_, value)| !value.is_null()).collect();
    let width = shown.iter().filter(|(_, value)| is_simple(value)).map(|(key, _)| key.chars().count()).max().unwrap_or(0);
    // what fits on a line first, then what needs room
    for (key, value) in shown.iter().filter(|(_, value)| is_simple(value) && !is_empty(value)) {
        *out += &format!("{margin}{:<width$}  {}\n", words(key), short(value));
    }
    for (key, value) in shown.iter().filter(|(_, value)| !is_simple(value) && !is_empty(value)) {
        *out += &format!("{margin}{}\n", words(key));
        match value {
            Value::Object(map) => object(map, indent + 2, out),
            Value::Array(list) => array(list, indent + 2, out),
            other => short(other).lines().for_each(|line| *out += &format!("{margin}  {line}\n")),
        }
    }
    // nothing wrong is worth saying
    for (key, _) in shown.iter().filter(|(key, value)| is_empty(value) && (key.contains("findings") || key.contains("lacks"))) {
        *out += &format!("{margin}{}  none\n", words(key));
    }
}

fn array(list: &[Value], indent: usize, out: &mut String) {
    let margin = " ".repeat(indent);
    let maps: Vec<&Map<String, Value>> = list.iter().filter_map(Value::as_object).collect();
    if maps.len() < list.len() {
        for value in list {
            *out += &format!("{margin}{}\n", short(value));
        }
        return;
    }
    // findings read like sentences
    if maps.iter().all(|map| map.contains_key("severity") && map.contains_key("message")) {
        for map in maps {
            let severity = match map["severity"].as_str() {
                Some("info") => "note",
                Some(other) => other,
                None => "",
            };
            // what is wrong from the start needs no time
            let since = map.get("since").and_then(Value::as_f64).filter(|since| *since >= 0.001);
            let since = since.map_or_else(String::new, |since| format!(" (since {since:.3} s)"));
            let explains = map.get("explains").and_then(Value::as_u64).filter(|count| *count > 0);
            let explains = explains.map_or_else(String::new, |count| format!("; explains {count} more"));
            *out += &format!("{margin}{severity:<8} {}{since}{explains}\n", short(&map["message"]));
            for (what, shows) in map.get("evidence").and_then(Value::as_object).into_iter().flatten() {
                *out += &format!("{margin}{:<8}   {what}: {}\n", "", short(shows));
            }
        }
        return;
    }
    // texts of several lines, like commands to copy, do not fit into a table
    let is_long = |value: &Value| value.as_str().is_some_and(|text| text.trim_end().contains('\n'));
    if maps.iter().any(|map| map.values().any(is_long)) {
        for (at, map) in maps.iter().enumerate() {
            if at > 0 {
                *out += "\n";
            }
            // what it is about first, then the long text, each line as it is
            for text in map.values().filter(|value| !value.is_null() && !is_long(value)) {
                *out += &format!("{margin}{}\n", short(text));
            }
            for line in map.values().filter(|value| is_long(value)).filter_map(Value::as_str).flat_map(str::lines) {
                *out += &format!("{line}\n");
            }
        }
        return;
    }
    let mut keys: Vec<&String> = Vec::new();
    for key in maps.iter().flat_map(|map| map.iter()).filter(|(_, value)| !value.is_null()).map(|(key, _)| key) {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let cell = |map: &Map<String, Value>, key: &String| map.get(key).map_or_else(String::new, short);
    let mut rows: Vec<Vec<String>> = vec![keys.iter().map(|key| words(key)).collect()];
    rows.extend(maps.iter().map(|map| keys.iter().map(|key| cell(map, key)).collect()));
    let widths: Vec<usize> =
        (0..keys.len()).map(|at| rows.iter().map(|row| row[at].chars().count()).max().unwrap_or(0).min(LINE / 2)).collect();
    for row in rows {
        let line: Vec<String> = row.iter().zip(&widths).map(|(cell, width)| format!("{cell:<width$}")).collect();
        *out += &format!("{margin}{}\n", line.join("  ").trim_end());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_result_is_laid_out_for_people() {
        let value = json!({
            "time": 1.5, "volts": { "+3V3": 3.3, "/SDA": null }, "good": true, "findings": [
                { "severity": "error", "message": "U3 has no supply", "since": 0.25, "explains": 2, "evidence": { "+3V3": "0.10 V" } }, { "severity": "info", "message": "small", "since": 0.0 },
            ],
            "pins": [{ "pin": "1", "net": "GND" }, { "pin": "12", "net": null, "name": "EN" }], "notes": null, "text": "a\nb\n",
        });
        let wanted = [
            "good  yes",
            "time  1.5",
            "findings",
            "  error    U3 has no supply (since 0.250 s); explains 2 more",
            "             +3V3: 0.10 V",
            "  note     small",
            "pins",
            "  net  pin  name",
            "  GND  1",
            "  -    12   EN",
            "text",
            "  a",
            "  b",
            "volts",
            "  +3V3  3.3",
        ];
        assert_eq!(render(&value).lines().collect::<Vec<_>>(), wanted);
        assert_eq!(render(&json!({ "findings": [] })), "findings  none\n");
        assert_eq!(render(&json!({ "library_lacks": { "missing": [], "roughly": [] } })), "library lacks  none\n");
        // commands can be copied as they are
        let steps = json!({ "steps": [{ "why": "a rule", "command": "tee x << END\n  a\nEND" }, { "why": "a driver", "command": "modprobe y" }] });
        assert_eq!(render(&steps), "steps\n  a rule\ntee x << END\n  a\nEND\n\n  modprobe y\n  a driver\n");
    }
}
