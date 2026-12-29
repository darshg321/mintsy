//! The simulation as the page uses it: only messages, no threads for the window, the demo board with its real program.
#![allow(clippy::unwrap_used)]
use control::Live;
use control::parcel::{Listener, Parcel};
use host::time::{Duration, Instant};
use kicad::{Drawing, Schematic};
use online::far::Far;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Page {
    far: Far,
    number: u64,
    listener: Listener,
    live: Arc<Live>,
    board: Option<Parcel>,
    answers: Vec<(u64, Result<Value, String>)>,
}
impl Page {
    fn new() -> Self {
        control::keep_apart();
        own_library();
        online::library::unpack();
        let (listener, live) = (Listener::default(), Arc::default());
        Self { far: Far::new(), number: 0, listener, live, board: None, answers: Vec::new() }
    }
    fn turn(&mut self) {
        let next = self.far.turn(Duration::from_millis(5));
        std::thread::sleep(next.unwrap_or_default());
        for parcel in self.far.take() {
            // as the worker does it
            let parcel = Parcel::unpack(&parcel.pack()).unwrap();
            match parcel.head["is"].as_str() {
                Some("live") => self.live = self.listener.hear(parcel).unwrap(),
                Some("board") => self.board = Some(parcel),
                Some("answer") => {
                    let result = match parcel.head["error"].as_str() {
                        Some(error) => Err(error.to_owned()),
                        None => Ok(parcel.head["result"].clone()),
                    };
                    self.answers.push((parcel.head["number"].as_u64().unwrap(), result));
                }
                Some("gone") => self.live = Arc::default(),
                other => panic!("{other:?}"),
            }
        }
    }
    fn ask(&mut self, command: &str, given: Value) -> Result<Value, String> {
        self.number += 1;
        self.far.order(Parcel::new(json!({ "ask": self.number, "command": command, "arguments": given })));
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            self.turn();
            if let Some(at) = self.answers.iter().position(|(number, _)| *number == self.number) {
                return self.answers.remove(at).1;
            }
        }
        panic!("no answer to {command}");
    }
    /// How many dots of the display are lit. With `$ONLINE_PICTURES`, a folder, it is written there as well.
    fn lit(&self, name: &str) -> usize {
        let screen = &self.live.screens["DS1"];
        if let Some(folder) = std::env::var_os("ONLINE_PICTURES") {
            let head = format!("P6 {} {} 255\n", screen.width, screen.height);
            std::fs::write(Path::new(&folder).join(name), [head.as_bytes(), &screen.rgb].concat()).unwrap();
        }
        screen.rgb.chunks(3).filter(|dot| dot.iter().any(|light| *light > 100)).count()
    }
}

/// Settings and parts of their own for these tests, as every visitor has.
fn own_library() -> PathBuf {
    static OWN: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let make = || {
        let folder = std::env::temp_dir().join(format!("boardsim-far-library-{}", std::process::id()));
        std::fs::create_dir_all(folder.join("library")).unwrap();
        std::fs::write(folder.join("settings.toml"), format!("[library]\nfolder = {:?}\n", folder.join("library"))).unwrap();
        control::config::use_file(folder.join("settings.toml"));
        folder.join("library")
    };
    OWN.get_or_init(make).clone()
}

/// The demo with its program, which git does not have: it is built here in a moment, if there is a compiler for Arm.
fn demo() -> Option<PathBuf> {
    static BUILT: std::sync::Once = std::sync::Once::new();
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards/demo");
    let program = folder.join("build/demo.elf");
    BUILT.call_once(|| {
        if !program.is_file() {
            let _ = std::process::Command::new(folder.join("firmware/build.sh")).output();
        }
    });
    if !program.is_file() {
        testbench::missing("the program of the demo board, which boards/demo/firmware/build.sh makes with arm-none-eabi-gcc");
        return None;
    }
    Some(folder)
}

