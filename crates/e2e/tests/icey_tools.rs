//! Icey with the tools and test scripts of its own project, unmodified. What each has to show is what the real board did:
//! "Evidence on hardware" in `firmware/README.md` of the project.
#![allow(clippy::unwrap_used)]
use control::{Desk, Keep};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, PoisonError};

struct Project {
    firmware: PathBuf,
    python: PathBuf,
}

/// The project and its tools, or `None` with a word about what is not on this computer.
fn project() -> Option<Project> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    let project = Project { firmware: home.join("coding/icey/firmware"), python: home.join(".local/share/icey/venv/bin/python") };
    for needed in [&project.firmware.join("tools/iceyprog.py"), &project.python] {
        if !needed.exists() {
            println!("skipped: {} is missing", needed.display());
            return None;
        }
    }
    Some(project)
}

fn boards() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards")
}

impl Project {
    /// Builds an example as its Makefile does, but outside of the project, which is never written to. Once for all tests: they
    /// run at the same time and would write the same files.
    fn build(&self, example: &str) -> Option<PathBuf> {
        static BUILT: Mutex<BTreeMap<String, Option<PathBuf>>> = Mutex::new(BTreeMap::new());
        let mut built = BUILT.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(done) = built.get(example) {
            return done.clone();
        }
        let design = self.build_now(example);
        built.insert(example.to_owned(), design.clone());
        design
    }
    fn build_now(&self, example: &str) -> Option<PathBuf> {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join("icey").join(example);
        std::fs::create_dir_all(&folder).unwrap();
        let (source, pins) = (self.firmware.join("examples").join(example).join("top.v"), self.firmware.join("icey.pcf"));
        let synth = format!("read_verilog {}; synth_ice40 -top top -json top.json", source.display());
        let pins = pins.to_str().unwrap();
        let place = ["-q", "--up5k", "--package", "sg48", "--json", "top.json", "--pcf", pins, "--asc", "top.asc"];
        for (tool, words) in
            [("yosys", &["-q", "-p", synth.as_str()][..]), ("nextpnr-ice40", &place), ("icepack", &["top.asc", "top.bin"])]
        {
            match Command::new(tool).args(words).current_dir(&folder).output() {
                Ok(done) => assert!(done.status.success(), "{tool}: {}", String::from_utf8_lossy(&done.stderr)),
                Err(error) => {
                    println!("skipped: {tool}: {error}");
                    return None;
                }
            }
        }
        Some(folder.join("top.bin"))
    }

    fn tool(&self, words: &[&str]) -> Vec<String> {
        let script = self.firmware.join(words[0]);
        // without -B Python would write its cache into the project
        let start = [self.python.to_str().unwrap(), "-B", script.to_str().unwrap()].map(str::to_owned);
        start.into_iter().chain(words[1..].iter().map(|word| (*word).to_owned())).collect()
    }
}

/// Runs a program with the board plugged in. The FPGA is empty, or has the design that a board file gives it.
fn exec(board: &Path, blank: bool, program: &[String]) -> Value {
    let given = json!({ "board": board, "blank": blank, "program": program });
    linked::register();
    Desk::new(Keep::Here, None).call("exec", given.as_object().unwrap().clone()).unwrap()
}
fn printed(result: &Value) -> &str {
    result["output"].as_str().unwrap()
}

/// The board with another design, loaded over USB like the one of its board file.
fn with_design(name: &str, design: &Path) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let (file, card) = (folder.join(format!("icey-{name}.toml")), folder.join(format!("icey-{name}-card")));
    // like the card in the real board, this one has files
    std::fs::create_dir_all(&card).unwrap();
    std::fs::write(card.join("HELLO.TXT"), "hello from the card\n").unwrap();
    let text = format!(
        "[board]\nextends = \"{}\"\nname = \"icey {name}\"\n[program.U2]\nfile = \"{}\"\nover = \"U6\"\n\
         pins = {{ cs = \"ADBUS3\", creset = \"ADBUS4\", cdone = \"ADBUS5\" }}\n\
         [plugs.SD1]\nparams = {{ size_mb = 64, folder = \"{}\" }}\n",
        boards().join("icey/board.toml").display(),
        design.display(),
        card.display()
    );
    std::fs::write(&file, text).unwrap();
    file
}

struct Session(Arc<Desk>);

impl Session {
    fn new(board: &Path, faults: &[&str]) -> Self {
        control::keep_apart();
        linked::register();
        let session = Self(Desk::new(Keep::Here, None));
        let name = format!("icey-{:?}-{}", std::thread::current().id(), std::process::id());
        session.ask("load", &json!({ "board": board, "faults": faults, "paused": true, "name": name }));
        session
    }
    fn ask(&self, command: &str, given: &Value) -> Value {
        let answer = self.0.call(command, given.as_object().unwrap().clone());
        answer.unwrap_or_else(|error| panic!("{command} {given}: {error}"))
    }
    fn state(&self) -> Value {
        self.ask("state", &json!({}))
    }
}

#[test]
fn the_projects_tool_fills_the_fpga() {
    let Some(project) = project() else { return };
    let Some(blink) = project.build("blink") else { return };
    let result = exec(&boards().join("icey"), true, &project.tool(&["tools/iceyprog.py", "sram", blink.to_str().unwrap()]));
    assert!(printed(&result).contains("CDONE = 1 -> configured") && result["exit_code"] == 0, "{result}");
    let state = &result["state"];
    assert_eq!((&state["processors"]["U2"]["state"], &state["leds"]["LED2"]), (&json!("configured"), &json!("off")), "{state}");

    // LED1 blinks and the RGB LED goes through its colours
    // another design takes the way of the one in the board file, over U6
    let session = Session::new(&boards().join("icey"), &[]);
    session.ask("program", &json!({ "processor": "U2", "file": blink }));
    let (mut first, mut colours) = (Vec::new(), Vec::new());
    for _ in 0..60 {
        session.ask("run", &json!({ "seconds": 0.05 }));
        let leds = session.state()["leds"].take();
        for (seen, now) in [(&mut first, &leds["LED1"]), (&mut colours, &leds["LED4"])] {
            if !seen.contains(now) {
                seen.push(now.clone());
            }
        }
    }
    assert_eq!(first.len(), 2, "LED1: {first:?}");
    assert!(colours.len() >= 3, "LED4: {colours:?}");
}

