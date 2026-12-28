//! A new crate for a model with code of its own: a small example that works, with a test, to be changed into the real thing.
use crate::new::id_of;
use std::path::{Path, PathBuf};

const CARGO: &str = include_str!("../templates/Cargo.toml.txt");
const I2C: [&str; 2] = [include_str!("../templates/i2c.rs.txt"), include_str!("../templates/i2c_test.rs.txt")];
const PLAIN: [&str; 2] = [include_str!("../templates/plain.rs.txt"), include_str!("../templates/plain_test.rs.txt")];

fn is_i2c(roles: &[String]) -> bool {
    let has = |role: &str| roles.iter().any(|own| own == role);
    roles.is_empty() || ["VDD", "GND", "SCL", "SDA"].iter().all(|role| has(role))
}
/// The figures that the example for a part with these pins needs in its entry.
pub fn example_needs(roles: &[String]) -> &'static [&'static str] {
    const FOR_I2C: &[&str] =
        &["supply", "supply_max", "signal_headroom", "input_levels", "i2c_addresses", "start_up_us", "chip_id", "step_c"];
    if is_i2c(roles) { FOR_I2C } else { &FOR_I2C[..2] }
}

/// `roles`: the names of its pins, none if they are not known yet. `into`: the library folder. Returns the folder of the crate.
pub fn write(model: &str, roles: &[String], into: &Path) -> Result<PathBuf, String> {
    let is_name =
        model.starts_with(|c: char| c.is_ascii_alphabetic()) && model.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !is_name {
        return Err(format!("a model is called by a letter and then letters, digits and _, not {model:?}"));
    }
    let name = id_of(model).replace('-', "_");
    let folder = into.join("models").join(&name);
    if folder.exists() {
        return Err(format!("{} is there already", folder.display()));
    }
    let find = |names: &[&str]| roles.iter().find(|role| names.contains(&role.as_str())).cloned();
    let supply = find(&["VDD", "VCC", "V+", "VIN", "VS", "VBAT", "AVDD", "3V3", "IN"]).unwrap_or_else(|| "VDD".to_owned());
    let ground = find(&["GND", "VSS", "V-", "AGND", "PGND"]).unwrap_or_else(|| "GND".to_owned());
    let is_i2c = is_i2c(roles);
    let mut all: Vec<&str> = roles.iter().map(String::as_str).collect();
    let must: &[&str] = if is_i2c { &["VDD", "GND", "SCL", "SDA"] } else { &[&supply, &ground] };
    for role in must {
        if !all.contains(role) {
            all.push(role);
        }
    }
    let list = all.iter().map(|role| format!("{role:?}")).collect::<Vec<_>>().join(", ");
    let fill = |text: &str| {
        text.replace("@CRATE@", &name)
            .replace("@MODEL@", model)
            .replace("@ROW@", &name.to_ascii_uppercase())
            .replace("@ROLES@", &list)
            .replace("@SUPPLY@", &supply)
            .replace("@GROUND@", &ground)
    };
    let [source, test] = if is_i2c { I2C } else { PLAIN };
    for (file, text) in [("Cargo.toml", CARGO), ("src/lib.rs", source), ("tests/chip.rs", test)] {
        let file = folder.join(file);
        let failed = |error: std::io::Error| format!("cannot write {}: {error}", file.display());
        std::fs::create_dir_all(file.parent().unwrap_or(&folder)).map_err(failed)?;
        std::fs::write(&file, fill(text)).map_err(failed)?;
    }
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_examples_ask_for_what_is_promised() {
        for (roles, text) in [(vec![], I2C[0]), (vec!["VCC".to_owned(), "GND".to_owned(), "OUT".to_owned()], PLAIN[0])] {
            let needs = text.split("needs: &[").nth(1).and_then(|rest| rest.split(']').next()).unwrap_or_default();
            let needs: Vec<&str> = needs.split('"').skip(1).step_by(2).collect();
            assert_eq!(needs, example_needs(&roles));
        }
    }
}
