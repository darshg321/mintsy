//! What somebody plugs in: a model by its name, or a part of the library by the name of its entry or its part number.
use crate::harness::Plug;
use anyhow::{Result, bail};
use library::{Library, Model, models, pattern};

/// Finds the part in the library, gives the plug its model and figures, and its contacts the names that the model knows.
pub fn resolve(library: &Library, plug: &mut Plug) -> Result<()> {
    let is_model = models::known(&plug.model).is_some() || loader::promised(&plug.model) || models::need(&plug.model).is_ok();
    if !is_model {
        let Some((found, rule, captures)) = library.part(&plug.model) else {
            bail!(
                "'{}' is nothing that can be plugged in: neither a module nor a part of the library; `plugs` lists what there is",
                plug.model
            );
        };
        let name = std::mem::replace(&mut plug.model, rule.model.clone());
        if plug.value.is_empty() {
            plug.value.clone_from(if found.id == name.to_lowercase() { &found.name } else { &name });
        }
        for (key, value) in library.params(&rule, &captures) {
            plug.params.entry(key).or_insert(value);
        }
    }
    let model = match models::need(&plug.model) {
        // also a button, a LED or a resistor that somebody holds to a header with wires
        Ok(model) => model,
        // there is one that cannot be used: that is a finding, and the board runs without it
        Err(_) if loader::promised(&plug.model) => return Ok(()),
        Err(why) => bail!("'{}' cannot be plugged in: {why}", plug.model),
    };
    if model.processor {
        bail!("{} cannot be plugged in: it runs a program, and only chips on the board can do that", model.name);
    }
    if model.name == "Module" {
        bail!(
            "{} cannot be plugged in: it is a board with parts of its own, and those are only simulated where they are soldered on",
            plug.value
        );
    }
    for contact in plug.wires.keys().cloned().collect::<Vec<_>>() {
        if model.roles.is_empty() || model.roles.contains(&contact.as_str()) {
            continue;
        }
        let Some(role) = role_of(library, model, &contact).filter(|role| !plug.wires.contains_key(role)) else {
            bail!("{} has no wire {contact}. It has: {}", model.name, model.roles.join(", "));
        };
        let ends = plug.wires.remove(&contact).unwrap_or_default();
        plug.wires.insert(role, ends);
    }
    Ok(())
}

/// "VCC" on a module whose model calls it VDD.
fn role_of(library: &Library, model: &Model, contact: &str) -> Option<String> {
    let functions = &library.of_model(model.name)?.functions;
    let is_called = |names: &Vec<String>| names.iter().any(|name| pattern::matches(name, contact).is_some());
    functions.iter().find(|(role, names)| model.roles.contains(&role.as_str()) && is_called(names)).map(|(role, _)| role.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolved(model: &str, contacts: &[&str]) -> Result<Plug> {
        linked::register();
        let wires = contacts.iter().map(|contact| ((*contact).to_owned(), vec!["J1.1".to_owned()])).collect();
        let mut plug = Plug { model: model.into(), wires, ..Plug::default() };
        resolve(Library::built_in().unwrap(), &mut plug).map(|()| plug)
    }
    fn refused(model: &str, contacts: &[&str]) -> String {
        format!("{:#}", resolved(model, contacts).unwrap_err())
    }

    /// A display board has four pins, and people call them as it is printed on it.
    #[test]
    fn a_part_of_the_library_can_be_plugged_in_by_its_name() {
        let module = resolved("oled-module", &["GND", "VCC", "SCL", "SDA"]).unwrap();
        let contacts: Vec<&str> = module.wires.keys().map(String::as_str).collect();
        assert_eq!((module.model.as_str(), contacts), ("SSD1306", vec!["GND", "SCL", "SDA", "VDD"]));
        assert_eq!((module.params["pull_up_ohms"].as_f64(), module.params["height"].as_f64()), (Some(4700.0), Some(64.0)));
        let small = resolved("OLED-128x32", &["GND", "VDD"]).unwrap();
        assert_eq!((small.params["height"].as_f64(), small.value.as_str()), (Some(32.0), "OLED-128x32"));
        // a model goes by its own name as ever
        assert_eq!(resolved("Supply", &["POS", "NEG"]).unwrap().model, "Supply");
    }

    #[test]
    fn whatever_cannot_be_plugged_in_says_why() {
        assert!(refused("Toaster", &[]).contains("nothing that can be plugged in"));
        assert!(refused("Supply", &["GROUND"]).contains("has no wire GROUND"));
        assert!(refused("RP2040", &[]).contains("runs a program"));
        assert!(refused("raspberry-pi-pico", &[]).contains("parts of its own"));
    }
}
