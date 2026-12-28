//! The program as a person uses it: a board in the background, and commands from calls of their own.
#![allow(clippy::unwrap_used)]
use serde_json::Value;
use std::os::unix::fs::DirBuilderExt;
use std::path::Path;
use std::process::{Command, Output};

fn boardsim(words: &[&str]) -> Output {
    // boards that somebody runs on this computer are none of our business
    let sessions = std::env::temp_dir().join(format!("boardsim-background-{}", std::process::id()));
    let _ = std::fs::DirBuilder::new().mode(0o700).create(&sessions);
    Command::new(env!("CARGO_BIN_EXE_boardsim")).args(words).env("BOARDSIM_SESSIONS", sessions).output().unwrap()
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

    let loaded = json(&["load", demo, "--name", &name, "--paused", "--no_usb", "--json"]);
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
    let second = json(&["load", demo, "--name", &name, "--paused", "--no_usb", "--json"]);
    let other = second["name"].as_str().unwrap().to_owned();
    assert_eq!(other, format!("{name}-2"));
    for board in [&name, &other] {
        assert!(boardsim(&["stop", board]).status.success());
        assert_eq!(alive(board), 0, "`stop` comes back when the program is gone");
    }
    let after = boardsim(&["measure", "GND", "--on", &name]);
    assert!(after.status.code() == Some(2) && text(&after).contains(&format!("no board called {name}")), "{}", text(&after));

    // a board that cannot be loaded leaves nothing behind and says why
    let bad = boardsim(&["load", "/nowhere/x.kicad_sch", "--no_usb", "--name", &name]);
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
