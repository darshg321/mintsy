//! Runs `kicad-cli`, which owns the schematic format.
//!
//! It works on a copy: `kicad-cli` puts a lock file next to the project it opens, and a `.kicad_prl` if there is
//! none, even when it only exports. The user's project is never written to.
use crate::sexpr;
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("boardsim-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir(&path).with_context(|| format!("cannot create {}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `$KICAD_CLI`, else `kicad-cli` on the PATH, else `~/.local/bin/kicad-cli`.
fn program() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("KICAD_CLI") {
        return Some(path.into());
    }
    let on_path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&on_path)
        .chain(std::env::home_dir().map(|home| home.join(".local/bin")))
        .map(|dir| dir.join("kicad-cli"))
        .find(|path| path.is_file())
}

/// Runs `kicad-cli` with these arguments. `folder` is a temporary one, for what it prints.
pub fn run_kicad(arguments: &[&OsStr], folder: &Path) -> Result<()> {
    let program = program().context("kicad-cli not found: install KiCad 8 or later, or set KICAD_CLI to its path")?;
    run(Command::new(&program).args(arguments), folder).with_context(|| format!("{} failed", program.display()))
}

/// What the program prints goes to a file and not through a pipe. The AppImage of `KiCad` leaves the server of its file
/// system running for as long as anybody uses it, and that holds on to the pipe: waiting for its end could take forever.
fn run(command: &mut Command, folder: &Path) -> Result<()> {
    let path = folder.join("printed.txt");
    let printed = std::fs::File::create(&path).with_context(|| format!("cannot write {}", path.display()))?;
    let status = command.stdin(Stdio::null()).stdout(printed.try_clone()?).stderr(printed).status()?;
    if !status.success() {
        bail!("{status}: {}", String::from_utf8_lossy(&std::fs::read(&path)?).trim());
    }
    Ok(())
}

/// The netlist of a schematic, in `KiCad`'s s-expression format.
pub fn export_netlist(schematic: &Path) -> Result<String> {
    if !schematic.is_file() {
        bail!("schematic {} does not exist", schematic.display());
    }
    let dir = TempDir::new()?;
    let copy = copy_project(schematic, &dir.0.join("project"))?;
    let output = dir.0.join("board.net");
    let arguments = ["sch", "export", "netlist", "--format", "kicadsexpr", "-o"].map(OsStr::new);
    run_kicad(&[&arguments[..], &[output.as_os_str(), copy.as_os_str()]].concat(), &dir.0)
        .with_context(|| format!("cannot export the netlist of {}", schematic.display()))?;
    std::fs::read_to_string(&output).with_context(|| format!("cannot read the netlist of {}", schematic.display()))
}

/// Copies a schematic, the sheets below it and its project file, keeping their places relative to each other.
/// Returns where the schematic went.
fn copy_project(schematic: &Path, into: &Path) -> Result<PathBuf> {
    let root = plain(&std::path::absolute(schematic)?);
    let mut files: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
    let mut waiting = vec![root.clone()];
    while let Some(path) = waiting.pop() {
        if files.contains_key(&path) {
            continue;
        }
        let bytes = std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
        let dir = path.parent().unwrap_or(Path::new("/"));
        // a sheet that is missing is for kicad-cli to complain about
        waiting.extend(sheets(&bytes).iter().map(|sheet| plain(&dir.join(sheet))).filter(|sheet| sheet.is_file()));
        files.insert(path, bytes);
    }
    // text variables used in component values live here
    let project = root.with_extension("kicad_pro");
    if let Ok(bytes) = std::fs::read(&project) {
        files.insert(project, bytes);
    }
    let mut top = root.parent().unwrap_or(Path::new("/"));
    while !files.keys().all(|path| path.starts_with(top)) {
        let Some(parent) = top.parent() else { break };
        top = parent;
    }
    for (path, bytes) in &files {
        let target = into.join(path.strip_prefix(top)?);
        std::fs::create_dir_all(target.parent().unwrap_or(into))?;
        std::fs::write(&target, bytes).with_context(|| format!("cannot write {}", target.display()))?;
    }
    Ok(into.join(root.strip_prefix(top)?))
}

/// File names of the sheets drawn on a schematic page.
fn sheets(page: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(page);
    let Ok(page) = sexpr::parse(&text) else { return Vec::new() };
    let properties = page.children("sheet").flat_map(|sheet| sheet.children("property"));
    // "Sheet file" up to KiCad 6
    let names = properties.filter(|p| matches!(p.arg(0), Some("Sheetfile" | "Sheet file")));
    names.filter_map(|p| p.arg(1)).map(str::to_owned).collect()
}

/// Resolves "." and ".." without following links, so a copied tree keeps its shape.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Like the AppImage: something stays behind and holds on to the output.
    #[test]
    fn does_not_wait_for_what_a_program_leaves_running() {
        let dir = TempDir::new().unwrap();
        let started = std::time::Instant::now();
        let shell = |script: &str| run(Command::new("sh").args(["-c", script]), &dir.0);
        shell("sleep 4 & exit 0").unwrap();
        let error = shell("sleep 4 & echo no such sheet >&2; exit 3").unwrap_err().to_string();
        assert!(started.elapsed().as_secs() < 3, "waited {:?}", started.elapsed());
        assert!(error.contains("3") && error.contains("no such sheet"), "{error}");
    }

    #[test]
    fn copies_sheets_in_and_beside_the_project() {
        let dir = TempDir::new().unwrap();
        let page = |sheet: &str| format!(r#"(kicad_sch (sheet (property "Sheetname" "x") (property "Sheetfile" "{sheet}")))"#);
        for (name, text) in [
            ("a/main.kicad_sch", page("sub/one.kicad_sch")),
            ("a/main.kicad_pro", "{}".to_owned()),
            ("a/sub/one.kicad_sch", page("../../shared/two.kicad_sch")),
            // includes itself and something that is not there
            ("shared/two.kicad_sch", page("two.kicad_sch") + &page("gone.kicad_sch")),
            ("a/unrelated.txt", String::new()),
        ] {
            let path = dir.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let into = dir.0.join("copy");
        let copy = copy_project(&dir.0.join("a/./main.kicad_sch"), &into).unwrap();
        assert_eq!(copy, into.join("a/main.kicad_sch"));
        for (name, copied) in [
            ("a/main.kicad_sch", true),
            ("a/main.kicad_pro", true),
            ("a/sub/one.kicad_sch", true),
            ("shared/two.kicad_sch", true),
            ("a/unrelated.txt", false),
        ] {
            assert_eq!(into.join(name).is_file(), copied, "{name}");
        }
    }
}
