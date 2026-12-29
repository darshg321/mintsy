//! The installed program as somebody uses it: a home folder of his own, commands typed in one folder and another, a part that the library lacks, and the
//! project on another computer afterwards.
#![allow(clippy::unwrap_used)]
mod common;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

/// A supply of 5 V at J1, a regulator that nobody knows, a crystal without a frequency, and a button to ground.
fn board() -> String {
    let parts = [
        ("J1", "Conn_01x02", "Connector_PinHeader_2.54mm:PinHeader_1x02", "Connector_Generic", "Conn_01x02"),
        ("U1", "XQ9114AMX330", "Package_TO_SOT_SMD:SOT-23-5", "Mystery", "XQ9114"),
        ("Y1", "ABM3-ODD", "Crystal:Crystal_SMD_3225-2Pin", "Device", "Crystal"),
        ("SW1", "SW_Push", "Button_Switch_SMD:SW_SPST_B3U-1000P", "Switch", "SW_Push"),
        ("R1", "10k", "Resistor_SMD:R_0402_1005Metric", "Device", "R"),
        ("R2", "1k", "Resistor_SMD:R_0402_1005Metric", "Device", "R"),
    ];
    let parts: String = parts
        .iter()
        .map(|(name, value, footprint, library, part)| {
            let field = if *name == "U1" { "(property (name \"MPN\") (value \"C133056\"))" } else { "" };
            format!(
                "(comp (ref \"{name}\") (value \"{value}\") (footprint \"{footprint}\") {field} (libsource (lib \"{library}\") (part \"{part}\") \
                 (description \"\")))"
            )
        })
        .collect();
    let nets = [
        ("+5V", vec!["J1.1", "U1.1 IN power_in", "U1.3 EN input"]),
        ("GND", vec!["J1.2", "U1.2 GND power_in", "SW1.2", "R2.2"]),
        ("+3V3", vec!["U1.5 OUT power_out", "R1.1", "R2.1"]),
        ("/KEY", vec!["SW1.1", "R1.2"]),
        ("/X1", vec!["Y1.1"]),
        ("/X2", vec!["Y1.2"]),
    ];
    let node = |text: &&str| {
        let mut words = text.split(' ');
        let (part, pin) = words.next().unwrap().split_once('.').unwrap();
        let name = words.next().map_or(String::new(), |name| format!("(pinfunction \"{name}\")"));
        format!("(node (ref \"{part}\") (pin \"{pin}\") {name} (pintype \"{}\"))", words.next().unwrap_or("passive"))
    };
    let net = |(at, (name, pins)): (usize, &(&str, Vec<&str>))| {
        format!("(net (code \"{at}\") (name \"{name}\") {})", pins.iter().map(node).collect::<String>())
    };
    format!("(export (version \"E\") (components {parts}) (nets {}))", nets.iter().enumerate().map(net).collect::<String>())
}

/// A computer: a home folder. Boards that still run are switched off when it goes.
struct Computer(PathBuf);
impl Computer {
    fn new(root: &Path, name: &str) -> Self {
        let home = root.join(name);
        fs::create_dir_all(home.join(".config/boardsim")).unwrap();
        fs::DirBuilder::new().mode(0o700).create(home.join("run")).unwrap();
        // the boards of a test have no business on the USB of this computer
        fs::write(home.join(".config/boardsim/settings.toml"), "[simulation]\nusb = false\n").unwrap();
        Self(home)
    }
    fn asks(&self, folder: &Path, words: &[&str]) -> Result<Value, String> {
        let mut command = common::boardsim(&self.0, words);
        command.current_dir(folder).arg("--json").env("BOARDSIM_SESSIONS", self.0.join("run")).env_remove("BOARDSIM_LIBRARY");
        let output = command.output().unwrap();
        let said = String::from_utf8(output.stdout).unwrap();
        // what is judged and found wanting ends with an error too, and with its answer
        serde_json::from_str(&said).map_err(|_| format!("{said}{}", String::from_utf8_lossy(&output.stderr)))
    }
    fn must(&self, folder: &Path, words: &[&str]) -> Value {
        self.asks(folder, words).unwrap_or_else(|why| panic!("{words:?}: {why}"))
    }
    fn library(&self) -> PathBuf {
        self.0.join(".config/boardsim/library")
    }
}
impl Drop for Computer {
    fn drop(&mut self) {
        let _ = self.asks(&self.0, &["stop"]);
    }
}

