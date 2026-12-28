//! What can go into one connector, and which contacts would meet: those that are called alike.
use crate::world::{SUPPLIES, World};
use library::models;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Names for the same contact, on modules and on nets.
const ALIKE: &[&[&str]] = &[
    &["GND", "VSS", "NEG", "GROUND", "0V", "AGND", "MINUS"],
    &["VCC", "VDD", "VIN", "POS", "VBUS", "VBAT", "BAT", "PWR", "PLUS", "VSYS", "3V3", "5V"],
    &["SCL", "SCK", "SCLK", "CLK"],
    &["SDA"],
    &["MOSI", "SDI", "DIN", "COPI", "DI"],
    &["MISO", "SDO", "DOUT", "CIPO", "DO"],
    &["CS", "SS", "NSS", "CSN"],
    &["RST", "RES", "RESET", "NRST"],
    &["DP"],
    &["DM", "DN"],
];

/// One contact of a connector.
struct Pin {
    place: String,
    name: String,
    net: String,
}

fn pins_of(world: &World, part: &str) -> Result<(String, Vec<Pin>), String> {
    let spec = world.loaded.spec.parts.iter().find(|own| !own.external && own.reference.eq_ignore_ascii_case(part));
    let spec = spec.ok_or_else(|| format!("no connector {part} on the board; `board` with full lists its parts"))?;
    let pin = |pin: &board::PinSpec| {
        let name = if pin.name == pin.number { String::new() } else { pin.name.clone() };
        Some(Pin { place: format!("{}.{}", spec.reference, pin.number), name, net: pin.net.clone()? })
    };
    Ok((spec.reference.clone(), spec.pins.iter().filter_map(pin).collect()))
}

/// How well a contact and a name of a pin or net go together: 2 for the same word, 1 for one that means the same.
fn likeness(contact: &str, name: &str) -> u8 {
    let name = name.to_uppercase();
    let words = || name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty());
    if words().any(|word| word == contact) {
        return 2;
    }
    let Some(family) = ALIKE.iter().find(|family| family.contains(&contact)) else { return 0 };
    // "+12V" is a supply, whatever its number
    let is_supply = family.contains(&"VCC") && name.trim_start_matches('/').starts_with('+');
    u8::from(is_supply || words().any(|word| family.contains(&word)))
}

/// The pin that each contact would meet. A pin is used once.
fn meet<'a>(contacts: &[&str], pins: &'a [Pin]) -> Vec<Option<&'a Pin>> {
    let mut found: Vec<Option<&Pin>> = vec![None; contacts.len()];
    let mut is_taken = vec![false; pins.len()];
    for wanted in [2, 1] {
        for (contact, place) in contacts.iter().zip(&mut found).filter(|(_, place)| place.is_none()) {
            let likes = |pin: &Pin| likeness(contact, &pin.name).max(likeness(contact, &pin.net));
            let at = (0..pins.len()).find(|at| !is_taken[*at] && likes(&pins[*at]) == wanted);
            if let Some(at) = at {
                (is_taken[at], *place) = (true, Some(&pins[at]));
            }
        }
    }
    found
}

/// For `plug`: wires for the contacts of a model that nobody has said anything about.
pub fn wires(world: &World, part: &str, model: &str) -> Result<BTreeMap<String, Vec<String>>, String> {
    let (part, pins) = pins_of(world, part)?;
    let contacts = models::need(model)?.roles;
    let found = meet(contacts, &pins);
    let wires: BTreeMap<String, Vec<String>> =
        contacts.iter().zip(found).filter_map(|(contact, pin)| Some(((*contact).to_owned(), vec![pin?.place.clone()]))).collect();
    if wires.is_empty() {
        return Err(format!(
            "no pin of {part} is called like a contact of {model}, which are {}: say `wires`",
            contacts.join(", ")
        ));
    }
    Ok(wires)
}

/// The pins of a connector and what there is to plug in; with a model, which of its contacts would meet which pin.
pub fn at(world: &World, part: &str, model: Option<&str>) -> Result<Value, String> {
    let (part, pins) = pins_of(world, part)?;
    let mut things: Vec<(bool, &str, &str)> = world
        .loaded
        .library
        .heads()
        .filter(|entry| entry.category == "modules" && entry.problem.is_none())
        .map(|entry| (!SUPPLIES.contains(&entry.model.as_str()), entry.name.as_str(), entry.model.as_str()))
        .collect();
    things.sort_unstable();
    let shown: Vec<Value> = pins.iter().map(|pin| json!({ "pin": pin.place, "name": pin.name, "net": pin.net })).collect();
    let mut result = json!({
        "at": part, "pins": shown, "things": things.iter().map(|(_, is, model)| json!({ "model": model, "is": is })).collect::<Vec<_>>(),
    });
    if let Some(model) = model {
        let row = models::need(model)?;
        let found = meet(row.roles, &pins);
        let contacts =
            row.roles.iter().zip(found).map(|(contact, pin)| json!({ "contact": contact, "pin": pin.map(|pin| &pin.place) }));
        result["model"] = json!(model);
        result["contacts"] = contacts.collect();
        result["gives_power"] = json!(!row.supplies.is_empty() && SUPPLIES.contains(&model));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contacts_that_are_called_alike_meet() {
        let pin = |number: u8, name: &str, net: &str| Pin { place: format!("J1.{number}"), name: name.into(), net: net.into() };
        let pins = [pin(1, "", "GND"), pin(2, "", "+3V3"), pin(3, "Pin_3", "/I2C_SCL"), pin(4, "Pin_4", "/I2C_SDA")];
        let met = |contacts: &[&str]| -> Vec<Option<String>> {
            meet(contacts, &pins).into_iter().map(|pin| pin.map(|pin| pin.place.clone())).collect()
        };
        let some = |pin: &str| Some(pin.to_owned());
        assert_eq!(met(&["VCC", "GND", "SCL", "SDA", "INT"]), [some("J1.2"), some("J1.1"), some("J1.3"), some("J1.4"), None]);
        assert_eq!(met(&["NEG", "POS"]), [some("J1.1"), some("J1.2")]);
        assert_eq!(met(&["SCK", "SCL"]), [None, some("J1.3")], "the very name comes first, and a pin is used once");
    }
}
