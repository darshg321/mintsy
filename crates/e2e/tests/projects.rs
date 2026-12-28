//! What a board remembers from one day to the next, in its project. The first session ends, and another one finds it all.
#![allow(clippy::unwrap_used)]
use e2e::{Session, board, icey, is_here, scratch};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// An empty place for the project of a test.
fn place(name: &str) -> PathBuf {
    let folder = scratch().join("projects").join(name);
    let _ = std::fs::remove_dir_all(&folder);
    folder
}
/// What stands in the files of a folder.
fn all(folder: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut found = BTreeMap::new();
    for path in std::fs::read_dir(folder).unwrap().flatten().map(|entry| entry.path()) {
        if path.is_dir() {
            found.extend(all(&path));
        } else {
            found.insert(path.clone(), std::fs::read(path).unwrap());
        }
    }
    found
}

/// The project's own tool writes the flash of Icey, and the next session reads it. The drawings stay as they are.
#[test]
fn a_flash_chip_keeps_what_was_written() {
    let Some(project) = icey::project().filter(|_| is_here("icey")) else { return };
    let Some(blink) = project.build("blink") else { return };
    let drawings = std::env::home_dir().unwrap().join("coding/icey/PCB");
    let (folder, before) = (place("icey"), all(&drawings));

    let session = Session::open(&board("icey"), &folder);
    session.start(&project.tool(&["tools/iceyprog.py", "flash", blink.to_str().unwrap()]));
    assert!(session.ends().contains("verify: OK"));
    session.stop();

    let session = Session::open(&board("icey"), &folder);
    let image = std::fs::read(&blink).unwrap();
    let saved = scratch().join("projects/icey-flash.bin");
    session.ask("memory", &json!({ "part": "U4", "file": saved }));
    assert!(std::fs::read(&saved).unwrap().starts_with(&image));
    // the tool finds it too, and a new chip has nothing
    session.start(&project.tool(&["tools/iceyprog.py", "id"]));
    assert!(session.ends().contains("ef 40 18"));
    session.ask("reset", &json!({ "as_new": true }));
    session.ask("memory", &json!({ "part": "U4", "file": saved }));
    assert!(std::fs::read(&saved).unwrap().iter().all(|byte| *byte == 0xFF));
    session.stop();
    assert!(all(&drawings) == before, "the KiCad project is only read");
}

/// Betaflight keeps its settings in the flash of the processor, beside the program.
#[test]
fn settings_of_a_firmware_survive() {
    if !is_here("mini-air") {
        return;
    }
    let folder = place("mini-air");
    let type_in = |session: &Session, line: &str| {
        session.ask("serial write", &json!({ "text": line }));
        session.ask("serial read", &json!({ "seconds": 0.3 }))["text"].as_str().unwrap().to_owned()
    };
    let session = Session::open(&board("mini-air"), &folder);
    session.run(3.0);
    type_in(&session, "#");
    assert!(type_in(&session, "set osd_vbat_pos = 2082").contains("set to 2082"));
    session.ask("serial write", &json!({ "text": "save" }));
    session.run(4.0);
    session.stop();

    let session = Session::open(&board("mini-air"), &folder);
    session.run(3.0);
    let programs = session.state()["processors"]["U4"]["program"].as_str().unwrap().to_owned();
    assert!(programs.starts_with("betaflight_"), "it is still the program that was put in: {programs}");
    type_in(&session, "#");
    let answer = type_in(&session, "get osd_vbat_pos");
    assert!(answer.contains("osd_vbat_pos = 2082"), "{answer}");
    session.stop();
}

/// The firmware of Ultisense writes a web address into the NFC tag. A phone reads it the next day, before the board has power.
#[test]
fn a_tag_and_a_card_and_what_was_set() {
    if !is_here("ultisense") {
        return;
    }
    let folder = place("ultisense");
    let session = Session::open(&board("ultisense"), &folder);
    session.run(3.0);
    session.set("U11", "temperature_c", &json!(31.5));
    session.part("unplug", "J2");
    let tag = session.ask("memory", &json!({ "part": "U10", "length": 64 }))["contents"].clone();
    assert!(tag[0].as_str().unwrap().ends_with("darsh"), "the address goes on in the next line: {tag}");
    session.stop();

    let session = Session::open(&board("ultisense"), &folder);
    assert_eq!(session.ask("memory", &json!({ "part": "U10", "length": 64 }))["contents"], tag);
    let settings = session.ask("settings", &json!({ "part": "U11" }));
    assert!(settings.to_string().contains("31.5"), "{settings}");
    let controls = session.ask("controls", &json!({}));
    let battery = controls["plugs"].as_array().unwrap().iter().find(|plug| plug["plug"] == "BAT1").unwrap();
    assert_eq!(battery["plugged_in"], false, "{controls}");
    // the flash of the module is restored as well, so the firmware starts as before
    session.run(3.0);
    assert!(session.ask("serial read", &json!({}))["text"].as_str().unwrap().contains("SHT41  | 31.5°C"));
    let runs = session.ask("runs", &json!({}));
    assert_eq!(runs["runs"].as_array().unwrap().len(), 2, "{runs}");
    session.stop();
}
