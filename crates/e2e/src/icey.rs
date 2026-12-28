//! What tests of Icey (`~/coding/icey`) share: its tools, its designs, built as its Makefiles do.
#![allow(clippy::unwrap_used)] // a test that cannot go on ends here
use crate::{board, scratch};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, PoisonError};

/// The project of the board, which is never written to, and its Python.
pub struct Project {
    pub firmware: PathBuf,
    pub python: PathBuf,
}

/// The project and its tools, or `None` with a word about what is not on this computer.
pub fn project() -> Option<Project> {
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

impl Project {
    /// Builds an example as its Makefile does, but outside of the project, which is never written to. Once for all tests: they
    /// run at the same time and would write the same files.
    pub fn build(&self, example: &str) -> Option<PathBuf> {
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
        let folder = scratch().join("icey").join(example);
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

    /// A script of the project with its arguments.
    pub fn tool(&self, words: &[&str]) -> Vec<String> {
        let script = self.firmware.join(words[0]);
        // without -B Python would write its cache into the project
        let start = [self.python.to_str().unwrap(), "-B", script.to_str().unwrap()].map(str::to_owned);
        start.into_iter().chain(words[1..].iter().map(|word| (*word).to_owned())).collect()
    }
}

pub fn printed(result: &Value) -> &str {
    result["output"].as_str().unwrap()
}

/// The board with another design, loaded over USB like the one of its board file.
pub fn with_design(name: &str, design: &Path) -> PathBuf {
    let folder = scratch();
    let (file, card) = (folder.join(format!("icey-{name}.toml")), folder.join(format!("icey-{name}-card")));
    // like the card in the real board, this one has files
    std::fs::create_dir_all(&card).unwrap();
    std::fs::write(card.join("HELLO.TXT"), "hello from the card\n").unwrap();
    let text = format!(
        "[board]\nextends = \"{}\"\nname = \"icey {name}\"\n[program.U2]\nfile = \"{}\"\nover = \"U6\"\n\
         pins = {{ cs = \"ADBUS3\", creset = \"ADBUS4\", cdone = \"ADBUS5\" }}\n\
         [plugs.SD1]\nparams = {{ size_mb = 64, folder = \"{}\" }}\n",
        board("icey/board.toml").display(),
        design.display(),
        card.display()
    );
    std::fs::write(&file, text).unwrap();
    file
}
