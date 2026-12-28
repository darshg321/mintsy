//! What a part offers to change (`Part::settings`) can be changed, and shows in `describe` under the same name. The page
//! and the `[[set]]` tables of a board file rely on it.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Fabric, PartSpec, PinSpec, Setting, SettingKind};
use library::{Library, pattern::Captures};
use serde_json::{Value, json};

/// One part of every entry, on wires of its own.
fn parts() -> Vec<(String, PartSpec)> {
    linked::register();
    let library = Library::built_in().unwrap();
    let specs = library.rules().iter().map(|rule| {
        let roles = library::models::find(&rule.model).map_or(&[][..], |model| model.roles);
        let pins = roles.iter().enumerate().map(|(at, role)| PinSpec {
            number: (at + 1).to_string(),
            name: (*role).to_string(),
            // an NFC tag has its antenna between AC0 and AC1, and finds no phone without one
            net: Some(format!("/{}", role.replace("AC1", "AC0"))),
        });
        let spec = PartSpec {
            reference: "X1".into(),
            model: rule.model.clone(),
            params: library.params(rule, &Captures::default()),
            pins: pins.collect(),
            ..PartSpec::default()
        };
        (library.entries()[rule.entry].file.clone(), spec)
    });
    let plugs = library::models::all().filter(|model| model.external).map(|model| {
        let pins = model.roles.iter().map(|role| PinSpec {
            number: (*role).to_string(),
            name: (*role).to_string(),
            net: Some(format!("/{role}")),
        });
        let model = model.name.to_string();
        (model.clone(), PartSpec { reference: "X1".into(), model, external: true, pins: pins.collect(), ..PartSpec::default() })
    });
    specs.chain(plugs).collect()
}

fn alone(part: &PartSpec) -> Fabric {
    let nets = part.pins.iter().filter_map(|pin| pin.net.clone()).collect();
    let spec = BoardSpec { name: "alone".into(), nets, parts: vec![part.clone()], ..BoardSpec::default() };
    Fabric::new(&spec, linked::model).unwrap()
}

/// Values at both ends of what is offered, and one in between.
fn samples(setting: &Setting) -> Vec<Value> {
    match setting.kind {
        SettingKind::Switch => vec![json!(true), json!(false)],
        SettingKind::Number { min, max, step, .. } => {
            assert!(min < max && step > 0.0 && step <= max - min, "{setting:?}");
            [min, max, min + ((max - min) / step / 3.0).round() * step].map(|n| json!(n)).to_vec()
        }
        SettingKind::Vector { min, max, .. } => vec![json!([min, max, 0.0]), json!([0.0, 0.0, 1.0])],
        SettingKind::Color => vec![json!([1.0, 0.0, 0.25]), json!([1.0, 1.0, 1.0])],
        SettingKind::Text => Vec::new(),
    }
}

fn shows(setting: &Setting, shown: &Value, wanted: &Value) -> bool {
    match setting.kind {
        // a phone on the antenna is described by what it sees
        SettingKind::Switch => shown.as_bool().unwrap_or(!shown.is_null()) == *wanted,
        SettingKind::Number { step, .. } => {
            shown.as_f64().zip(wanted.as_f64()).is_some_and(|(a, b)| (a - b).abs() <= step / 2.0 + 1e-9)
        }
        _ => shown == wanted,
    }
}

#[test]
fn settings_can_be_set_and_are_described() {
    let mut seen = std::collections::BTreeSet::new();
    for (origin, part) in parts() {
        let mut fabric = alone(&part);
        for setting in fabric.settings("X1") {
            let Setting { key, name, .. } = setting;
            assert!(!name.is_empty() && name.starts_with(char::is_uppercase), "{origin}: {key} is called '{name}'");
            for value in samples(&setting) {
                fabric.set("X1", key, &value).unwrap_or_else(|why| panic!("{origin}: {key} = {value}: {why}"));
                let shown = fabric.describe()["parts"]["X1"]["state"][key].clone();
                assert!(shows(&setting, &shown, &value), "{origin}: {key} was set to {value} and shows {shown}");
            }
            seen.insert((part.model.clone(), key));
        }
    }
    assert!(seen.len() > 25, "{seen:?}");
}

/// An LED that is switched on and off again tells for how long it was lit.
#[test]
fn leds_count_the_time_they_are_lit() {
    let part = |reference: &str, model: &str, pins: [(&str, &str); 2]| PartSpec {
        reference: reference.into(),
        model: model.into(),
        pins: pins.map(|(name, net)| PinSpec { number: name.into(), name: name.into(), net: Some(net.into()) }).into(),
        ..PartSpec::default()
    };
    let mut parts = vec![
        part("B1", "Battery", [("POS", "/A"), ("NEG", "GND")]),
        part("S1", "Switch", [("1", "/A"), ("2", "/B")]),
        part("R1", "Resistor", [("1", "/B"), ("2", "/C")]),
        part("D1", "Led", [("A", "/C"), ("K", "GND")]),
    ];
    parts[0].params.insert("volts".into(), json!(5.0));
    parts[2].params.insert("ohms".into(), json!(1000.0));
    let nets = ["GND", "/A", "/B", "/C"].map(String::from).into();
    let mut fabric = Fabric::new(&BoardSpec { nets, parts, ..BoardSpec::default() }, linked::model).unwrap();
    let mut press = |at: u64, closed: bool| {
        fabric.advance_to(at);
        fabric.set("S1", "closed", &json!(closed)).unwrap();
        fabric.describe()["parts"]["D1"]["state"].clone()
    };
    assert_eq!((&press(1_000, true)["lit_since"], &press(4_000, false)["lit_ns"]), (&json!(1_000), &json!(3_000)));
    let again = press(9_000, true);
    assert_eq!((&again["lit"], &again["lit_ns"], &again["lit_since"]), (&json!(true), &json!(3_000), &json!(9_000)));
    assert_eq!(again["flashes"], 2);
}
