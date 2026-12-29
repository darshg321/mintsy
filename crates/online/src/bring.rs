//! What a visitor drops on the page or chooses becomes files of the page. A browser gives names and contents and no path, so the
//! place is decided here: `KiCad` projects in `~/boards`, saved projects of `BoardSim` in `~/projects`, everything else in `~/files`.
use crate::zip::{self, Packed};
use host::fs;
use std::path::{Path, PathBuf};

const DRAWINGS: &[&str] = &["kicad_pro", "kicad_sch", "kicad_pcb"];
/// What a board needs of a folder, besides its drawings.
const USEFUL: &[&str] = &[
    "kicad_dru",
    "kicad_wks",
    "net",
    "toml",
    "bin",
    "hex",
    "elf",
    "uf2",
    "bit",
    "rbt",
    "axf",
    "img",
    "csv",
    "wav",
    "raw",
    "md",
    "txt",
];
const PROJECT: &str = "board.toml";
/// A folder of an example with what was worked out about its copper, for the place where `circuit` looks for that. It would take the
/// browser some seconds.
pub const COPPER: &str = "copper";

fn ending(name: &str) -> String {
    Path::new(name).extension().map_or_else(String::new, |own| own.to_string_lossy().to_lowercase())
}
fn stem(name: &str) -> String {
    Path::new(name).file_stem().map_or_else(|| "board".to_owned(), |own| own.to_string_lossy().into_owned())
}

/// Keeps these files, which belong together, below `home`. `name` is that of the folder or the archive that they come from.
/// Returns what to open.
pub fn bring(home: &Path, name: &str, files: Vec<Packed>) -> Result<PathBuf, String> {
    let files = match &files[..] {
        [] => return Err("there is nothing in it".into()),
        [only] if ending(&only.name) == "zip" => zip::unpack(&only.bytes)?,
        _ => files,
    };
    let files = without_common_folder(files);
    // the shortest path is the one that the folder is about: others are examples or modules in it
    let first = |wanted: &dyn Fn(&str) -> bool| {
        let found = files.iter().filter(|file| wanted(&file.name)).map(|file| file.name.as_str());
        found.min_by_key(|name| (name.matches('/').count(), *name)).map(str::to_owned)
    };
    let project = first(&|name| name == PROJECT);
    let drawing = first(&|name| ending(name) == DRAWINGS[0]).or_else(|| first(&|name| DRAWINGS.contains(&&*ending(name))));
    let (folder, open) = match (&project, &drawing) {
        (Some(_), _) => {
            let name = zip::free_name(&stem(name), |name| fs::exists(home.join("projects").join(name)));
            (home.join("projects").join(name), None)
        }
        (None, Some(drawing)) => {
            let folder = home.join("boards").join(stem(drawing));
            // the same board again, changed in KiCad: its project finds it at the same place
            let _ = fs::remove_dir_all(&folder);
            (folder, Some(drawing.clone()))
        }
        (None, None) => match &files[..] {
            [only] => (home.join("files"), Some(only.name.clone())),
            // a program in several files, with the list that says where each goes
            _ if files.iter().any(|file| ending(&file.name) == "bin") => {
                let folder = home.join("files").join(stem(name));
                let _ = fs::remove_dir_all(&folder);
                (folder, None)
            }
            _ => {
                return Err(format!("there is no KiCad project in {name}, that is no file .kicad_pro, .kicad_sch or .kicad_pcb"));
            }
        },
    };
    let is_wanted = |name: &str| {
        let ending = ending(name);
        files.len() == 1 || project.is_some() || drawing.is_none() || DRAWINGS.contains(&&*ending) || USEFUL.contains(&&*ending)
    };
    for file in files.iter().filter(|file| is_wanted(&file.name)) {
        let kept = Path::new(&file.name).strip_prefix(COPPER).ok().filter(|_| project.is_some() && host::IN_BROWSER);
        let place = kept.and_then(|name| Some(circuit::kept_in()?.join(name))).unwrap_or_else(|| folder.join(&file.name));
        let failed = |error: std::io::Error| format!("{}: {error}", place.display());
        if file.name.ends_with('/') {
            fs::create_dir_all(&place).map_err(failed)?;
            continue;
        }
        place.parent().map_or(Ok(()), fs::create_dir_all).map_err(failed)?;
        fs::write(&place, &file.bytes).map_err(failed)?;
    }
    Ok(open.map_or_else(|| folder.clone(), |open| folder.join(open)))
}

/// An archive or a folder often has all of its files in one folder more.
fn without_common_folder(mut files: Vec<Packed>) -> Vec<Packed> {
    let folder = files.first().and_then(|file| file.name.split_once('/')).map(|(folder, _)| format!("{folder}/"));
    if let Some(folder) = folder.filter(|folder| files.iter().all(|file| file.name.starts_with(folder))) {
        for file in &mut files {
            file.name.drain(..folder.len());
        }
        files.retain(|file| !file.name.is_empty());
    }
    files
}

