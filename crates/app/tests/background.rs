//! The program as a person uses it: a board in the background, and commands from calls of their own.
#![allow(clippy::unwrap_used)]
mod common;
use serde_json::Value;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

/// Boards that somebody runs on this computer are none of our business.
fn sessions() -> PathBuf {
    let sessions = std::env::temp_dir().join(format!("boardsim-background-{}", std::process::id()));
    let _ = std::fs::DirBuilder::new().mode(0o700).create(&sessions);
    sessions
}
fn program(words: &[&str]) -> Command {
    // the processor of the demo board, before anybody measures time: it takes up to a minute when it has changed
    static COMPILED: std::sync::Once = std::sync::Once::new();
    COMPILED.call_once(|| {
        let output = common::boardsim(&sessions(), &["parts", "build", "stm32"]).output().unwrap();
        assert!(output.status.success(), "{}", text(&output));
    });
    let mut command = common::boardsim(&sessions(), words);
    command.env("BOARDSIM_SESSIONS", sessions());
    command
}
fn boardsim(words: &[&str]) -> Output {
    program(words).output().unwrap()
}
fn text(output: &Output) -> String {
    [String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)].concat()
}
fn json(words: &[&str]) -> Value {
    let output = boardsim(words);
    assert!(output.status.success(), "{words:?}: {}", text(&output));
    serde_json::from_slice(&output.stdout).unwrap()
}
/// Programs with this word on their command line, apart from this test.
fn alive(word: &str) -> usize {
    let programs = std::fs::read_dir("/proc").unwrap().flatten();
    let is_it = |entry: &std::fs::DirEntry| {
        let line = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        line.split(|byte| *byte == 0).any(|own| own == word.as_bytes())
    };
    programs.filter(is_it).count()
}

/// The program that has the board of this name.
fn keeper(name: &str) -> u32 {
    let programs = std::fs::read_dir("/proc").unwrap().flatten();
    let is_it = |entry: &std::fs::DirEntry| {
        let line = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        line.split(|byte| *byte == 0).any(|own| own == name.as_bytes())
    };
    programs.filter(is_it).find_map(|entry| entry.file_name().to_str()?.parse().ok()).unwrap()
}

#[test]
fn a_board_in_the_background() {
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/demo/demo.net");
    let (demo, name) = (demo.to_str().unwrap(), format!("test-background-{}", std::process::id()));
    let on = |words: &[&str]| -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).chain(["--on".into(), name.clone(), "--json".into()]).collect()
    };
    let ask = |words: &[&str]| {
        let words = on(words);
        json(&words.iter().map(String::as_str).collect::<Vec<_>>())
    };

    let loaded = json(&["load", demo, "--name", &name, "--paused", "--no_usb", "--temporary", "--json"]);
    assert_eq!(
        (loaded["name"].as_str(), &loaded["library_lacks"]["missing"][0]["value"]),
        (Some(name.as_str()), &"XY1234".into())
    );
    assert_eq!(alive(&name), 1, "one program keeps the board");
    // each of these is a program of its own, and all see the same board
    ask(&["plug", "PC1", "--model", "UsbHost", "--wires", "VBUS=J1.A4", "--wires", "GND=J1.A1"]);
    ask(&["run", "0.02"]);
    assert!(ask(&["measure", "+3V3"])["volts"].as_f64().unwrap() > 3.2);
    // it is reached through a socket of this computer only: nothing listens on the network
    let keeper = keeper(&name);
    let inodes = |file: &str| std::fs::read_to_string(format!("/proc/{keeper}/net/{file}")).unwrap_or_default();
    let listening = [inodes("tcp"), inodes("tcp6")].concat();
    let own: Vec<String> = std::fs::read_dir(format!("/proc/{keeper}/fd"))
        .unwrap()
        .flatten()
        .filter_map(|fd| {
            let link = std::fs::read_link(fd.path()).ok()?.to_string_lossy().into_owned();
            Some(link.strip_prefix("socket:[")?.strip_suffix(']')?.to_owned())
        })
        .collect();
    assert!(!own.is_empty(), "the socket for the commands");
    let is_own = |line: &&str| line.split_whitespace().nth(9).is_some_and(|inode| own.iter().any(|own| own == inode));
    assert_eq!(listening.lines().find(is_own), None);

    // a second one of the same name gets a number, and ends like the first
    let second = json(&["load", demo, "--name", &name, "--paused", "--no_usb", "--temporary", "--json"]);
    let other = second["name"].as_str().unwrap().to_owned();
    assert_eq!(other, format!("{name}-2"));
    for board in [&name, &other] {
        assert!(boardsim(&["stop", board]).status.success());
        assert_eq!(alive(board), 0, "`stop` comes back when the program is gone");
    }
    let after = boardsim(&["measure", "GND", "--on", &name]);
    assert!(after.status.code() == Some(2) && text(&after).contains(&format!("no board called {name}")), "{}", text(&after));

    // a board that cannot be loaded leaves nothing behind and says why
    let bad = boardsim(&["load", "/nowhere/x.kicad_sch", "--name", &name]);
    assert!(bad.status.code() == Some(2) && text(&bad).contains("/nowhere/x.kicad_sch"), "{}", text(&bad));
    assert_eq!(alive(&name), 0);
}

#[test]
fn check_judges_with_its_exit_code() {
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/demo/demo.net");
    let output = boardsim(&["check", demo.to_str().unwrap(), "--faults", "short +3V3 GND", "--json"]);
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(output.status.code(), Some(i32::from(result["good"] == false)));
    assert!(text(&boardsim(&["help", "measure"])).contains("boardsim measure AT [--against AGAINST]"));
    assert!(text(&boardsim(&["mesure"])).contains("did you mean measure"));
}

