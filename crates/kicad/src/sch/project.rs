//! The `.kicad_pro` file: what the schematic takes from its project.
use super::bus::Aliases;
use anyhow::{Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Default)]
pub struct Project {
    pub name: String,
    pub variables: BTreeMap<String, String>,
    pub aliases: Aliases,
    /// Pages side by side at the top, since `KiCad` 10.
    pub tops: Vec<Top>,
    /// Names of design variants.
    pub variants: Vec<String>,
    /// Between a reference and its unit: "U1.A".
    pub unit_separator: Option<char>,
    /// "A" or "1".
    pub first_unit: Option<char>,
    /// Settings of the schematic, with those of its looks, and of its nets.
    pub schematic: Value,
    pub nets: Value,
}

#[derive(Debug, Default)]
pub struct Top {
    pub uuid: String,
    pub name: String,
    pub file: String,
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

impl Project {
    /// The project of a schematic. One without a file has nothing to say.
    pub fn of(schematic: &Path) -> Result<Self> {
        let path = schematic.with_extension("kicad_pro");
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if !host::fs::is_file(&path) {
            return Ok(Self { name, ..Self::default() });
        }
        let text = host::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        let project = Self::parse(&text).with_context(|| format!("cannot understand {}", path.display()))?;
        Ok(Self { name, ..project })
    }

    fn parse(json: &str) -> Result<Self> {
        let file: Value = serde_json::from_str(json)?;
        let schematic = &file["schematic"];
        let object = |value: &Value| value.as_object().cloned().unwrap_or_default();
        let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
        let letter = |name: &str| schematic[name].as_u64().and_then(|code| char::from_u32(code as u32)).filter(|c| *c != '\0');
        let top = |top: Value| Top {
            uuid: text(&top["uuid"]).to_ascii_lowercase(),
            name: text(&top["name"]),
            file: text(&top["filename"]),
        };
        let members = |value: Value| list(&value).iter().map(text).collect();
        Ok(Self {
            name: String::new(),
            variables: object(&file["text_variables"]).into_iter().map(|(name, value)| (name, text(&value))).collect(),
            aliases: object(&schematic["bus_aliases"]).into_iter().map(|(name, value)| (name, members(value))).collect(),
            tops: list(&schematic["top_level_sheets"]).into_iter().map(top).collect(),
            variants: list(&schematic["variants"]).iter().map(|variant| text(&variant["name"])).collect(),
            unit_separator: letter("subpart_id_separator"),
            first_unit: letter("subpart_first_id"),
            schematic: schematic.clone(),
            nets: file["net_settings"].clone(),
        })
    }

    /// Unit 2 is "B" or "2", with a separator before it: "U1B", "U1.2".
    pub fn unit_name(&self, unit: u32) -> String {
        let first = self.first_unit.unwrap_or('A');
        let mut name = String::new();
        if first.is_ascii_digit() {
            name = unit.to_string();
        } else {
            let mut rest = unit;
            while rest > 0 {
                let place = (rest - 1) % 26;
                name.insert(0, char::from_u32(first as u32 + place).unwrap_or('?'));
                rest = (rest - place) / 26;
            }
        }
        self.unit_separator.into_iter().chain(name.chars()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_matters_and_ignores_the_rest() {
        let json = r#"{"board": 1, "text_variables": {"REV": "B"}, "schematic": {"subpart_id_separator": 46, "subpart_first_id": 49,
            "bus_aliases": {"SPI": ["SCK", "CS"]},
            "top_level_sheets": [{"uuid": "AB", "name": "One", "filename": "one.kicad_sch"}]}}"#;
        let project = Project::parse(json).unwrap();
        assert_eq!(project.variables["REV"], "B");
        assert_eq!(project.aliases["SPI"], ["SCK", "CS"]);
        assert_eq!((project.tops[0].uuid.as_str(), project.tops[0].file.as_str()), ("ab", "one.kicad_sch"));
        assert_eq!(project.unit_name(2), ".2");
        assert!(Project::parse("{} {").is_err() && Project::parse("[]").unwrap().tops.is_empty());
    }

    #[test]
    fn units_count_in_letters() {
        let names = [1, 26, 27, 52, 53].map(|unit| Project::default().unit_name(unit));
        assert_eq!(names, ["A", "Z", "AA", "AZ", "BA"]);
    }
}
