//! What also runs in a browser takes files, time and threads from `host` (`board::host` in models). With `std` it compiles and then
//! fails there: files cannot be read, a clock panics. So nobody has to remember that, this looks for it.
#![allow(clippy::unwrap_used)]
use std::path::{Path, PathBuf};

/// Whatever is linked into the page.
const CRATES: &[&str] = &[
    "crates/board",
    "crates/circuit",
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
/// Only used behind a check: compiling models, real serial ports, the measurements of `--report`.
const APART: &[&str] =
    &["crates/loader/src/build.rs", "crates/loader/src/workshop.rs", "crates/control/src/line.rs", "crates/gui/src/report.rs"];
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

/// The files of a crate that a browser gets: those that its modules name, without the ones that only tests or Linux have.
fn collect(file: &Path, folder: &Path, found: &mut Vec<PathBuf>) {
    let Ok(text) = std::fs::read_to_string(file) else { return };
    found.push(file.to_owned());
    let mut condition = String::new();
    let mut path = None;
    for line in text.lines().map(str::trim) {
        if line.starts_with("#[path = ") {
            path = line.split('"').nth(1).map(str::to_owned);
        } else if line.starts_with("#[") {
            condition.push_str(line);
        } else {
            let words = line.trim_start_matches("pub(crate) ").trim_start_matches("pub ");
            let name = words.strip_prefix("mod ").and_then(|rest| rest.strip_suffix(';'));
            let is_apart = ["test", "target_os = \"linux\"", "not(target_arch = \"wasm32\")"]
                .iter()
                .any(|word| condition.contains(&format!("cfg({word})")) || condition.contains(&format!("cfg(all({word},")));
            if let Some(name) = name.filter(|_| !is_apart) {
                let own = file.parent().unwrap();
                match path.take() {
                    Some(path) => collect(&own.join(&path), &own.join(name), found),
                    None if folder.join(format!("{name}.rs")).is_file() => {
                        collect(&folder.join(format!("{name}.rs")), &folder.join(name), found);
                    }
                    None => collect(&folder.join(name).join("mod.rs"), &folder.join(name), found),
                }
            }
            condition.clear();
            path = None;
        }
    }
}

#[test]
fn what_runs_in_a_browser_asks_host_and_not_std() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap();
    let mut files = Vec::new();
    for name in CRATES {
        // the models are several crates in one folder
        let one = root.join(name).join("src");
        let all = std::fs::read_dir(root.join(name)).into_iter().flatten().flatten().map(|item| item.path().join("src"));
        for src in std::iter::once(one).chain(all).filter(|src| src.join("lib.rs").is_file()) {
            collect(&src.join("lib.rs"), &src, &mut files);
        }
    }
    assert!(files.len() > 200, "{}", files.len());
    let mut wrong = Vec::new();
    for file in files {
        let shown = file.strip_prefix(&root).unwrap().display().to_string();
        if APART.iter().any(|apart| shown.starts_with(apart)) {
            continue;
        }
        let text = std::fs::read_to_string(&file).unwrap();
        // the tests of a file are at its end, and run on a computer
        let tests = ["mod tests {", "pub mod tests {"].map(|start| text.find(&format!("#[cfg(test)]\n{start}")));
        let text = &text[..tests.into_iter().flatten().min().unwrap_or(text.len())];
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

/// Settings, caches and parts of whoever runs the tests are found through `host` alone, which keeps tests away from them; and a test that starts the
/// program does so with a folder of its own, in one place.
#[test]
fn nobody_finds_the_folders_of_the_user_alone() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").canonicalize().unwrap();
    let mut files = Vec::new();
    all_below(&crates, &mut files);
    assert!(files.len() > 300, "{}", files.len());
    // in pieces, or this file would be one of those that it looks for
    let folders = ["CONFIG", "CACHE", "STATE", "DATA"].map(|kind| format!("XDG_{kind}_HOME"));
    let program = ["CARGO_BIN", "EXE_boardsim"].join("_");
    // reads the program as a file
    let allowed = ["host/src/own.rs", "app/tests/common/mod.rs", "app/tests/base.rs"];
    let mut wrong = Vec::new();
    for file in files {
        let shown = file.strip_prefix(&crates).unwrap().display().to_string();
        let text = std::fs::read_to_string(&file).unwrap();
        for word in
            folders.iter().chain([&program]).filter(|word| text.contains(word.as_str()) && !allowed.contains(&shown.as_str()))
        {
            wrong.push(format!("crates/{shown}: {word}"));
        }
    }
    assert!(
        wrong.is_empty(),
        "use the folders of `host` (host/src/own.rs) and `common::boardsim` (app/tests/common):\n{}",
        wrong.join("\n")
    );
}
fn all_below(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(folder).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            all_below(&path, found);
        } else if path.extension().is_some_and(|own| own == "rs") {
            found.push(path);
        }
    }
}
