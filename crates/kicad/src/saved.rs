//! Writes a harness as a board file that stands on its own: everything that other files gave to it is in there.
use crate::harness::{Harness, Physics, State};
use anyhow::Result;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::Path;
use toml::Table;

/// Where the program of a chip came from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Origin {
    /// The file it was copied from.
    pub from: String,
    pub loaded: String,
}

impl Harness {
    /// The text of a board file in `folder`. Files in that folder are named without it, those below the home folder with "~".
    /// What the user has set and broken is not in it: see `State::to_text`.
    pub fn to_text(&self, folder: &Path) -> Result<String> {
        let mut board = json!({ "name": self.name });
        for (key, path) in [("schematic", &self.schematic), ("pcb", &self.pcb)] {
            if !path.as_os_str().is_empty() {
                board[key] = json!(short(path, folder));
            }
        }
        if let Some(variant) = &self.variant {
            board["variant"] = json!(variant);
        }
        if self.physics != Physics::default() {
            board["physics"] = json!(self.physics);
        }
        if let Some(firmware) = &self.firmware {
            board["firmware"] = json!(short(firmware, folder));
        }
        if !self.is_written {
            board["fitting"] = json!(true);
        }
        let programs = self.programs.values().map(|program| {
            let mut own = json!({ "file": short(&program.file, folder) });
            for (key, part) in
                [("into", &program.into), ("over", &program.over), ("build", &self.builds.get(&program.processor).cloned())]
            {
                if let Some(part) = part {
                    own[key] = json!(part);
                }
            }
            if program.offset > 0 {
                own["offset"] = json!(program.offset);
            }
            if !program.pins.is_empty() {
                own["pins"] = json!(program.pins);
            }
            if let Some(origin) = self.origins.get(&program.processor) {
                let from = Path::new(&origin.from);
                let from = if from.is_absolute() { short(from, folder) } else { origin.from.clone() };
                (own["from"], own["loaded"]) = (json!(from), json!(origin.loaded));
            }
            (program.processor.clone(), own)
        });
        let plugs = self.plugs.iter().map(|(name, plug)| {
            let wires: Map<String, Value> = plug
                .wires
                .iter()
                .map(|(role, ends)| (role.clone(), if let [end] = &ends[..] { json!(end) } else { json!(ends) }))
                .collect();
            let mut own = json!({ "model": plug.model, "value": plug.value, "wires": wires });
            if !plug.params.is_empty() {
                own["params"] = json!(plug.params);
            }
            (name.clone(), own)
        });
        let parts = self.overrides.iter().map(|(part, change)| {
            let mut own = Map::new();
            let mut put = |key: &str, value: Value| _ = own.insert(key.to_owned(), value);
            change.model.iter().for_each(|model| put("model", json!(model)));
            change.value.iter().for_each(|value| put("value", json!(value)));
            change.fitted.iter().for_each(|fitted| put("fitted", json!(fitted)));
            if !change.params.is_empty() {
                put("params", json!(change.params));
            }
            if !change.pins.is_empty() {
                put("pins", json!(change.pins));
            }
            (part.clone(), Value::from(own))
        });
        let mut text = String::new();
        if let Some(from) = &self.from {
            text += &toml::to_string(&json!({ "project": { "from": short(from, folder), "made": self.made } }))?;
            text.push('\n');
        }
        text += &toml::to_string(&json!({ "board": board }))?;
        for (name, entries) in [
            ("program", programs.collect::<BTreeMap<_, _>>()),
            ("plugs", plugs.collect::<BTreeMap<_, _>>()),
            ("parts", parts.collect::<BTreeMap<_, _>>()),
        ] {
            for (entry, own) in entries {
                text.push('\n');
                text += &section(name, &entry, &own)?;
            }
        }
        Ok(text)
    }
}

/// `[plugs.BAT1]` with short tables on one line, as somebody would write it.
fn section(name: &str, entry: &str, own: &Value) -> Result<String> {
    let bare = |key: &str| !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    let quoted = |key: &str| if bare(key) { key.to_owned() } else { toml::Value::from(key).to_string() };
    let mut text = format!("[{name}.{}]\n", quoted(entry));
    for (key, value) in Table::try_from(own)? {
        text += &format!("{} = {value}\n", quoted(&key));
    }
    Ok(text)
}

impl State {
    pub fn from_text(text: &str) -> Result<Self> {
        Ok(toml::from_str(text)?)
    }
    pub fn to_text(&self) -> Result<String> {
        Ok(toml::to_string(self)?)
    }
}

/// With "~" for the home folder, so that the file also works for somebody with another name.
pub(crate) fn short(path: &Path, folder: &Path) -> String {
    if let Ok(inside) = path.strip_prefix(folder) {
        return inside.display().to_string();
    }
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let below_home =
        std::env::home_dir().and_then(|home| path.strip_prefix(home).ok().map(|rest| format!("~/{}", rest.display())));
    below_home.unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_board_file_says_the_same() {
        let folder = std::env::temp_dir().join(format!("boardsim-flat-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("p")).unwrap();
        std::fs::write(
            folder.join("base.toml"),
            "[board]\nname = \"x\"\nschematic = \"kicad/x.kicad_sch\"\nvariant = \"Cheap\"\nfaults = [\"cut U9.1\"]\n\
             [parts.\"C1 C2\"]\nparams = { volts_max = 6.3 }\n[parts.X3]\nmodel = \"Crystal\"\npins = { 1 = \"A\" }\nfitted = true\n\
             [plugs.BAT1]\nmodel = \"Battery\"\nvalue = \"two cells\"\nparams = { volts = 8 }\n\
             wires = { POS = [\"J1.2\", \"Net-(A \\\"b\\\")\"], NEG = \"J1.1\" }\n[set.BAT1]\nvolts = 4\n",
        )
        .unwrap();
        std::fs::write(
            folder.join("top.toml"),
            "[board]\nextends = \"base.toml\"\n[program.U2]\nfile = \"p/a.bin\"\nover = \"U6\"\nbuild = \"make\"\n\
             from = \"~/a.bin\"\nloaded = \"2026-12-28 01:15\"\npins = { cs = \"ADBUS3\" }\n",
        )
        .unwrap();
        let first = Harness::load(&folder.join("top.toml")).unwrap();
        let project = folder.join("p");
        let mut flat = first.clone();
        (flat.from, flat.made) = (Some(folder.join("top.toml")), "2026-12-28".into());
        let text = flat.to_text(&project).unwrap();
        assert!(text.contains("file = \"a.bin\"") && text.contains("[plugs.BAT1]") && !text.contains("cut U9.1"), "{text}");
        std::fs::write(project.join("board.toml"), &text).unwrap();

        let mut again = Harness::load(&project.join("board.toml")).unwrap();
        assert_eq!((again.from.take(), again.made.as_str()), (Some(folder.join("top.toml")), "2026-12-28"));
        // what was set and broken goes another way
        again.state = State::from_text(&first.state.to_text().unwrap()).unwrap();
        (again.folder, again.made) = (first.folder.clone(), first.made.clone());
        assert_eq!(format!("{again:?}"), format!("{first:?}"));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