#[test]
fn ctrl_c_ends_a_board_in_order() {
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/demo/demo.net");
    for (signal, name) in [("INT", "test-ctrl-c"), ("TERM", "test-kill")] {
        let words = ["run", demo.to_str().unwrap(), "--name", name, "--temporary", "--no_usb"];
        let mut board = program(&words).stdout(Stdio::null()).spawn().unwrap();
        let (socket, start) = (sessions().join(format!("{name}.sock")), Instant::now());
        let wait = || {
            assert!(start.elapsed() < Duration::from_secs(60), "{signal}");
            std::thread::sleep(Duration::from_millis(10));
        };
        while !socket.exists() || !text(&boardsim(&["state", "--on", name])).contains("time") {
            wait();
        }
        assert!(Command::new("kill").args(["-s", signal, &board.id().to_string()]).status().unwrap().success());
        let ended = loop {
            if let Some(status) = board.try_wait().unwrap() {
                break status;
            }
            wait();
        };
        assert!(ended.success() && !socket.exists(), "{signal}: {ended}");
    }
}

/// A board file whose program somebody has yet to build is worth a look all the same.
#[test]
fn a_board_runs_without_a_program_that_is_missing() {
    let folder = std::env::temp_dir().join(format!("boardsim-no-program-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/demo/demo.net");
    let file = "file = \"build/blink.bin\"\nbuild = \"make blink\"";
    let board = format!("[board]\nschematic = \"{}\"\n[program.U1]\n{file}\n", demo.display());
    std::fs::write(folder.join("board.toml"), board).unwrap();
    let result = boardsim(&["test", folder.to_str().unwrap(), "--seconds", "0.01", "--json"]);
    std::fs::remove_dir_all(&folder).unwrap();
    let result: Value = serde_json::from_slice(&result.stdout).unwrap_or_else(|_| panic!("{}", text(&result)));
    let says = |finding: &Value| {
        let message = finding["message"].as_str().unwrap();
        finding["kind"] == "program" && message.contains("build/blink.bin") && message.contains("Make it with: make blink")
    };
    assert!(result["findings"].as_array().unwrap().iter().any(says) && result["good"] == false, "{result}");
}

/// Switches a board off and removes its folder, also when a test fails.
struct Clean(String, PathBuf);
impl Drop for Clean {
    fn drop(&mut self) {
        boardsim(&["stop", &self.0]);
        let _ = std::fs::remove_dir_all(&self.1);
    }
}

/// A project belongs to one session. Whoever comes later sees that one, also when both come at once, and a program that is killed
/// loses nothing but the last seconds.
#[test]
fn one_project_one_session() {
    let demo = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/demo/demo.net");
    let folder = std::env::temp_dir().join(format!("boardsim-one-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    let name = format!("solo-{}", std::process::id());
    let _clean = Clean(name.clone(), folder.clone());
    let (demo, place, solo) = (demo.to_str().unwrap(), folder.join(&name), name.as_str());
    let place = place.to_str().unwrap();
    let refused = boardsim(&["load", demo]);
    assert!(
        refused.status.code() == Some(2) && text(&refused).contains("no project yet") && !folder.exists(),
        "{}",
        text(&refused)
    );

    let load = || {
        program(&["load", demo, "--project", place, "--paused", "--no_usb", "--json"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    };
    let both = [load().unwrap(), load().unwrap()].map(|child| child.wait_with_output().unwrap());
    let answers = both.map(|output| {
        assert!(output.status.success(), "{}", text(&output));
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    });
    assert_eq!((&answers[0]["name"], &answers[1]["name"]), (&solo.into(), &solo.into()));
    assert_eq!(answers.iter().filter(|answer| answer["attached"] == true).count(), 1, "{answers:?}");
    assert_eq!(json(&["load", solo, "--json"])["attached"], true, "by its name as well");
    assert!(text(&boardsim(&["project", "delete", solo])).contains("`stop` it first"));

    json(&["fault", "value R2 100", "--on", solo, "--json"]);
    json(&["plug", "PC1", "--model", "UsbHost", "--wires", "VBUS=J1.A4", "--wires", "GND=J1.A1", "--on", solo, "--json"]);
    json(&["run", "0.05", "--on", solo, "--json"]);
    // the state is looked at once per second, by whatever happens then
    let (state, start) = (folder.join(&name).join("state.toml"), Instant::now());
    while !std::fs::read_to_string(&state).unwrap().contains("value R2 100") {
        assert!(start.elapsed() < Duration::from_secs(60));
        json(&["run", "0.001", "--on", solo, "--json"]);
    }
    let keeper = std::fs::read_dir("/proc").unwrap().flatten().find(|entry| {
        let line = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let mut words = line.split(|byte| *byte == 0);
        words.nth(1) == Some(b"serve") && words.next() == Some(solo.as_bytes())
    });
    let keeper = keeper.unwrap().file_name().into_string().unwrap();
    assert!(Command::new("kill").args(["-9", &keeper]).status().unwrap().success());
    while alive(solo) > 0 {
        assert!(start.elapsed() < Duration::from_secs(60));
        std::thread::sleep(Duration::from_millis(5));
    }
    let again = json(&["load", demo, "--paused", "--no_usb", "--json"]);
    assert_eq!((&again["faults"][0], &again["plugs"]["PC1"]), (&"value R2 100".into(), &"UsbHost".into()), "{again}");
    json(&["stop", solo, "--json"]);
}