/// A file as it is, or a folder with everything in it as a zip file: name and contents.
pub fn give(path: &Path, now: [i32; 6]) -> Result<Packed, String> {
    let name = path.file_name().map_or_else(|| "files".to_owned(), |name| name.to_string_lossy().into_owned());
    if !fs::is_dir(path) {
        let bytes = fs::read(path).map_err(|error| format!("{}: {error}", path.display()))?;
        return Ok(Packed { name, bytes });
    }
    let mut files = Vec::new();
    collect(path, &name, &mut files)?;
    Ok(Packed { name: format!("{name}.zip"), bytes: zip::pack(&files, now)? })
}
fn collect(folder: &Path, name: &str, files: &mut Vec<Packed>) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("{}: {error}", folder.display());
    let mut inside: Vec<PathBuf> = fs::read_dir(folder).map_err(failed)?.flatten().map(|item| item.path()).collect();
    inside.sort_unstable();
    for path in inside {
        let own = path.file_name().unwrap_or_default().to_string_lossy();
        // locks and half-written files, which mean nothing elsewhere
        if own.starts_with('.') && own != ".gitignore" {
            continue;
        }
        let name = format!("{name}/{own}");
        if fs::is_dir(&path) {
            files.push(Packed { name: format!("{name}/"), bytes: Vec::new() });
            collect(&path, &name, files)?;
        } else {
            files.push(Packed { name, bytes: fs::read(&path).map_err(failed)? });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, text: &str) -> Packed {
        Packed { name: name.to_owned(), bytes: text.as_bytes().to_vec() }
    }
    fn home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("boardsim-bring-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        home
    }
    const NOW: [i32; 6] = [2026, 12, 28, 4, 0, 0];

    #[test]
    fn a_kicad_project_keeps_its_folders_and_loses_what_no_board_needs() {
        let home = home("kicad");
        let files = || {
            vec![
                file("My board/hardware/Main.kicad_pro", "{}"),
                file("My board/hardware/Main.kicad_sch", "one"),
                file("My board/hardware/sheets/Power.kicad_sch", "two"),
                file("My board/.git/config", "x"),
                file("My board/firmware/out.hex", ":00000001FF"),
                file("My board/photo.jpg", "x"),
            ]
        };
        let open = bring(&home, "My board", files()).unwrap();
        assert_eq!(open, home.join("boards/Main/hardware/Main.kicad_pro"));
        assert_eq!(fs::read_to_string(home.join("boards/Main/hardware/sheets/Power.kicad_sch")).unwrap(), "two");
        assert!(fs::exists(home.join("boards/Main/firmware/out.hex")) && !fs::exists(home.join("boards/Main/photo.jpg")));
        // dropped again after a change
        let mut changed = files();
        changed.remove(2);
        assert_eq!(bring(&home, "My board", changed).unwrap(), open);
        assert!(!fs::exists(home.join("boards/Main/hardware/sheets/Power.kicad_sch")));
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_project_goes_out_as_a_zip_file_and_comes_back_beside_the_old_one() {
        let home = home("project");
        let folder = home.join("projects/Demo");
        for (name, text) in [("board.toml", "x = 1"), ("memory/U2.raw", "abc"), (".lock", "me"), ("runs/1.toml", "")] {
            std::fs::create_dir_all(folder.join(name).parent().unwrap()).unwrap();
            std::fs::write(folder.join(name), text).unwrap();
        }
        let zip = give(&folder, NOW).unwrap();
        assert_eq!(zip.name, "Demo.zip");
        let back = bring(&home, "Demo.zip", vec![Packed { name: "Demo.zip".into(), bytes: zip.bytes }]).unwrap();
        assert_eq!(back, home.join("projects/Demo 2"));
        assert_eq!(fs::read_to_string(back.join("memory/U2.raw")).unwrap(), "abc");
        assert!(!fs::exists(back.join(".lock")));
        assert_eq!(give(&folder.join("board.toml"), NOW).unwrap().bytes, b"x = 1");
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn a_program_is_a_file_and_other_things_are_refused() {
        let home = home("other");
        assert_eq!(bring(&home, "a.bin", vec![file("a.bin", "x")]).unwrap(), home.join("files/a.bin"));
        // one in several files, with the list that says where each goes: they stay together
        let several = [file("bootloader.bin", "b"), file("app.bin", "a"), file("manifest.json", "{}")];
        let folder = bring(&home, "bootloader.bin", several.into()).unwrap();
        assert_eq!(folder, home.join("files/bootloader"));
        assert!(control::is_program(&folder) && folder.join("manifest.json").is_file());
        assert!(bring(&home, "music", vec![file("music/a.mp3", ""), file("music/b.mp3", "")]).unwrap_err().contains("no KiCad"));
        assert!(bring(&home, "", Vec::new()).is_err());
        std::fs::remove_dir_all(home).unwrap();
    }
}
