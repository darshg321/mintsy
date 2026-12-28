//! How a test starts the program: with folders of its own for all that it keeps. Without them the program stops, see `host::APART`.
use std::path::Path;
use std::process::Command;

/// `home`: settings, parts, caches and notes go below this one, as they would below the home folder of a person.
pub fn boardsim(home: &Path, words: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_boardsim"));
    // the library that it was compiled with, wherever its file lies
    command.args(words).env("BOARDSIM_APART", home).env("BOARDSIM_HOME", concat!(env!("CARGO_MANIFEST_DIR"), "/../.."));
    command
}
