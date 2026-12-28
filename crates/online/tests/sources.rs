//! What also runs in a browser takes files, time and threads from `host` (`board::host` in models). With `std` it compiles and then
//! fails there: files cannot be read, a clock panics. So nobody has to remember that, this looks for it.
#![allow(clippy::unwrap_used)]
use std::path::{Path, PathBuf};

/// Whatever is linked into the page.
const CRATES: &[&str] = &[
    "crates/board",
    "crates/control",
    "crates/gui",
    "crates/kicad",
    "crates/kit",
    "crates/library",
    "crates/linked",
    "crates/loader",
    "crates/machine",
    "crates/parts",
    "crates/physics",
    "crates/project",
    "crates/review",
    "crates/usb",
    "library/models",
];
/// Not in the page, or only behind a check: compiling models, other programs, the cables of this computer, the start of the app.
const APART: &[&str] = &[
    "crates/loader/src/build.rs",
    "crates/loader/src/workshop.rs",
    "crates/control/src/guest.rs",
    "crates/control/src/wire.rs",
    "crates/control/src/commands/exec.rs",
    "crates/control/src/line.rs",
    "crates/usb/src/exec",
    "crates/usb/src/vhci.rs",
    "crates/usb/src/sleep.rs",
    "crates/usb/src/pace.rs",
    "crates/usb/src/watchdog.rs",
    "crates/gui/src/link.rs",
    "crates/gui/src/main.rs",
    "crates/gui/src/report.rs",
];
/// With what to write instead.
const WRONG: &[(&str, &str)] = &[
    ("std::fs::read", "host::fs"),
    ("std::fs::write", "host::fs"),
    ("std::fs::metadata", "host::fs"),
    ("std::fs::create_dir", "host::fs"),
    ("std::fs::remove", "host::fs"),
    ("std::fs::rename", "host::fs"),
    ("std::fs::File", "host::fs::File"),
    ("use std::fs;", "use host::fs;"),
    ("use std::fs::", "use host::fs::"),
    (".is_file()", "host::fs::is_file(path)"),
    (".is_dir()", "host::fs::is_dir(path)"),
    (".exists()", "host::fs::exists(path)"),
    (".canonicalize()", "host::fs::canonicalize(path)"),
    ("Instant::now()", "Instant of host::time"),
    ("SystemTime::now()", "SystemTime of host::time"),
    ("std::env::temp_dir", "host::temp_dir"),
    ("std::env::home_dir", "host::home_dir"),
    ("std::process::id", "host::process_id"),
    ("std::thread::sleep", "host::thread::sleep"),
];

fn collect(folder: &Path, found: &mut Vec<PathBuf>) {
    for item in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = item.path();
        let name = item.file_name().to_string_lossy().into_owned();
        if path.is_dir() && !["tests", "examples", "target", "browser"].contains(&name.as_str()) {
            collect(&path, found);
        } else if name.ends_with(".rs") && !name.ends_with("tests.rs") && name != "build.rs"
            || name == "build.rs" && folder.ends_with("src")
        {
            found.push(path);
        }
    }
}

#[test]
fn what_runs_in_a_browser_asks_host_and_not_std() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let mut files = Vec::new();
    CRATES.iter().for_each(|name| collect(&root.join(name), &mut files));
    assert!(files.len() > 200, "{}", files.len());
    let mut wrong = Vec::new();
    for file in files {
        let shown = file.strip_prefix(&root).unwrap().display().to_string();
        if APART.iter().any(|apart| shown.starts_with(apart)) {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        // the tests of a file are at its end, and run on a computer
        let text = text.split("#[cfg(test)]\nmod tests {").next().unwrap();
        let has_own_clock = ["host::time", "clock::Instant"].iter().any(|clock| text.contains(clock));
        for (index, line) in text.lines().enumerate().filter(|(_, line)| !line.trim_start().starts_with("//")) {
            for (use_of, instead) in WRONG {
                // the answer of `metadata` has methods of the same names, in both
                let is_about = ["about.is_", "meta.is_", "file_type()"].iter().any(|own| line.contains(own));
                // other things than files can exist
                let is_file = !use_of.contains("exists") || ["file", "folder", "path"].iter().any(|word| line.contains(word));
                let is_fine = use_of.contains("::now") && has_own_clock || use_of.starts_with('.') && is_about || !is_file;
                if line.contains(use_of) && !is_fine {
                    wrong.push(format!("{shown}:{}: {use_of}, better {instead}", index + 1));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "these do not work in a browser:\n{}", wrong.join("\n"));
}
