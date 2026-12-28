//! What can go into one connector, and which contacts would meet: those that are called alike.
use crate::world::{SUPPLIES, World};
use library::{Library, models, pattern};
use serde_json::{Map, Value, json};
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

/// What an adapter or a supply on a bench is called: the first in the list, because most connectors without a plug of their own are for one.
const SUPPLY: &str = "Supply";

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

/// Something that can be plugged in: a model, or a part of the library by the name of its entry.
struct Thing {
    contacts: Vec<String>,
    /// What else they are called.
    functions: BTreeMap<String, Vec<String>>,
    /// Figures that somebody chooses when he plugs it in.
    figures: Map<String, Value>,
    gives_power: bool,
}
impl Thing {
    fn new(library: &Library, model: &str) -> Result<Self, String> {
        let own = models::need(model).is_err().then(|| library.part(model)).flatten();
        let name = own.as_ref().map_or(model, |(_, rule, _)| rule.model.as_str());
        let row = models::need(name).map_err(|why| format!("{why}; `plugs` lists what there is"))?;
        let entry = own.as_ref().map(|(entry, ..)| *entry);
        let functions = entry.or_else(|| library.of_model(name)).map(|entry| entry.functions.clone()).unwrap_or_default();
        // a chip on a board of its own has only the contacts that have a name there
        let contacts = match entry {
            Some(entry) if !entry.functions.is_empty() => {
                row.roles.iter().filter(|role| entry.functions.contains_key(**role)).map(|role| (*role).to_owned()).collect()
            }
            _ => row.roles.iter().map(|role| (*role).to_owned()).collect(),
        };
        let gives_power = SUPPLIES.contains(&name) && !row.supplies.is_empty();
        let mut figures = library.of_model(name).filter(|_| gives_power).map(library::Entry::defaults).unwrap_or_default();
        figures.retain(|name, _| ["volts", "amps_max"].contains(&name.as_str()));
        Ok(Self { contacts, functions, figures, gives_power })
    }
    /// How well a contact and a name of a pin or net go together: 2 for the same word, 1 for one that means the same.
    fn likeness(&self, contact: &str, name: &str) -> u8 {
        let is_own = |names: &Vec<String>| {
            let is = |word: &str| names.iter().any(|own| pattern::matches(own, word).is_some());
            is(name.trim_start_matches('/')) || name.split(['/', '_', '-']).any(|word| !word.is_empty() && is(word))
        };
        likeness(contact, name).max(u8::from(self.functions.get(contact).is_some_and(is_own)))
    }
}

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
fn meet<'a>(thing: &Thing, pins: &'a [Pin]) -> Vec<Option<&'a Pin>> {
    let contacts = &thing.contacts;
    let mut found: Vec<Option<&Pin>> = vec![None; contacts.len()];
    let mut is_taken = vec![false; pins.len()];
    for wanted in [2, 1] {
        for (contact, place) in contacts.iter().zip(&mut found).filter(|(_, place)| place.is_none()) {
            let likes = |pin: &Pin| thing.likeness(contact, &pin.name).max(thing.likeness(contact, &pin.net));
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
    let thing = Thing::new(&world.loaded.library, model)?;
    let found = meet(&thing, &pins);
    let met = thing.contacts.iter().zip(found);
    let wires: BTreeMap<String, Vec<String>> =
        met.filter_map(|(contact, pin)| Some((contact.clone(), vec![pin?.place.clone()]))).collect();
    if wires.is_empty() {
        return Err(format!(
            "no pin of {part} is called like a contact of {model}, which are {}: say `wires`",
            thing.contacts.join(", ")
        ));
    }
    Ok(wires)
}

/// The pins of a connector and what there is to plug in; with a model, which of its contacts would meet which pin.
pub fn at(world: &World, part: &str, model: Option<&str>) -> Result<Value, String> {
    let (part, pins) = pins_of(world, part)?;
    // what most connectors are for comes first
    let library = &world.loaded.library;
    let mut things: Vec<(u8, &str, &str)> = library
        .heads()
        .filter(|entry| entry.problem.is_none())
        .filter_map(|entry| match (entry.category.as_str(), entry.model.as_str()) {
            ("modules", SUPPLY) => Some((0, entry.name.as_str(), SUPPLY)),
            // one that is recognised on a schematic is soldered on, and may be a board with parts and a program of its own
            ("modules", model) if entry.when.is_empty() => {
                Some((if SUPPLIES.contains(&model) { 1 } else { 3 }, entry.name.as_str(), model))
            }
            // displays that are sold on a board of their own go by the name of their entry
            ("displays", model) if entry.name != model => Some((2, entry.name.as_str(), entry.id.as_str())),
            _ => None,
        })
        .collect();
    things.sort_unstable();
    let shown: Vec<Value> = pins.iter().map(|pin| json!({ "pin": pin.place, "name": pin.name, "net": pin.net })).collect();
    let mut result = json!({
        "at": part, "pins": shown, "things": things.iter().map(|(_, is, model)| json!({ "model": model, "is": is })).collect::<Vec<_>>(),
    });
    if let Some(model) = model {
        let thing = Thing::new(&world.loaded.library, model)?;
        let met = thing.contacts.iter().zip(meet(&thing, &pins));
        result["model"] = json!(model);
        result["contacts"] = met.map(|(contact, pin)| json!({ "contact": contact, "pin": pin.map(|pin| &pin.place) })).collect();
        result["gives_power"] = json!(thing.gives_power);
        result["figures"] = json!(thing.figures);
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
            let functions = BTreeMap::from([("INT".to_owned(), vec!["ALERT*".to_owned()])]);
            let contacts = contacts.iter().map(|name| (*name).to_owned()).collect();
            let thing = Thing { contacts, functions, figures: Map::new(), gives_power: false };
            meet(&thing, &pins).into_iter().map(|pin| pin.map(|pin| pin.place.clone())).collect()
        };
        let some = |pin: &str| Some(pin.to_owned());
        assert_eq!(met(&["VCC", "GND", "SCL", "SDA", "INT"]), [some("J1.2"), some("J1.1"), some("J1.3"), some("J1.4"), None]);
        assert_eq!(met(&["NEG", "POS"]), [some("J1.1"), some("J1.2")]);
        assert_eq!(met(&["INT"]), [None]);
        assert_eq!(met(&["SCK", "SCL"]), [None, some("J1.3")], "the very name comes first, and a pin is used once");
    }
}
