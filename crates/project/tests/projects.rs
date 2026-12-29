//! Projects on the disk, made from a board without a program and without anybody running it.
#![allow(clippy::unwrap_used)]
use kicad::State;
use project::{IMAGE, Known, Place, Project, RAW, Run, Writer};
use serde_json::json;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// A folder of a test's own, which goes away with it.
struct Folder(PathBuf);
impl Folder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("boardsim-project-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir_all(folder.join("kicad/sheets")).unwrap();
        fs::write(folder.join("kicad/Blinky.kicad_pro"), "{}").unwrap();
        fs::write(folder.join("kicad/Blinky.kicad_sch"), "(kicad_sch (version 20250114))").unwrap();
        fs::write(folder.join("kicad/sheets/power.kicad_sch"), "(kicad_sch (version 20250114) )").unwrap();
        fs::write(folder.join("kicad/notes.txt"), "not a drawing").unwrap();
        Self(folder)
    }
    fn at(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }
    fn known(&self) -> Known {
        Known::at(&self.at("list"))
    }
    fn schematic(&self) -> PathBuf {
        self.at("kicad/Blinky.kicad_sch")
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
/// Every file below a folder with its contents.
fn all(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for entry in fs::read_dir(folder).unwrap().flatten() {
        if entry.path().is_dir() {
            found.extend(all(&entry.path()));
        } else {
            _ = found.insert(entry.path(), fs::read(entry.path()).unwrap());
        }
    }
    found
}

#[test]
fn the_user_chooses_the_folder() {
    let own = Folder::new("choose");
    let (known, board, before) = (own.known(), own.schematic(), all(&own.at("kicad")));
    let text = board.to_str().unwrap();
    assert_eq!(known.find(text).unwrap(), None);

    // a new folder and an empty one become the project itself, in one with other things there is a new one
    fs::create_dir_all(own.at("empty")).unwrap();
    fs::create_dir_all(own.at("full/blinky")).unwrap();
    fs::write(own.at("full/blinky/something"), "else").unwrap();
    for (chosen, wanted) in [("new", "new"), ("empty", "empty"), ("full", "full/blinky-2"), ("kicad", "kicad/blinky")] {
        let place = known.plan(&board, &own.at(chosen), None).unwrap();
        assert_eq!(place, Place { folder: own.at(wanted), is_new: true }, "{chosen}");
        assert!(!own.at(wanted).join("board.toml").exists(), "a plan writes nothing");
    }
    assert!(known.plan(&board, &board, None).unwrap_err().contains("is a file"));
    assert_eq!(known.folders(), [] as [std::path::PathBuf; 0]);

    let project = known.make(&board, &own.at("full"), None).unwrap();
    assert_eq!((project.folder(), project.name().as_str()), (own.at("full/blinky-2").as_path(), "blinky-2"));
    // from now on the drawing, its folder, the project's folder and its name lead there
    for way in [text, own.at("kicad").to_str().unwrap(), project.folder().to_str().unwrap(), "blinky-2"] {
        assert_eq!(known.find(way).unwrap().as_ref(), Some(&project), "{way}");
    }
    assert_eq!(known.plan(&board, &own.at("full"), None).unwrap(), Place { folder: project.folder().into(), is_new: false });
    assert_eq!(all(&own.at("kicad")), before, "the drawings are only read");

    // what cannot be made leaves nothing behind
    fs::write(own.at("kicad/Broken.toml"), "[board]\nname = \"x\"\nschematic = \"nowhere.kicad_sch\"\n[program.U1]\nfile = 3\n")
        .unwrap();
    assert!(known.make(&own.at("kicad/Broken.toml"), &own.at("broken"), None).is_err() && !own.at("broken").exists());

    // its folder is not free for another board
    fs::write(own.at("kicad/Other.kicad_sch"), "(kicad_sch (version 20250114))").unwrap();
    assert!(known.plan(&own.at("kicad/Other.kicad_sch"), project.folder(), None).unwrap_err().contains("another board"));
}

#[test]
fn it_moves_and_goes() {
    let own = Folder::new("move");
    let known = own.known();
    let project = known.make(&own.schematic(), &own.at("one"), None).unwrap();
    fs::create_dir_all(project.folder().join("memory")).unwrap();
    fs::write(project.memory_file("U1", RAW), [1, 2, 3]).unwrap();

    let renamed = known.rename("one", "Second Name").unwrap();
    assert_eq!((renamed.folder(), renamed.harness().unwrap().name.as_str()), (own.at("second-name").as_path(), "second-name"));
    fs::create_dir_all(own.at("shelf")).unwrap();
    fs::write(own.at("shelf/other"), "").unwrap();
    let moved = known.move_to("second-name", &own.at("shelf")).unwrap();
    assert_eq!(moved.folder(), own.at("shelf/second-name"));
    let copy = known.copy("second-name", &own.at("copy")).unwrap();
    assert_eq!(fs::read(copy.memory_file("U1", RAW)).unwrap(), [1, 2, 3]);
    assert!(known.copy("copy", &own.at("copy/inside")).is_err() && known.rename("copy", "copy").is_err());
    assert_eq!(known.folders().len(), 2);

    // somebody moves it without a word: it is asked for, and known again from its new place
    fs::rename(moved.folder(), own.at("elsewhere")).unwrap();
    assert!(known.must("second-name").unwrap_err().contains("from its new place"));
    assert!(known.find(own.at("elsewhere").to_str().unwrap()).unwrap().is_some());

    // two projects of one board: the one that somebody has open is meant
    let found = || known.find(own.schematic().to_str().unwrap()).unwrap().unwrap();
    for project in [&copy, &Project::at(&own.at("elsewhere")).unwrap()] {
        let _open = project.lock("a session").unwrap();
        assert_eq!(found().folder(), project.folder());
    }
    assert_eq!(found().folder(), own.at("elsewhere"), "the last on the list");

    // while it runs it stays where it is
    let lock = copy.lock("a session").unwrap();
    assert_eq!((copy.running().as_deref(), copy.lock("another").unwrap_err().as_str()), (Some("a session"), "a session"));
    assert!(known.delete("copy").unwrap_err().contains("running as a session"));
    drop(lock);
    let trashed = known.delete("copy").unwrap();
    assert!(!copy.folder().exists() && Project::at(&trashed).is_some());
    let info = fs::read_to_string(own.at("list/trash/info/copy.trashinfo")).unwrap();
    assert!(info.contains(&format!("Path={}", copy.folder().display())), "{info}");
    known.forget("elsewhere").unwrap();
    assert!(own.at("elsewhere/board.toml").exists());
}

/// Copied to another computer, where nobody has the drawings.
#[test]
fn it_is_complete() {
    let own = Folder::new("complete");
    let project = own.known().make(&own.schematic(), &own.at("one"), None).unwrap();
    fs::rename(own.at("one"), own.at("two")).unwrap();
    fs::remove_dir_all(own.at("kicad")).unwrap();
    let project = Project::at(&own.at("two")).unwrap_or(project);
    let harness = project.harness().unwrap();
    assert_eq!(harness.schematic, own.at("two/source/Blinky.kicad_sch"));
    assert!(harness.schematic.is_file() && own.at("two/source/sheets/power.kicad_sch").is_file());
    assert!(harness.notes[0].contains("is not there") && !own.at("two/source/notes.txt").exists(), "{:?}", harness.notes);
}

#[test]
fn state_view_memories_and_records() {
    let own = Folder::new("state");
    let project = own.known().make(&own.schematic(), &own.at("one"), None).unwrap();
    assert_eq!(project.state(), (State::default(), None));
    let state = State { faults: vec!["cut U1.1".into()], speed: Some(0.0), ..State::default() };
    let disk = Writer::new();
    disk.write(project.state_file(), state.to_text().unwrap().into_bytes());
    disk.flush();
    assert_eq!(project.state(), (state, None));
    // a file that somebody has spoiled is put aside, not thrown away
    fs::write(project.state_file(), "faults = 3").unwrap();
    let (state, why) = project.state();
    assert!(state == State::default() && why.unwrap().contains("state.toml.broken"));

    let view = json!({ "zoom": 1.5, "nets": ["/SCL"], "back": { "x": 1 } }).as_object().unwrap().clone();
    project.write_view(&view).unwrap();
    assert_eq!(project.view(), view);

    disk.write(project.memory_file("U4", RAW), vec![7; 100]);
    disk.write(project.memory_file("SD1", IMAGE), vec![0; 100]);
    disk.append(own.at("one/recordings/x.log"), b"a".to_vec());
    disk.append(own.at("one/recordings/x.log"), b"b".to_vec());
    // a folder in the place of a file: said, and nothing else is lost
    disk.write(own.at("kicad"), Vec::new());
    disk.flush();
    assert!(disk.trouble().is_some());
    drop(disk);
    assert_eq!(fs::read(own.at("one/recordings/x.log")).unwrap(), b"ab");
    assert_eq!(project.memories().keys().collect::<Vec<_>>(), ["SD1", "U4"]);
    project.forget_memory(Some("U4")).unwrap();
    assert_eq!(project.memories().len(), 1);
    // the flash and the program of a module lie beside the others, not in a folder of its own
    let disk = Writer::new();
    disk.write(project.memory_file("U5/U3", RAW), vec![7; 100]);
    drop(disk);
    assert_eq!(project.memories().keys().collect::<Vec<_>>(), ["SD1", "U5/U3"]);
    let program = project.keep_program("U5/U1", &own.schematic()).unwrap();
    assert_eq!(program.parent(), project.keep_program("U1", &own.schematic()).unwrap().parent());
    project.clear_programs(&[]);
    assert!(!program.exists());

    let run = Run { when: "2026-12-28 01:15:30".into(), seconds: 1.5, errors: 2, ..Run::default() };
    fs::create_dir_all(own.at("one/runs")).unwrap();
    fs::write(project.run_file(&run.when), toml::to_string(&run).unwrap()).unwrap();
    // the board is started again within the same second
    let again = Run { seconds: 2.5, ..run.clone() };
    fs::write(project.run_file(&again.when), toml::to_string(&again).unwrap()).unwrap();
    assert_eq!((project.last_run(), project.runs()), (Some(again.clone()), vec![again, run]));
    let first = project.record("levels", &["/SCL".into()], 0.5, "vcd").unwrap();
    let second = project.record("levels", &["/SDA".into()], 0.5, "vcd").unwrap();
    assert_ne!(first, second, "also within one second");
    assert_eq!(project.recordings().len(), 2);
}
