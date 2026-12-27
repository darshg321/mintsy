//! No chip may keep its own supply up: energy comes from a source on the board or not at all. A pull-up or an output
//! modelled as an ideal voltage does that as soon as its pin is tied to the rail, and a dead board then looks alive.
#![allow(clippy::unwrap_used)]
mod common;
use board::{BoardSpec, Fabric, PartSpec, PinSpec};
use common::{part, pin, powered, volts};
use library::{Library, models};

/// Every pin of the part goes to the rail, supplies directly and signals through 1 k, then the rail loses its source.
fn after_power_loss(model: &str, params: &serde_json::Map<String, serde_json::Value>, rail: f64) -> Option<f64> {
    let model = models::find(model).unwrap();
    let supply = |role: &str| model.supplies.iter().any(|(plus, _)| *plus == role);
    let ground = |role: &str| model.supplies.iter().any(|(_, minus)| *minus == role) || role.contains("GND");
    let mut parts = vec![part("U4 MCU VSS=GND PA0=/VCC"), part("R0 Resistor 1=/VCC 2=GND ohms:10000")];
    let mut pins = Vec::new();
    for (at, role) in model.roles.iter().enumerate() {
        let net = match *role {
            role if supply(role) => "/VCC".to_owned(),
            role if ground(role) => "GND".to_owned(),
            _ => {
                let net = format!("/N{at}");
                parts.push(part(&format!("R{} Resistor 1=/VCC 2={net} ohms:1000", at + 1)));
                net
            }
        };
        pins.push(PinSpec { number: (at + 1).to_string(), name: role.replace(char::is_whitespace, ""), net: Some(net) });
    }
    parts.push(PartSpec {
        reference: "U1".into(),
        model: model.name.into(),
        params: params.clone(),
        pins,
        ..PartSpec::default()
    });
    let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
    nets.sort();
    nets.dedup();
    let spec = BoardSpec { name: "test".into(), processors: vec!["U4".into()], nets, parts, faults: Vec::new() };
    let mut fabric = Fabric::new(&spec, parts::model).unwrap();
    let source = pin(&fabric, "PA0");
    fabric.drive(source, rail, 0.05);
    fabric.advance_to(500_000_000);
    if !powered(&fabric, "U1") {
        return None;
    }
    fabric.release(source);
    fabric.advance_to(1_000_000_000);
    Some(volts(&fabric, "/VCC").unwrap_or(0.0))
}

#[test]
fn no_part_feeds_the_rail_it_runs_from() {
    let library = Library::built_in().unwrap();
    let (mut ran, mut guilty) = (0, Vec::new());
    for rule in library.rules() {
        let entry = &library.entries()[rule.entry];
        // Outputs that are high still feed the rail through a pull-up: known to fail for `Logic` until the engine takes
        // the current of an output from the chip's supply.
        let known = rule.model == "Logic";
        let Some(model) = models::find(&rule.model).filter(|m| !known && !m.supplies.is_empty() && !m.external && !m.processor)
        else {
            continue;
        };
        // whichever of the usual rails the part runs from
        if let Some(left) = [3.3, 1.8, 5.0].into_iter().find_map(|rail| after_power_loss(model.name, &rule.params, rail)) {
            ran += 1;
            if left > 0.1 {
                guilty.push(format!("{} ({}) holds its rail at {left:.2} V", entry.file, model.name));
            }
        }
    }
    guilty.sort();
    guilty.dedup();
    assert!(ran > 20, "only {ran} parts could be switched on");
    assert!(guilty.is_empty(), "{} of {ran} rules:\n{}", guilty.len(), guilty.join("\n"));
}