#[test]
fn the_demo_board_runs_and_answers_to_hands() {
    let Some(demo) = demo() else { return };
    let mut page = Page::new();
    let board = page.ask("load", json!({ "board": demo, "temporary": true })).unwrap();
    assert_eq!(board["findings"].as_array().map_or(0, Vec::len), 0, "{board}");
    let parcel = page.board.take().unwrap();
    let mut blobs = parcel.clone();
    let mut blob = |key: &str| blobs.take(&parcel.head[key]).unwrap();
    let drawing: Drawing = serde_json::from_slice(&blob("drawing")).unwrap();
    let schematic: Schematic = serde_json::from_slice(&blob("schematic")).unwrap();
    assert!(drawing.parts.len() > 50 && schematic.sheets.len() == 1, "{} {}", drawing.parts.len(), schematic.sheets.len());
    assert!(parcel.head["controls"].to_string().contains("SW1"));

    page.ask("speed", json!({ "to": "max" })).unwrap();
    page.ask("serial read", json!({ "until": "ready" })).unwrap();
    page.ask("run", json!({ "seconds": 1.0 })).unwrap();
    page.ask("set", json!({ "part": "RV1", "key": "position", "value": 0.8 })).unwrap();
    page.ask("run", json!({ "seconds": 0.3 })).unwrap();
    let wall = page.lit("1-game.ppm");
    assert!(wall > 1000, "the wall of the game is most of the picture: {wall}");
    page.ask("press", json!({ "part": "SW2" })).unwrap();
    page.ask("run", json!({ "seconds": 3.0 })).unwrap();
    let later = page.lit("2-later.ppm");
    assert!(later < wall, "the ball has hit something: {later}");
    for (name, least) in [("3-weather.ppm", 300), ("4-about.ppm", 300)] {
        page.ask("press", json!({ "part": "SW1" })).unwrap();
        page.ask("run", json!({ "seconds": 0.3 })).unwrap();
        let lit = page.lit(name);
        assert!((least..wall).contains(&lit), "{name}: {lit}");
    }
    page.ask("serial write", json!({ "text": "knob" })).unwrap();
    let said = page.ask("serial read", json!({ "until": " %" })).unwrap();
    assert!(said["text"].as_str().unwrap().contains("80 %"), "{said}");
    let findings = page.ask("findings", json!({})).unwrap();
    assert_eq!(findings["findings"].as_array().map_or(0, Vec::len), 0, "{findings}");
    page.ask("stop", json!({})).unwrap();
    page.turn();
    assert!(page.live.spec.parts.is_empty(), "the window hears that there is no board any more");
}

/// The button and the light of a Pico are parts of the board, and somebody has to find them on the picture.
#[test]
fn what_is_on_a_module_is_in_the_drawing() {
    let mut page = Page::new();
    let board = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards/pico/hardware/Pico.kicad_pro");
    page.ask("load", json!({ "board": board, "temporary": true, "paused": true })).unwrap();
    let mut parcel = page.board.take().unwrap();
    let place = parcel.head["drawing"].take();
    let drawing: Drawing = serde_json::from_slice(&parcel.take(&place).unwrap()).unwrap();
    let controls = parcel.head["controls"]["controls"].as_array().unwrap();
    let on_module = controls.iter().filter_map(|control| control["part"].as_str()).find(|part| part.starts_with("U1/")).unwrap();
    assert!(drawing.parts.iter().any(|part| part.reference == on_module), "{on_module}");
    page.ask("stop", json!({})).unwrap();
}

