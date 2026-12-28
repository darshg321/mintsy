//! The program as a person uses it: a board in the background, and commands from calls of their own.
#![allow(clippy::unwrap_used)]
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
/// The program with the library that it was compiled with, wherever its file lies.
fn bare(words: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_boardsim"));
    command.args(words).env("BOARDSIM_HOME", concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    command
}
fn program(words: &[&str]) -> Command {
    // the processor of the demo board, before anybody measures time: it takes up to a minute when it has changed
    static COMPILED: std::sync::Once = std::sync::Once::new();
    COMPILED.call_once(|| {
        let output = bare(&["parts", "build", "stm32f4"]).output().unwrap();
        assert!(output.status.success(), "{}", text(&output));
    });
    let mut command = bare(words);
    command.env("BOARDSIM_SESSIONS", sessions());
    command.env("XDG_STATE_HOME", sessions()); // the last boards of a person are no place for tests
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

    let loaded = json(&["load", demo, "--name", &name, "--paused", "--json"]);
    assert_eq!(
        (loaded["name"].as_str(), &loaded["library_lacks"]["missing"][0]["value"]),
        (Some(name.as_str()), &"XY1234".into())
    );
    assert_eq!(alive(&name), 1, "one program keeps the board");
    // each of these is a program of its own, and all see the same board
    ask(&["plug", "PC1", "--model", "UsbHost", "--wires", "VBUS=J1.A4", "--wires", "GND=J1.A1"]);
    ask(&["run", "0.02"]);
    assert!(ask(&["measure", "+3V3"])["volts"].as_f64().unwrap() > 3.2);
    let page = loaded["page"].as_str().unwrap();
    assert!(page.starts_with("http://"), "{page}");

    // a second one of the same name gets a number, and ends like the first
    let second = json(&["load", demo, "--name", &name, "--paused", "--json"]);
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
        let words = ["run", demo.to_str().unwrap(), "--name", name];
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
