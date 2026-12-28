//! A new crate for a model with code of its own: a small example that works, with a test, to be changed into the real thing.
use crate::new::id_of;
use std::path::{Path, PathBuf};

const CARGO: &str = include_str!("../templates/Cargo.toml.txt");

/// What the new crate shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Example {
    /// A chip on I2C with registers of one byte.
    Bytes,
    /// A chip on I2C with registers of 16 bits behind a pointer, and a conversion that takes time.
    Words,
    /// Any other part: it has a supply.
    Plain,
}

impl Example {
    /// Their names for `parts new`.
    pub const NAMES: &[&str] = &["bytes", "words", "plain"];

    /// The one with this name, or the one that suits a part with these pins; none are known yet if there are none.
    pub fn choose(name: Option<&str>, roles: &[String]) -> Self {
        let has = |role: &str| roles.iter().any(|own| own == role);
        match name {
            Some("bytes") => Self::Bytes,
            Some("words") => Self::Words,
            Some("plain") => Self::Plain,
            _ if roles.is_empty() || ["VDD", "GND", "SCL", "SDA"].iter().all(|role| has(role)) => Self::Bytes,
            _ => Self::Plain,
        }
    }
    /// The crate and its test.
    fn texts(self) -> [&'static str; 2] {
        match self {
            Self::Bytes => [include_str!("../templates/i2c.rs.txt"), include_str!("../templates/i2c_test.rs.txt")],
            Self::Words => [include_str!("../templates/words.rs.txt"), include_str!("../templates/words_test.rs.txt")],
            Self::Plain => [include_str!("../templates/plain.rs.txt"), include_str!("../templates/plain_test.rs.txt")],
        }
    }
    /// The figures that it needs in its entry.
    pub fn needs(self) -> Vec<&'static str> {
        let list = self.texts()[0].split("needs: &[").nth(1).and_then(|rest| rest.split(']').next()).unwrap_or_default();
        list.split('"').skip(1).step_by(2).collect()
    }
}

/// `roles`: the names of its pins, none if they are not known yet. `into`: the library folder. Returns the folder of the crate.
pub fn write(model: &str, example: Example, roles: &[String], into: &Path) -> Result<PathBuf, String> {
    let is_name =
        model.starts_with(|c: char| c.is_ascii_alphabetic()) && model.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !is_name {
        return Err(format!("a model is called by a letter and then letters, digits and _, not {model:?}"));
    }
    let name = id_of(model).replace('-', "_");
    let folder = into.join("models").join(&name);
    if host::fs::exists(&folder) {
        return Err(format!("{} is there already", folder.display()));
    }
    let find = |names: &[&str]| roles.iter().find(|role| names.contains(&role.as_str())).cloned();
    let supply = find(&["VDD", "VCC", "V+", "VIN", "VS", "VBAT", "AVDD", "3V3", "IN"]).unwrap_or_else(|| "VDD".to_owned());
    let ground = find(&["GND", "VSS", "V-", "AGND", "PGND"]).unwrap_or_else(|| "GND".to_owned());
    let is_i2c = example != Example::Plain;
    let mut all: Vec<&str> = roles.iter().map(String::as_str).collect();
    let must: &[&str] = if is_i2c { &["VDD", "GND", "SCL", "SDA"] } else { &[&supply, &ground] };
    for role in must {
        if !all.contains(role) {
            all.push(role);
        }
    }
    let is_strap = |role: &&&str| {
        let rest = ["ADDR", "ADD", "SA", "AD", "A"].iter().find_map(|start| role.strip_prefix(start));
        rest.is_some_and(|rest| rest.is_empty() && role.len() > 2 || rest.len() == 1 && rest.bytes().all(|b| b.is_ascii_digit()))
    };
    let mut straps: Vec<&str> = all.iter().filter(is_strap).copied().collect();
    straps.sort_unstable();
    let address = straps.iter().map(|role| format!("{role:?}")).collect::<Vec<_>>().join(", ");
    let grounded: String = straps.iter().map(|role| format!(", ({role:?}, \"GND\")")).collect();
    let list = all.iter().map(|role| format!("{role:?}")).collect::<Vec<_>>().join(", ");
    let fill = |text: &str| {
        text.replace("@CRATE@", &name)
            .replace("@MODEL@", model)
            .replace("@ROW@", &name.to_ascii_uppercase())
            .replace("@ROLES@", &list)
            .replace("@ADDRESS@", &address)
            .replace("@STRAPS@", &grounded)
            .replace("@SUPPLY@", &supply)
            .replace("@GROUND@", &ground)
    };
    let [source, test] = example.texts();
    for (file, text) in [("Cargo.toml", CARGO), ("src/lib.rs", source), ("tests/chip.rs", test)] {
        let file = folder.join(file);
        let failed = |error: std::io::Error| format!("cannot write {}: {error}", file.display());
        host::fs::create_dir_all(file.parent().unwrap_or(&folder)).map_err(failed)?;
        host::fs::write(&file, fill(text)).map_err(failed)?;
    }
    Ok(folder)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_example_suits_its_part() {
        let roles = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
        let sensor = roles(&["SCL", "GND", "ALERT", "ADD0", "VDD", "SDA"]);
        assert_eq!(Example::choose(None, &sensor), Example::Bytes);
        assert_eq!(Example::choose(None, &roles(&["VCC", "GND", "OUT"])), Example::Plain);
        assert_eq!(Example::choose(Some("words"), &sensor), Example::Words);
        assert_eq!(Example::Plain.needs(), ["supply", "supply_max"]);
        assert!(Example::Bytes.needs().contains(&"i2c_addresses") && Example::Words.needs().contains(&"conversion_us"));
        let folder = std::env::temp_dir().join(format!("boardsim-example-{}", std::process::id()));
        for name in Example::NAMES {
            let made = write(&format!("XY_{name}"), Example::choose(Some(name), &sensor), &sensor, &folder).unwrap();
            let source =
                ["Cargo.toml", "src/lib.rs", "tests/chip.rs"].map(|file| std::fs::read_to_string(made.join(file)).unwrap());
            assert!(source.iter().all(|text| !text.contains('@')), "{name}: nothing is left open");
            assert_eq!(source[1].contains("= &[\"ADD0\"];"), *name != "plain");
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