#[test]
fn a_review_of_a_project_is_for_another_worker() {
    let Some(demo) = demo() else { return };
    let mut page = Page::new();
    let folder = std::env::temp_dir().join(format!("boardsim-far-{}", std::process::id()));
    page.ask("load", json!({ "board": demo, "project": folder })).unwrap();
    page.far.order(Parcel::new(json!({ "ask": 77, "command": "review", "arguments": { "full": true } })));
    let aside = page.far.aside(&[]);
    assert_eq!(aside.len(), 1);
    let head = &aside[0].head;
    assert_eq!((&head["ask"], &head["arguments"]["full"]), (&json!(77), &json!(true)));
    assert_eq!(head["arguments"]["board"].as_str().map(Path::new), Some(folder.as_path()));
    // one that is only for a running board brings the order to switch it on
    page.far.order(Parcel::new(json!({ "ask": 78, "command": "compare", "arguments": { "ms": 20 } })));
    let both = page.far.aside(&[]);
    assert_eq!(both.iter().map(|order| order.head["command"].as_str().unwrap()).collect::<Vec<_>>(), ["load", "compare"]);
    page.ask("stop", json!({})).unwrap();
    let mut third = Page::new();
    both.into_iter().for_each(|order| third.far.order(order));
    let start = Instant::now();
    let compared = loop {
        let next = third.far.turn(Duration::from_millis(5));
        let is_it = |answer: &Parcel| answer.head["is"] == "answer" && answer.head["number"] == 78;
        if let Some(answer) = third.far.take().into_iter().find(is_it) {
            break answer;
        }
        assert!(start.elapsed() < Duration::from_secs(60), "no answer to compare");
        std::thread::sleep(next.unwrap_or_default());
    };
    assert!(compared.head["result"].is_object(), "{}", compared.head["error"]);
    third.ask("stop", json!({})).unwrap();
    // the other one has the files and only this order
    let mut other = Page::new();
    other.far.order(aside.into_iter().next().unwrap());
    let answers = other.far.take();
    let answer = answers.iter().find(|answer| answer.head["is"] == "answer").unwrap();
    assert_eq!(answer.head["number"], 77);
    assert!(answer.head["result"]["decision"].is_string(), "{}", answer.head["error"]);
    std::fs::remove_dir_all(folder).unwrap();
}

/// What the window asks for while somebody describes a part, and the folder that he downloads.
#[test]
fn a_part_that_the_library_lacks_is_described_and_goes_along() {
    let folder = std::env::temp_dir().join(format!("boardsim-far-part-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let node = |part: &str, pin: u8, name: &str| {
        format!("(node (ref \"{part}\") (pin \"{pin}\") (pinfunction \"{name}\") (pintype \"passive\"))")
    };
    let board = format!(
        "(export (version \"E\") (components (comp (ref \"U1\") (value \"XQ9115\") (footprint \"Package_TO_SOT_SMD:SOT-23\") (libsource (lib \
         \"Mystery\") (part \"XQ9115\") (description \"\")))) (nets (net (code \"1\") (name \"+5V\") {}) (net (code \"2\") (name \"GND\") {}) \
         (net (code \"3\") (name \"+3V3\") {})))",
        node("U1", 1, "IN"),
        node("U1", 2, "GND"),
        node("U1", 3, "OUT")
    );
    std::fs::write(folder.join("lamp.net"), board).unwrap();
    let (board, project) = (folder.join("lamp.net"), folder.join("project"));
    let mut page = Page::new();
    let loaded = page.ask("load", json!({ "board": board, "project": project })).unwrap();
    assert_eq!(loaded["library_lacks"]["missing"][0]["parts"][0], "U1", "{loaded}");
    let models = page.ask("parts models", json!({ "part": "U1", "board": board })).unwrap();
    assert_eq!(models["models"][0]["model"], "Ldo");
    page.ask("parts new", json!({ "part": "U1", "board": board, "model": "Ldo" })).unwrap();
    let open = page.ask("parts edit", json!({ "entry": "xq9115" })).unwrap();
    let mut text = open["text"].as_str().unwrap().replace("url = \"?\"", "url = \"https://example.com/a.pdf\"");
    for (name, value) in [("volts", 3.3), ("dropout", 0.2), ("vin_min", 1.8), ("vin_max", 5.5)] {
        text = text.replace(&format!("{name} = {{ value = \"?\""), &format!("{name} = {{ value = {value}"));
    }
    let done = page.ask("parts edit", json!({ "entry": "xq9115", "text": text.replace("\"?\"", "\"page 1\"") })).unwrap();
    assert_eq!(done["good"], true, "{done}");
    page.ask("reset", json!({})).unwrap();
    assert_eq!(page.ask("part", json!({ "part": "U1" })).unwrap()["model"], "Ldo");
    page.ask("stop", json!({})).unwrap();
    assert!(project.join("library/xq9115/part.toml").is_file(), "it is in the folder that is downloaded");
    std::fs::remove_dir_all(folder).unwrap();
}

#[test]
fn an_order_that_cannot_be_carried_out_is_answered() {
    let mut page = Page::new();
    assert!(page.ask("measure", json!({ "at": "GND" })).unwrap_err().contains("load"));
    assert!(page.ask("dance", json!({})).unwrap_err().contains("no command"));
}
