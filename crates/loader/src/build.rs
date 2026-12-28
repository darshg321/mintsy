//! Compiles the crate of a model, for people and agents who write one. The library's own come ready built.
use crate::sources::{Source, workspace};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Why there is no module. `output` is what the compiler had to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildError {
    pub message: String,
    pub output: String,
}
impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

/// Compiles a model and returns the file, which `find` loads from then on.
pub fn build(source: &Source) -> Result<PathBuf, BuildError> {
    let name = &source.name;
    let fail = |message: String| BuildError { message, output: String::new() };
    let Some(cargo) = cargo() else {
        return Err(fail(format!(
            "the model {name} has to be compiled, and this computer has no Rust compiler: install one from https://rustup.rs. Parts \
             without code of their own need none"
        )));
    };
    if workspace(&source.folder).is_none() {
        return Err(fail(format!("the model {name} has to be compiled, and the sources of BoardSim that it needs are not here")));
    }
    let target = source.store().join("target");
    let mut command = Command::new(cargo);
    command
        .current_dir(&source.folder)
        .args(["build", "--profile", "module", "--lib", "--package", name, "--target-dir"])
        .arg(&target);
    // what cargo tells programs that it runs itself is not meant for this one
    for (key, _) in std::env::vars_os().filter(|(key, _)| key.to_string_lossy().starts_with("CARGO_")) {
        command.env_remove(key);
    }
    let output = command.output().map_err(|error| fail(format!("the Rust compiler does not start: {error}")))?;
    let said = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        let first = said.lines().find(|line| line.starts_with("error")).unwrap_or("the compiler gave no reason");
        return Err(BuildError { message: format!("the model {name} does not compile: {first}"), output: said });
    }
    let made = target.join("module").join(format!("lib{}.so", name.replace('-', "_")));
    let file = source.file();
    put(&made, &file).map_err(|error| fail(format!("cannot write {}: {error}", file.display())))?;
    Ok(file)
}

fn cargo() -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let standard = std::env::home_dir().map(|home| home.join(".cargo/bin"));
    std::env::split_paths(&path).chain(standard).map(|folder| folder.join("cargo")).find(|cargo| cargo.is_file())
}

/// In one step, because another BoardSim may be loading it.
fn put(from: &Path, to: &Path) -> std::io::Result<()> {
    let folder = to.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(folder)?;
    let draft = folder.join(format!(".{}.new", std::process::id()));
    std::fs::copy(from, &draft)?;
    std::fs::rename(&draft, to)
}
