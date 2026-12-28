//! What the tests share: bitstreams and the open tools.
#![allow(dead_code, clippy::unwrap_used)]
use std::path::{Path, PathBuf};
use std::process::Command;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

/// A program of the oss-cad-suite in `.tools`, or of the system. `None`, with a word, if there is none.
pub fn tool(name: &str) -> Option<PathBuf> {
    let own = root().join(".tools/oss-cad/oss-cad-suite/bin").join(name);
    let found = std::iter::once(own)
        .chain(std::env::split_paths(&std::env::var_os("PATH")?).map(|folder| folder.join(name)))
        .find(|path| path.exists());
    if found.is_none() {
        eprintln!("SKIPPED: there is no {name}");
    }
    found
}

/// All `.bit` files in `ECP5_BITSTREAMS`.
pub fn bitstreams() -> Option<Vec<PathBuf>> {
    let Some(folder) = std::env::var_os("ECP5_BITSTREAMS") else {
        eprintln!("SKIPPED: set ECP5_BITSTREAMS to a folder with .bit files");
        return None;
    };
    let mut files = Vec::new();
    let mut folders = vec![PathBuf::from(folder)];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "bit") {
                files.push(path);
            }
        }
    }
    files.sort();
    Some(files)
}

pub fn run(program: &Path, arguments: &[&str]) -> String {
    let output = Command::new(program).args(arguments).output().unwrap_or_else(|error| panic!("{program:?}: {error}"));
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{program:?} {arguments:?}\n{errors}");
    String::from_utf8(output.stdout).unwrap()
}

/// The text that `ecpunpack` makes of a bitstream.
pub fn output_of(unpack: &Path, file: &Path) -> String {
    run(unpack, &["--input", file.to_str().unwrap(), "--textcfg", "/dev/stdout"])
}

/// The numbers in the `R12C34` of a tile's name.
pub fn place(name: &str) -> (u8, u8) {
    let digits = |text: &str| text.chars().take_while(char::is_ascii_digit).collect::<String>();
    let found = name.match_indices('R').find_map(|(at, _)| {
        let row = digits(&name[at + 1..]);
        let column = digits(name[at + 1 + row.len()..].strip_prefix('C')?);
        Some((row.parse().ok()?, column.parse().ok()?))
    });
    found.unwrap_or_else(|| panic!("no place in {name}"))
}

pub struct Random(pub u64);

impl Random {
    /// `SplitMix64`.
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
}