/// The entry as `parts new` makes it, with what the data sheet would say.
fn filled(text: &str) -> String {
    let figure = |name: &str, value: &str| (format!("{name} = {{ value = \"?\""), format!("{name} = {{ value = {value}"));
    let figures = [figure("volts", "3.3"), figure("dropout", "0.2"), figure("vin_min", "1.8"), figure("vin_max", "5.5")];
    let text = figures.iter().fold(text.to_owned(), |text, (open, said)| {
        assert!(text.contains(open), "{open} is not in {text}");
        text.replace(open, said)
    });
    text.replace("url = \"?\"", "url = \"https://example.com/xq9114.pdf\"").replace("\"?\"", "\"as on page 1\"")
}

#[test]
fn a_project_is_complete_wherever_it_goes() {
    let root = std::env::temp_dir().join(format!("boardsim-travel-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let (kicad, elsewhere) = (root.join("kicad"), root.join("elsewhere"));
    [&kicad, &elsewhere].iter().for_each(|folder| fs::create_dir_all(folder).unwrap());
    fs::write(kicad.join("lamp.net"), board()).unwrap();
    let here = Computer::new(&root, "here");

    // names of files are meant from where they are typed
    here.must(&kicad, &["load", "lamp.net", "--project", "../lamp"]);
    let project = root.join("lamp");
    assert!(project.join("board.toml").is_file());
    let entry_of = |computer: &Computer| computer.asks(&elsewhere, &["part", "U1"]).map(|part| part["library"]["entry"].clone());
    assert!(entry_of(&here).is_err() || entry_of(&here).unwrap().is_null());

    // The part, from its symbol to an entry that works. A project goes by its name wherever a board is asked for. The number of a shop is not its name
    let models = here.must(&elsewhere, &["parts", "models", "--part", "U1", "--board", "lamp"]);
    assert_eq!(
        (&models["models"][0]["model"], &models["models"][0]["fits"]),
        (&json!("Ldo"), &json!(true)),
        "{}",
        models["models"][0]
    );
    let made = here.must(&elsewhere, &["parts", "new", "U1", "lamp", "--model", "Ldo"]);
    assert_eq!(made["entry"], "xq9114amx330");
    let open = here.must(&elsewhere, &["parts", "edit", "xq9114amx330"]);
    assert!(open["good"] == false && !open["wrong"].as_array().unwrap().is_empty(), "{open}");
    let text = filled(open["text"].as_str().unwrap());
    let done = here.must(&elsewhere, &["parts", "edit", "xq9114amx330", "--text", &text]);
    assert_eq!((&done["good"], &done["wrong"]), (&json!(true), &json!([])), "{done}");
    here.must(&elsewhere, &["reset"]);
    assert_eq!(entry_of(&here).unwrap(), "xq9114amx330");
    let copy = project.join("library/xq9114amx330/part.toml");
    assert_eq!(fs::read_to_string(&copy).unwrap(), text, "the project has it too");

    // a crystal gets its frequency, and the note goes
    let note = |computer: &Computer| computer.must(&elsewhere, &["value", "Y1"])["note"].clone();
    assert!(note(&here).as_str().unwrap().contains("does not oscillate"), "{}", note(&here));
    let told = here.must(&elsewhere, &["value", "Y1", "12MHz"]);
    assert_eq!((&told["value"], &told["figures"]["hz"], &told["note"]), (&json!("12MHz"), &json!(12e6), &Value::Null), "{told}");

    // what is written goes to where it was asked for, and nothing is kept when nobody wants it
    here.must(&elsewhere, &["capture", "/KEY", "--seconds", "0.001", "--file", "key.vcd"]);
    assert!(elsewhere.join("key.vcd").is_file());
    here.must(&elsewhere, &["scope", "/KEY", "--seconds", "0.001", "--keep", "false"]);
    assert!(!project.join("recordings").exists());

    // a finger that is quicker than the board
    let volts = || here.must(&elsewhere, &["measure", "/KEY"])["volts"].as_f64().unwrap();
    // contacts that are called alike meet
    here.must(&elsewhere, &["plug", "BENCH", "--model", "Battery", "--at", "J1", "--params", "volts=5"]);
    here.must(&elsewhere, &["run", "0.1"]);
    here.must(&elsewhere, &["pause"]);
    assert!(volts() > 3.0, "the new regulator works");
    here.must(&elsewhere, &["hold", "SW1", "--react", "0"]);
    here.must(&elsewhere, &["release", "SW1", "--react", "0", "--least", "100"]);
    here.must(&elsewhere, &["run", "0.05"]);
    assert!(volts() < 0.1, "a click takes its time on the board");
    here.must(&elsewhere, &["run", "0.1"]);
    assert!(volts() > 3.0, "and ends");
    here.must(&elsewhere, &["stop"]);

    // the copy follows the library of the user
    let own = here.library().join("xq9114amx330/part.toml");
    let better = text.replace("dropout = { value = 0.2", "dropout = { value = 0.25");
    fs::write(&own, &better).unwrap();
    here.must(&kicad, &["load", "lamp.net"]);
    assert_eq!(fs::read_to_string(&copy).unwrap(), better);
    here.must(&elsewhere, &["stop"]);
    // until somebody changes it in the project
    let special = better.replace("volts = { value = 3.3", "volts = { value = 3.0");
    fs::write(&copy, &special).unwrap();
    fs::write(&own, &text).unwrap();
    here.must(&kicad, &["load", "lamp.net"]);
    assert_eq!(fs::read_to_string(&copy).unwrap(), special);
    here.must(&elsewhere, &["stop"]);

    // another computer has nothing but the folder of the project
    let there = Computer::new(&root, "there");
    let moved = root.join("there/lamp");
    fs::rename(&project, &moved).unwrap();
    fs::remove_dir_all(&kicad).unwrap();
    fs::remove_dir_all(here.library()).unwrap();
    there.must(&elsewhere, &["load", moved.to_str().unwrap()]);
    assert_eq!(entry_of(&there).unwrap(), "xq9114amx330");
    assert_eq!(there.must(&elsewhere, &["value", "Y1"])["figures"]["hz"], 12e6);
    there.must(&elsewhere, &["run", "0.1"]);
    let output = there.must(&elsewhere, &["measure", "+3V3"])["volts"].as_f64().unwrap();
    assert!((output - 3.0).abs() < 0.05, "{output}");
    assert!(!there.library().exists(), "it is a part of the project, not of the library here");
    // and back to what is drawn
    assert!(there.must(&elsewhere, &["value", "Y1", "--as-drawn"])["note"].as_str().unwrap().contains("does not oscillate"));
    drop((here, there));
    fs::remove_dir_all(&root).unwrap();
}

/// A test that forgets to name a folder is told so, and nothing of whoever runs it is read or written.
#[test]
fn a_test_cannot_use_the_folders_of_who_runs_it() {
    let home = std::env::temp_dir().join(format!("boardsim-nobody-{}", std::process::id()));
    fs::create_dir_all(&home).unwrap();
    let mut command = common::boardsim(&home, &["config"]);
    // as somebody would write it who does not know: a home folder is no reason to go on
    command.env_remove("BOARDSIM_APART").env("HOME", &home);
    let output = command.output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(!output.status.success() && said.contains("give it a folder of its own in BOARDSIM_APART"), "{said}");
    assert!(common::boardsim(&home, &["config"]).output().unwrap().status.success());
    fs::remove_dir_all(&home).unwrap();
}