#[test]
fn stock_iceprog_does_not_know_this_board() {
    let Some(project) = project() else { return };
    let Some(blink) = project.build("blink") else { return };
    let program = ["iceprog", "-S", blink.to_str().unwrap()].map(str::to_owned);
    if Command::new("iceprog").arg("--help").output().is_err() {
        return println!("skipped: iceprog is missing");
    }
    let result = exec(&boards().join("icey"), true, &program);
    assert_ne!(result["state"]["processors"]["U2"]["state"], "configured", "{result}");
    assert_ne!(result["state"]["leds"]["LED2"], "off", "{result}");
}

#[test]
fn the_flash_can_be_written_but_the_fpga_never_boots_from_it() {
    let Some(project) = project() else { return };
    let Some(blink) = project.build("blink") else { return };
    let board = boards().join("icey");
    assert!(printed(&exec(&board, true, &project.tool(&["tools/iceyprog.py", "id"]))).contains("ef 40 18"));
    let result = exec(&board, true, &project.tool(&["tools/iceyprog.py", "flash", blink.to_str().unwrap()]));
    assert!(printed(&result).contains("verify: OK"), "{result}");

    // the same image in the flash from the start: the FPGA asks for it and does not understand the answer
    let boots = |faults: &[&str]| {
        let session = Session::new(&board, faults);
        session.ask("program", &json!({ "processor": "U2", "file": blink, "into": "U4" }));
        session.ask("run", &json!({ "seconds": 1.0 }));
        (session.state()["processors"]["U2"]["state"] == "configured", session.ask("findings", &json!({ "about": "U2" })))
    };
    let (running, findings) = boots(&[]);
    assert!(!running);
    let kinds: Vec<&str> = findings["findings"].as_array().unwrap().iter().filter_map(|f| f["kind"].as_str()).collect();
    assert!(kinds.iter().any(|kind| ["signal", "silent", "program"].contains(kind)), "nothing is said about U2: {findings}");
    // the board is right in everything else: with the two data lines exchanged it boots
    assert!(boots(&["swap U4.5 U4.2"]).0);
}

#[test]
fn a_design_talks_to_the_computer() {
    let Some(project) = project() else { return };
    let Some(uart) = project.build("uart_flash") else { return };
    let result = exec(&with_design("uart", &uart), false, &project.tool(&["examples/uart_flash/test.py"]));
    for wanted in ["b'hello world'", "button   : b'1'"] {
        assert!(printed(&result).contains(wanted), "{wanted}: {result}");
    }
}

/// The serial side of the USB chip rests on the wires of the flash, and gives way to the FPGA.
#[test]
fn a_design_reads_the_flash_beside_the_usb_chip() {
    let Some(project) = project() else { return };
    let Some(uart) = project.build("uart_flash") else { return };
    let result = exec(&with_design("uart-id", &uart), false, &project.tool(&["examples/uart_flash/test.py"]));
    assert!(printed(&result).contains("ef 40 18 (expect ef 40 18)"), "{result}");
}

/// A bitstream goes into the flash over USB, then the FPGA reads it with one data line and with four. README: "quad read matches
/// single read", 5.97 against 1.50 MB/s. An empty flash would pass the comparison too, so its first bytes count.
#[test]
fn a_design_reads_from_the_flash_what_the_computer_wrote() {
    let Some(project) = project() else { return };
    let Some(reader) = project.build("flashtest") else { return };
    let step = |words: &[&str]| project.tool(words).join(" ");
    let image = reader.to_str().unwrap();
    let steps = [
        step(&["tools/iceyprog.py", "flash", image]),
        step(&["tools/iceyprog.py", "sram", image]),
        step(&["examples/flashtest/flashtest.py"]),
    ];
    let shell = ["sh".to_owned(), "-c".to_owned(), steps.join(" && ")];
    let result = exec(&with_design("flash", &reader), false, &shell);
    let text = printed(&result);
    for wanted in ["verify: OK", "ef 40 18 (W25Q128JV", "preamble at 0x0: present", "5.97 MB/s", "PASS"] {
        assert!(text.contains(wanted), "{wanted}: {result}");
    }
}

#[test]
fn a_design_finds_the_usb_host_chip() {
    let Some(project) = project() else { return };
    // built anew: the one in the project is older than its source
    let Some(bridge) = project.build("hwtest") else { return };
    let bus = exec(&with_design("bus", &bridge), false, &project.tool(&["examples/hwtest/hwtest.py", "bus"]));
    assert!(printed(&bus).contains("0x13") && !printed(&bus).contains('✘'), "MAX3421E: {bus}");
}

#[test]
fn a_design_uses_the_card() {
    let Some(project) = project() else { return };
    let Some(bridge) = project.build("hwtest") else { return };
    let board = with_design("card", &bridge);
    for (test, wanted) in [("sd", "FAT32"), ("sdwrite", "✔")] {
        let result = exec(&board, false, &project.tool(&["examples/hwtest/hwtest.py", test]));
        assert!(printed(&result).contains(wanted) && !printed(&result).contains('✘'), "{test}: {result}");
    }
}
