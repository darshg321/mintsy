//! A board that a test uses as a person or an agent does: only by commands.
#![allow(clippy::unwrap_used)] // a test that cannot go on ends here
use control::{Desk, Keep};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// The folder of a board in `boards/`.
pub fn board(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards").join(name)
}

/// A folder for what tests make.
pub fn scratch() -> PathBuf {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp");
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

pub struct Session(Arc<Desk>);

impl Session {
    /// Switches a board on, for this test only. No time passes until `run`.
    pub fn load(board: &Path, faults: &[&str]) -> Self {
        control::keep_apart();
        linked::register();
        let session = Self(Desk::new(Keep::Here, None));
        let name = format!("e2e-{:?}-{}", std::thread::current().id(), std::process::id());
        session.ask("load", &json!({ "board": board, "faults": faults, "paused": true, "name": name, "temporary": true }));
        session
    }
    /// Switches a board on with its project, which is made in this folder at the first time.
    pub fn open(board: &Path, project: &Path) -> Self {
        control::keep_apart();
        linked::register();
        let session = Self(Desk::new(Keep::Here, None));
        session.ask("load", &json!({ "board": board, "project": project, "paused": true }));
        session
    }
    /// Switches it off. Its project is complete then.
    pub fn stop(self) {
        self.ask("stop", &json!({}));
    }
    pub fn ask(&self, command: &str, given: &Value) -> Value {
        self.attempt(command, given).unwrap_or_else(|error| panic!("{command} {given}: {error}"))
    }
    pub fn attempt(&self, command: &str, given: &Value) -> Result<Value, String> {
        self.0.call(command, given.as_object().unwrap().clone())
    }
    /// A command that takes only a part: press, hold, release, plug, unplug.
    pub fn part(&self, command: &str, part: &str) -> Value {
        self.ask(command, &json!({ "part": part }))
    }
    pub fn set(&self, part: &str, key: &str, value: &Value) {
        self.ask("set", &json!({ "part": part, "key": key, "value": value }));
    }
    pub fn run(&self, seconds: f64) {
        self.ask("run", &json!({ "seconds": seconds }));
    }

    pub fn volts(&self, at: &str) -> f64 {
        self.ask("measure", &json!({ "at": at }))["volts"].as_f64().unwrap_or(0.0)
    }
    pub fn state(&self) -> Value {
        self.ask("state", &json!({}))
    }
    pub fn processor(&self, processor: &str) -> String {
        self.state()["processors"][processor]["state"].as_str().unwrap_or_default().to_owned()
    }
    pub fn led(&self, led: &str) -> String {
        self.state()["leds"][led].as_str().unwrap_or_default().to_owned()
    }
    pub fn usb_devices(&self) -> usize {
        self.ask("usb", &json!({}))["devices"].as_array().map_or(0, Vec::len)
    }
    /// The picture on a display or monitor.
    pub fn screen(&self, part: &str) -> Arc<board::Screen> {
        self.0.session().unwrap().1.live().screens[part].clone()
    }
    /// Everything that is said about a part or net, small notes and consequences too.
    pub fn findings(&self, about: &str) -> Vec<Value> {
        self.ask("findings", &json!({ "about": about, "all": true }))["findings"].as_array().unwrap().clone()
    }
    pub fn has_finding(&self, kind: &str, about: &str) -> bool {
        self.findings(about).iter().any(|finding| finding["kind"] == kind)
    }

    /// Starts a program with the board plugged in. The board can be used meanwhile.
    pub fn start(&self, program: &[String]) {
        self.ask("exec", &json!({ "program": program, "background": true }));
    }
    /// What that program prints until this text has come.
    pub fn hears(&self, text: &str) -> String {
        let told = self.ask("exec read", &json!({ "until": text, "seconds": 20 }));
        assert_eq!(told["found"], true, "{text}: {told}");
        told["output"].as_str().unwrap().to_owned()
    }
    /// The rest, up to its end. A program that watches the clock on the wall may sleep for much longer on the board.
    pub fn ends(&self) -> String {
        let told = self.ask("exec read", &json!({ "seconds": 1000 }));
        assert_eq!(told["exit_code"], 0, "{told}");
        told["output"].as_str().unwrap().to_owned()
    }
}

/// Runs a program with a board of its own plugged in. `blank`: without what the board file loads over USB.
pub fn exec(board: &Path, blank: bool, program: &[String]) -> Value {
    let given = json!({ "board": board, "blank": blank, "program": program });
    linked::register();
    Desk::new(Keep::Here, None).call("exec", given.as_object().unwrap().clone()).unwrap()
}
