//! From whatever somebody names, a folder or any file of a project, to the schematic and the board of it.
use crate::sch;
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

/// How many folders below the named one a project may be.
const DEPTH: usize = 2;

#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    /// A `board.toml`.
    Harness(PathBuf),
    /// The files a project has or would have. At least one of them exists.
    Project { name: String, schematic: PathBuf, pcb: PathBuf },
}

pub fn find(path: &Path) -> Result<Found> {
    if host::fs::is_dir(path) {
        return in_folder(path);
    }
    if !host::fs::exists(path) {
        bail!("{} does not exist", path.display());
    }
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("toml") => Ok(Found::Harness(path.to_owned())),
        Some("kicad_sch" | "kicad_pro" | "kicad_pcb" | "net") => project(path),
        Some("sch" | "brd" | "pro") => {
            bail!("{} is from before KiCad 6: open the project with a newer KiCad and save it", path.display())
        }
        _ => bail!("{} is neither a board.toml nor a file of a KiCad project", path.display()),
    }
}

fn project(path: &Path) -> Result<Found> {
    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut schematic =
        if path.extension().is_some_and(|e| e == "net") { path.to_owned() } else { path.with_extension("kicad_sch") };
    let pcb = path.with_extension("kicad_pcb");
    if !host::fs::is_file(&schematic) {
        // a project may have pages side by side with names of their own
        schematic = sch::first_page(path)?.unwrap_or(schematic);
    }
    if !host::fs::is_file(&schematic) && !host::fs::is_file(&pcb) {
        bail!("{} has neither a schematic nor a board next to it", path.display());
    }
    Ok(Found::Project { name, schematic, pcb })
}

/// The one project in a folder, or in the folders below it.
fn in_folder(folder: &Path) -> Result<Found> {
    let mut folders = vec![folder.to_owned()];
    for _ in 0..=DEPTH {
        let mut below = Vec::new();
        let mut found: Vec<PathBuf> = Vec::new();
        for folder in &folders {
            let harness = folder.join("board.toml");
            if host::fs::is_file(&harness) {
                found.push(harness);
                continue;
            }
            let mut entries: Vec<PathBuf> = host::fs::read_dir(folder)?.flatten().map(|entry| entry.path()).collect();
            entries.sort();
            let with = |extension: &str| -> Vec<PathBuf> {
                entries
                    .iter()
                    .filter(|path| path.extension().is_some_and(|own| own == extension) && host::fs::is_file(path))
                    .cloned()
                    .collect()
            };
            let kinds = ["kicad_pro", "kicad_sch", "kicad_pcb"];
            found.extend(kinds.iter().map(|kind| with(kind)).find(|files| !files.is_empty()).unwrap_or_default());
            let is_hidden = |path: &PathBuf| path.file_name().is_some_and(|name| name.to_string_lossy().starts_with('.'));
            below.extend(entries.into_iter().filter(|path| host::fs::is_dir(path) && !path.is_symlink() && !is_hidden(path)));
        }
        match &found[..] {
            [] => folders = below,
            [one] => return find(one),
            several => {
                let names: Vec<_> = several.iter().take(8).map(|path| path.display().to_string()).collect();
                bail!("there are several projects in {}; name one of them: {}", folder.display(), names.join(", "));
            }
        }
    }
    bail!("there is no board.toml and no KiCad project in {}", folder.display())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_project_behind_every_path() {
        let dir = std::env::temp_dir().join(format!("boardsim-find-{}", std::process::id()));
        let file = |name: &str| {
            let path = dir.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, "{}").unwrap();
            path
        };
        let project = |path: &Path| match find(path) {
            Ok(Found::Project { name, schematic, pcb }) => format!("{name} {} {}", schematic.is_file(), pcb.is_file()),
            Ok(Found::Harness(path)) => path.file_name().unwrap().to_string_lossy().into_owned(),
            Err(why) => why.to_string().replace(&dir.display().to_string(), "DIR"),
        };
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(project(&dir), "there is no board.toml and no KiCad project in DIR");
        let schematic = file("one/PCB/a.kicad_sch");
        assert_eq!(project(&dir), "a true false", "two folders down, and only a schematic");
        file("one/PCB/sheet.kicad_sch");
        assert!(project(&dir).contains("several projects"));
        let own = file("one/PCB/a.kicad_pro");
        let board = file("one/PCB/a.kicad_pcb");
        for path in [&dir, &dir.join("one/PCB"), &schematic, &own, &board] {
            assert_eq!(project(path), "a true true", "{}", path.display());
        }
        std::fs::remove_file(&schematic).unwrap();
        assert_eq!(project(&dir), "a false true", "only a board");
        std::fs::remove_file(&board).unwrap();
        assert!(project(&own).contains("neither a schematic nor a board"));
        std::fs::write(&own, r#"{"schematic": {"top_level_sheets": [{"filename": "sheet.kicad_sch"}, {"filename": "x"}]}}"#)
            .unwrap();
        assert_eq!(project(&own), "a true false", "pages side by side");
        file("one/board.toml");
        assert_eq!(project(&dir), "board.toml");
        assert!(project(&file("old.sch")).contains("before KiCad 6"));
        assert!(project(&file("notes.txt")).contains("neither a board.toml"));
        assert_eq!(project(&dir.join("gone.kicad_sch")), "DIR/gone.kicad_sch does not exist");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
