//! Writes a board file that brings a running board back: what was plugged in, programmed, set and broken since it was loaded.
use crate::Changes;
use crate::find::{Found, find};
use crate::harness::{Harness, State};
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use toml::Table;

/// The first line of files that are written again without asking, because nobody has written into them by hand.
const MARK: &str = "# Written by `boardsim save`. Saving to this file again replaces it.";

/// What a board file says about the state of its board, for whoever runs it.
pub fn state(path: &Path) -> Result<State> {
    Ok(Harness::load(path)?.state)
}

/// Writes `file` for a board that was loaded from `from`. The new file starts from the old one and holds the differences.
/// `state` is all of what the user has set, `changes` what is different from the old file. Returns the full path.
pub fn save(file: &Path, from: &Path, name: &str, changes: &Changes, state: &State) -> Result<PathBuf> {
    let file = std::path::absolute(if file.is_dir() { file.join("board.toml") } else { file.to_owned() })?;
    if file.extension().is_none_or(|extension| extension != "toml") {
        bail!("{} has to end in .toml, or be a folder", file.display());
    }
    let from = match find(from)? {
        Found::Harness(path) => path,
        Found::Project { schematic, pcb, .. } => [schematic, pcb].into_iter().find(|path| path.is_file()).unwrap_or_default(),
    };
    let old = std::fs::read_to_string(&file).ok();
    if old.as_ref().is_some_and(|text| !text.starts_with(MARK)) {
        bail!("{} was written by somebody: save under another name", file.display());
    }
    let is_same = file.canonicalize().ok().is_some_and(|file| from.canonicalize().is_ok_and(|from| from == file));
    let mut table: Table = match old.filter(|_| is_same) {
        Some(text) => toml::from_str(&text)?,
        None => as_table(&json!({ "board": { "extends": short(&from) } }))?,
    };

    let programs = changes.programs.iter().map(|program| {
        let mut own = json!({ "file": short(&program.file) });
        for (key, part) in [("into", &program.into), ("over", &program.over)] {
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
        (program.processor.clone(), own)
    });
    replace(&mut table, "program", programs)?;
    let plugs = changes.plugs.iter().filter_map(|(name, plug)| Some((name.clone(), plug.as_ref()?)));
    let plugs = plugs.map(|(name, plug)| {
        let mut own = json!({ "model": plug.model, "wires": plug.wires });
        if !plug.value.is_empty() {
            own["value"] = json!(plug.value);
        }
        if !plug.params.is_empty() {
            own["params"] = json!(plug.params);
        }
        (name, own)
    });
    replace(&mut table, "plugs", plugs)?;
    replace(&mut table, "set", state.settings.iter().map(|(part, own)| (part.clone(), json!(own))))?;
    let mut board = json!({ "name": name, "faults": state.faults, "plugged": state.plugged });
    if let Some(physics) = changes.physics {
        board["physics"] = json!(physics);
    }
    let start = table.entry("board").or_insert_with(|| Table::new().into());
    if let Some(start) = start.as_table_mut() {
        start.extend(as_table(&board)?);
    }

    let text = format!("{MARK}\n\n{}", toml::to_string(&table)?);
    // a file that cannot be read again is not worth replacing anything with
    if let Err(error) = toml::from_str::<Table>(&text) {
        bail!("this board cannot be written as a file: {error}");
    }
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(&file, text)?;
    Ok(file)
}

fn as_table(value: &Value) -> Result<Table> {
    Ok(Table::try_from(value)?)
}

/// Puts entries into `[name.ENTRY]`, in the place of those that were there.
fn replace(table: &mut Table, name: &str, entries: impl Iterator<Item = (String, Value)>) -> Result<()> {
    for (entry, own) in entries {
        let group = table.entry(name).or_insert_with(|| Table::new().into());
        if let Some(group) = group.as_table_mut() {
            group.insert(entry, as_table(&own)?.into());
        }
    }
    Ok(())
}

/// With "~" for the home folder, as people write it, so that the file also works for somebody with another name.
fn short(path: &Path) -> String {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_owned());
    let below_home =
        std::env::home_dir().and_then(|home| path.strip_prefix(home).ok().map(|rest| format!("~/{}", rest.display())));
    below_home.unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use board::Program;
    use std::collections::BTreeMap;

    #[test]
    fn what_was_saved_comes_back() {
        let folder = std::env::temp_dir().join(format!("boardsim-save-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let old = folder.join("board.toml");
        let text = "# mine\n[board]\nname = \"x\"\nschematic = \"x.kicad_sch\"\nfaults = [\"cut U9.1\"]\n\
                    [plugs.BAT1]\nmodel = \"Battery\"\nwires = { POS = \"J1.1\" }\n[set.BAT1]\nvolts = 4\n";
        std::fs::write(&old, text).unwrap();
        assert_eq!(state(&old).unwrap().faults, ["cut U9.1"]);

        let plug = |model: &str, pad: &str| crate::Plug {
            model: model.into(),
            wires: BTreeMap::from([("1".to_owned(), vec![pad.to_owned()])]),
            ..crate::Plug::default()
        };
        let mut changes = Changes {
            programs: vec![Program {
                processor: "U1".into(),
                file: folder.join("a.bin"),
                into: Some("U4".into()),
                ..Program::default()
            }],
            plugs: BTreeMap::from([("BTN1".to_owned(), Some(plug("Switch", "J7.1")))]),
            ..Changes::default()
        };
        let mut now = State {
            faults: vec!["swap U2.1 U2.2".into()],
            settings: BTreeMap::from([("U3".to_owned(), json!({ "accel_g": [0.0, 1.0, 0.5] }).as_object().unwrap().clone())]),
            plugged: BTreeMap::from([("BAT1".to_owned(), false)]),
        };
        // the old file has words of its owner in it
        assert!(save(&old, &old, "x", &changes, &now).unwrap_err().to_string().contains("another name"));
        assert_eq!(std::fs::read_to_string(&old).unwrap(), text);

        let new = save(&folder.join("new.toml"), &old, "y", &changes, &now).unwrap();
        let back = Harness::load(&new).unwrap();
        assert_eq!((back.name.as_str(), back.schematic.clone()), ("y", folder.join("x.kicad_sch")));
        assert_eq!((back.programs["U1"].file.clone(), back.programs["U1"].into.as_deref()), (folder.join("a.bin"), Some("U4")));
        assert_eq!((back.plugs["BTN1"].wires["1"][0].as_str(), back.plugs["BAT1"].model.as_str()), ("J7.1", "Battery"));
        now.settings.insert("BAT1".into(), json!({ "volts": 4 }).as_object().unwrap().clone());
        assert_eq!(back.state, now, "with what the old file had set");

        // and once more to the same file, with one more thing
        changes = Changes { plugs: BTreeMap::from([("BTN2".to_owned(), Some(plug("Switch", "J7.2")))]), ..Changes::default() };
        now.plugged.clear();
        save(&new, &new, "y", &changes, &now).unwrap();
        let back = Harness::load(&new).unwrap();
        assert!(["BTN1", "BTN2", "BAT1"].iter().all(|plug| back.plugs.contains_key(*plug)));
        assert_eq!(back.state, now);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
