//! Which figures a model takes. A misspelt one would be ignored without a word, and the board would run with another figure than the
//! one that somebody has asked for.
use library::{Library, models};
use serde_json::{Map, Value};
use std::collections::BTreeSet;

/// Those that the models without a crate of their own read, and that a board gives any part.
const BUILT_IN: &[(&str, &[&str])] = &[
    ("Supply", &["volts", "amps_max"]),
    ("Battery", &["volts", "amps_max", "ohms"]),
    ("LiPo", &["amps_max", "capacity_mah", "level", "ohms", "protected", "speed", "temperature_c", "cells", "volts"]),
    ("UsbHost", &["volts", "amps_max"]),
    ("Switch", &["bounce", "closed", "latching", "position"]),
    ("Led", &["amps_max", "color", "ohms", "vf"]),
    ("Resistor", &["ohms", "watts"]),
];
/// The engine reads these for every part.
const OF_ANY: [&str; 13] = [
    "address",
    "cable_m",
    "connected",
    "i2c_max_hz",
    "max_hz",
    "part_number",
    "pin_nh",
    "pin_pf",
    "rise_ns",
    "seed",
    "source_nh",
    "spi_max_hz",
    "volts_max",
];

/// `"address"` in the source of a model, which may be the name of a figure. What stands before a colon is something that it says about
/// itself.
fn words(text: &str) -> impl Iterator<Item = &str> {
    let is_name = |word: &str| {
        let is_letter = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_';
        word.len() > 1 && word.starts_with(|c: char| c.is_ascii_lowercase()) && word.bytes().all(is_letter)
    };
    let mut pieces = text.split('"').skip(1).peekable();
    std::iter::from_fn(move || {
        loop {
            let word = pieces.next()?;
            let is_said = pieces.peek().is_some_and(|after| after.trim_start().starts_with(':'));
            pieces.next();
            if is_name(word) && !is_said {
                return Some(word);
            }
        }
    })
}
fn sources_of(model: &str) -> Vec<String> {
    let Some(source) = loader::all_sources().into_iter().find(|source| source.models.iter().any(|own| own == model)) else {
        return Vec::new();
    };
    let mut folders = source.with_what_it_uses();
    folders.push(source.folder);
    let files = folders.into_iter().filter_map(|folder| host::fs::read_dir(folder.join("src")).ok());
    let files = files.flat_map(|files| files.filter_map(Result::ok).map(|file| file.path()));
    files.filter_map(|file| host::fs::read_to_string(file).ok()).collect()
}

/// `Err` names the figures that there are, when one of these is none of them.
pub fn check(library: &Library, model: &str, given: &Map<String, Value>) -> Result<(), String> {
    if given.is_empty() {
        return Ok(());
    }
    let part = library.part(model);
    let entry = part.as_ref().map(|(entry, ..)| *entry).or_else(|| library.of_model(model));
    let name =
        part.as_ref().map_or_else(|| entry.map_or(model, |entry| entry.model.as_str()), |(_, rule, _)| rule.model.as_str());
    let mut known: BTreeSet<String> = entry.map(|entry| entry.defaults().keys().cloned().collect()).unwrap_or_default();
    known.extend(models::known(name).into_iter().flat_map(|row| row.needs).map(|need| (*need).to_owned()));
    let built_in = BUILT_IN.iter().find(|(own, _)| *own == name).map(|(_, names)| *names);
    known.extend(built_in.into_iter().flatten().map(|name| (*name).to_owned()));
    let sources = sources_of(name);
    if built_in.is_none() && sources.is_empty() {
        return Ok(()); // nobody knows what it reads
    }
    let is_read = |wanted: &str| sources.iter().any(|text| words(text).any(|word| word == wanted));
    let strange: Vec<&str> = given
        .keys()
        .map(String::as_str)
        .filter(|name| !known.contains(*name) && !OF_ANY.contains(name) && !is_read(name))
        .collect();
    if strange.is_empty() {
        return Ok(());
    }
    let there_is =
        if known.is_empty() { "none that it names".to_owned() } else { known.into_iter().collect::<Vec<_>>().join(", ") };
    Err(format!("{model} has no figure {}; there is {there_is}", strange.join(", ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::Path;

    #[test]
    fn a_misspelt_figure_is_refused() {
        let library = Library::built_in().unwrap();
        let given = |value: Value| value.as_object().cloned().unwrap();
        assert_eq!(check(library, "Supply", &given(json!({ "volts": 5 }))), Ok(()));
        assert_eq!(
            check(library, "Supply", &given(json!({ "volt": 5 }))).unwrap_err(),
            "Supply has no figure volt; there is amps_max, volts"
        );
        let refused = check(library, "sht4x", &given(json!({ "amps": 1 }))).unwrap_err();
        assert!(refused.contains("no figure amps") && refused.contains("supply"), "{refused}");
    }

    /// The table has what these models read.
    #[test]
    fn the_table_is_complete() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../parts/src");
        for (model, file) in
            [("Supply", "supply.rs"), ("Battery", "battery.rs"), ("LiPo", "power/lipo.rs"), ("Switch", "switch.rs")]
        {
            let text = std::fs::read_to_string(root.join(file)).unwrap();
            let names = BUILT_IN.iter().find(|(own, _)| *own == model).unwrap().1;
            for read in ["param_f64(\"", "param_str(\"", "params.get(\""] {
                for name in text.split(read).skip(1).filter_map(|rest| rest.split('"').next()) {
                    assert!(names.contains(&name), "{model} reads {name}");
                }
            }
        }
    }
}
