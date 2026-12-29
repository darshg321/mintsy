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
                // about boardsim, not about the board
                Some("info") if map.get("kind").is_some_and(|kind| kind == "library") => "limit",
                Some("info") => "note",
                Some(other) => other,
                None => "",
            };
            // what is wrong from the start needs no time
            let since = map.get("since").and_then(Value::as_f64).filter(|since| *since >= 0.001);
            let until = map.get("until").and_then(Value::as_f64);
            let since = match (since, until) {
                (Some(since), Some(until)) => format!(" (from {since:.3} s until {until:.3} s)"),
                (None, Some(until)) => format!(" (until {until:.3} s)"),
                (Some(since), None) => format!(" (since {since:.3} s)"),
                (None, None) => String::new(),
            };
            let explains = map.get("explains").and_then(Value::as_u64).filter(|count| *count > 0);
            let explains = explains.map_or_else(String::new, |count| format!("; explains {count} more"));
            *out += &format!("{margin}{severity:<8} {}{since}{explains}\n", short(&map["message"]));
            for (what, shows) in map.get("evidence").and_then(Value::as_object).into_iter().flatten() {
                *out += &format!("{margin}{:<8}   {what}: {}\n", "", short(shows));
            }
        }
        return;
    }
    if maps.iter().all(|map| map.contains_key("verdict") && map.contains_key("title")) {
        remarks(&maps, &margin, out);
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

/// Points of a review: under the word for how bad they are, each a short paragraph.
fn remarks(maps: &[&Map<String, Value>], margin: &str, out: &mut String) {
    let text = |map: &Map<String, Value>, key: &str| map.get(key).filter(|own| !own.is_null()).map_or_else(String::new, short);
    let mut before = String::new();
    for map in maps {
        let verdict = text(map, "verdict");
        if verdict != before {
            *out += &format!("{margin}{}\n", words(&verdict));
            before = verdict;
        }
        *out += &format!("{margin}  {} ({})\n", text(map, "title"), text(map, "area"));
        for own in ["reason", "improve", "where"].map(|key| text(map, key)).iter().filter(|own| !own.is_empty()) {
            for line in wrapped(own) {
                *out += &format!("{margin}      {line}\n");
            }
        }
    }
}

/// Broken between words, so that a terminal need not do it in the middle of one.
fn wrapped(text: &str) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let line = lines.last_mut().filter(|line| line.is_empty() || line.chars().count() + word.chars().count() < LINE);
        match line {
            Some(line) if line.is_empty() => line.push_str(word),
            Some(line) => {
                line.push(' ');
                line.push_str(word);
            }
            None => lines.push(word.to_owned()),
        }
    }
    lines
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
        let long = "word ".repeat(30);
        let review = json!({ "remarks": [
            { "verdict": "worth", "area": "making", "title": "A thin ring", "reason": long, "where": "J1 at 1.0, 2.0" },
            { "verdict": "not_here", "area": "signals", "title": "Corners", "reason": "Too small.", "improve": null },
        ] });
        let lines = render(&review);
        let lines: Vec<&str> = lines.lines().collect();
        assert_eq!(lines[..3], ["remarks", "  worth", "    A thin ring (making)"]);
        assert!(lines[3].starts_with("        word word") && lines[3].len() <= LINE + 8 && lines[4].starts_with("        word"));
        assert_eq!(lines[5..], ["        J1 at 1.0, 2.0", "  not here", "    Corners (signals)", "        Too small."]);
        // commands can be copied as they are
        let steps = json!({ "steps": [{ "why": "a rule", "command": "tee x << END\n  a\nEND" }, { "why": "a driver", "command": "modprobe y" }] });
        assert_eq!(render(&steps), "steps\n  a rule\ntee x << END\n  a\nEND\n\n  modprobe y\n  a driver\n");
    }
}
