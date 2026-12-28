//! Runs `kicad-cli`, which owns the schematic format.
//!
//! It works on a copy: `kicad-cli` puts a lock file next to the project it opens, and a `.kicad_prl` if there is
//! none, even when it only exports. The user's project is never written to.
use crate::sexpr;
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::sleep;
use std::time::{Duration, Instant};

/// How long a program may run, and how long what it started may stay after its end.
#[derive(Clone, Copy)]
struct Limits {
    run: Duration,
    stay: Duration,
}
/// The largest boards take a few seconds, a computer that is busy with other things several times that. The `AppImage` of
/// `KiCad` needs half a second to unmount itself.
const LIMITS: Limits = Limits { run: Duration::from_secs(180), stay: Duration::from_secs(10) };
const LOOK: Duration = Duration::from_millis(20);
/// Folder for netlists that need not be exported twice. `.cargo/config.toml` sets it, so that tests share them. A newer
/// `KiCad` is not noticed there, so nobody else should.
const CACHE: &str = "BOARDSIM_NETLISTS";

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Result<Self> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("boardsim-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        fs::create_dir(&path).with_context(|| format!("cannot create {}", path.display()))?;
        Ok(Self(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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

/// Runs `kicad-cli` with these arguments and waits for its end. `folder` is a temporary one of the caller.
pub fn run_kicad(arguments: &[&OsStr], folder: &Path) -> Result<()> {
    let program = program().context("kicad-cli not found: install KiCad 8 or later, or set KICAD_CLI to its path")?;
    run(Command::new(&program).args(arguments), folder, LIMITS).with_context(|| format!("{} failed", program.display()))
}

/// Leaves nothing behind. As an `AppImage` `KiCad` starts a server for the file system it is on. By default all runs share
/// it, and it stays for as long as anybody uses it and then some seconds. Here every run gets its own, in its own folder,
/// which is gone when this returns.
///
/// What the program prints goes to a file: the server would hold on to a pipe, and waiting for its end could take forever.
fn run(command: &mut Command, folder: &Path, limits: Limits) -> Result<()> {
    let own = folder.join("tmp");
    fs::create_dir_all(&own).with_context(|| format!("cannot create {}", own.display()))?;
    let own = own.canonicalize()?;
    let path = folder.join("printed.txt");
    let printed = File::create(&path).with_context(|| format!("cannot write {}", path.display()))?;
    command.env("TMPDIR", &own).env("REUSE_CHECK_DELAY", "0"); // where to mount, and to look for other users only once
    command.stdin(Stdio::null()).stdout(printed.try_clone()?).stderr(printed).process_group(0);
    let mut running = Running { child: command.spawn()?, folder: own, stay: limits.stay };
    let started = Instant::now();
    let status = loop {
        match running.child.try_wait()? {
            Some(status) => break status,
            None if started.elapsed() > limits.run => bail!("it did not end within {} s and was stopped", limits.run.as_secs()),
            None => sleep(LOOK),
        }
    };
    drop(running);
    if !status.success() {
        bail!("{status}: {}", String::from_utf8_lossy(&fs::read(&path)?).trim());
    }
    Ok(())
}

/// A program, and the folder in which it and everything it starts work and mount things.
struct Running {
    child: Child,
    folder: PathBuf,
    stay: Duration,
}

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            // the program may be a script or an AppImage, which run the real one as their child
            kill(&format!("-{}", self.child.id()));
            let _ = self.child.wait();
        }
        self.wait_for_the_rest(self.stay);
        for mount in mounts_in(&self.folder) {
            let _ = Command::new("fusermount").arg("-u").arg(mount).stderr(Stdio::null()).status();
        }
        let left = processes_in(&self.folder);
        if !left.is_empty() {
            for process in &left {
                kill(process);
            }
            self.wait_for_the_rest(Duration::from_secs(2));
        }
    }
}

impl Running {
    fn wait_for_the_rest(&self, limit: Duration) {
        let started = Instant::now();
        while !(mounts_in(&self.folder).is_empty() && processes_in(&self.folder).is_empty()) && started.elapsed() < limit {
            sleep(LOOK);
        }
    }
}

/// A process, or with a minus sign a group of them.
fn kill(process: &str) {
    let _ = Command::new("kill").args(["-KILL", "--", process]).stderr(Stdio::null()).status();
}

/// File systems mounted somewhere in this folder.
fn mounts_in(folder: &Path) -> Vec<PathBuf> {
    let mounts = fs::read_to_string("/proc/self/mounts").unwrap_or_default();
    let places = mounts.lines().filter_map(|line| line.split(' ').nth(1)).map(PathBuf::from);
    places.filter(|place| place.starts_with(folder)).collect()
}

/// Processes that `run` started, directly or not: only those have this folder for their temporary files. One that is
/// ending has no environment any more.
fn processes_in(folder: &Path) -> Vec<String> {
    let mark = [b"TMPDIR=", folder.as_os_str().as_bytes()].concat();
    let is_ours = |process: &fs::DirEntry| {
        fs::read(process.path().join("environ")).is_ok_and(|all| all.split(|byte| *byte == 0).any(|entry| entry == mark))
    };
    let all = fs::read_dir("/proc").into_iter().flatten().flatten();
    all.filter(is_ours).map(|process| process.file_name().to_string_lossy().into_owned()).collect()
}

/// The netlist of a schematic, in `KiCad`'s s-expression format.
pub fn export_netlist(schematic: &Path) -> Result<String> {
    if !schematic.is_file() {
        bail!("schematic {} does not exist", schematic.display());
    }
    let project = Project::read(schematic)?;
    let cached = std::env::var_os(CACHE).map(|folder| PathBuf::from(folder).join(project.cache_name()));
    if let Some(text) = cached.as_ref().and_then(|path| fs::read_to_string(path).ok()) {
        return Ok(text);
    }
    let dir = TempDir::new()?;
    let copy = project.copy_into(&dir.0.join("project"))?;
    let output = dir.0.join("board.net");
    let arguments = ["sch", "export", "netlist", "--format", "kicadsexpr", "-o"].map(OsStr::new);
    run_kicad(&[&arguments[..], &[output.as_os_str(), copy.as_os_str()]].concat(), &dir.0)
        .with_context(|| format!("cannot export the netlist of {}", schematic.display()))?;
    let text = fs::read_to_string(&output).with_context(|| format!("no netlist of {}", schematic.display()))?;
    if let Some(path) = cached {
        keep(&path, &text).with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(text)
}

/// Other tests may read or write the same file at this moment, so it appears in one piece.
fn keep(path: &Path, text: &str) -> Result<()> {
    let draft = path.with_extension(format!("{}.{:?}", std::process::id(), std::thread::current().id()));
    fs::create_dir_all(path.parent().unwrap_or(Path::new(".")))?;
    fs::write(&draft, text)?;
    Ok(fs::rename(draft, path)?)
}

/// A schematic, the sheets below it and its project file.
struct Project {
    /// By their place below a common folder.
    files: BTreeMap<PathBuf, Vec<u8>>,
    schematic: PathBuf,
}

impl Project {
    fn read(schematic: &Path) -> Result<Self> {
        let root = plain(&std::path::absolute(schematic)?);
        let mut files: BTreeMap<PathBuf, Vec<u8>> = BTreeMap::new();
        let mut waiting = vec![root.clone()];
        while let Some(path) = waiting.pop() {
            if files.contains_key(&path) {
                continue;
            }
            let bytes = fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            let dir = path.parent().unwrap_or(Path::new("/"));
            // a sheet that is missing is for kicad-cli to complain about
            waiting.extend(sheets(&bytes).iter().map(|sheet| plain(&dir.join(sheet))).filter(|sheet| sheet.is_file()));
            files.insert(path, bytes);
        }
        // text variables used in component values live here
        let project = root.with_extension("kicad_pro");
        if let Ok(bytes) = fs::read(&project) {
            files.insert(project, bytes);
        }
        let mut top = root.parent().unwrap_or(Path::new("/"));
        while !files.keys().all(|path| path.starts_with(top)) {
            let Some(parent) = top.parent() else { break };
            top = parent;
        }
        let below = |path: &Path| path.strip_prefix(top).map(Path::to_owned);
        let schematic = below(&root)?;
        let files = files.into_iter().map(|(path, bytes)| Ok((below(&path)?, bytes))).collect::<Result<_>>()?;
        Ok(Self { files, schematic })
    }

    /// Another name for every other content.
    fn cache_name(&self) -> String {
        let mut hasher = DefaultHasher::new();
        (&self.files, &self.schematic).hash(&mut hasher);
        let name = self.schematic.file_stem().unwrap_or_default().to_string_lossy();
        format!("{name}-{:016x}.net", hasher.finish())
    }

    /// Returns where the schematic went.
    fn copy_into(&self, folder: &Path) -> Result<PathBuf> {
        for (path, bytes) in &self.files {
            let target = folder.join(path);
            fs::create_dir_all(target.parent().unwrap_or(folder))?;
            fs::write(&target, bytes).with_context(|| format!("cannot write {}", target.display()))?;
        }
        Ok(folder.join(&self.schematic))
    }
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

    fn shell(script: &str, dir: &TempDir) -> Result<()> {
        let limits = Limits { run: Duration::from_millis(1500), stay: Duration::from_millis(300) };
        run(Command::new("sh").args(["-c", script]), &dir.0, limits)
    }
    fn assert_nothing_left(dir: &TempDir) {
        let own = dir.0.join("tmp").canonicalize().unwrap();
        assert_eq!((mounts_in(&own), processes_in(&own)), (vec![], vec![]));
    }

    /// Like the `AppImage`: something stays behind and holds on to the output.
    #[test]
    fn ends_what_a_program_leaves_running() {
        let dir = TempDir::new().unwrap();
        let started = Instant::now();
        shell("sleep 60 & exit 0", &dir).unwrap();
        assert_nothing_left(&dir);
        let error = shell("setsid sleep 60 & echo no such sheet >&2; exit 3", &dir).unwrap_err().to_string();
        assert_nothing_left(&dir);
        assert!(error.contains('3') && error.contains("no such sheet"), "{error}");
        assert!(started.elapsed().as_secs() < 20, "waited {:?}", started.elapsed());
    }

    #[test]
    fn a_program_that_hangs_is_stopped_with_its_children() {
        let dir = TempDir::new().unwrap();
        let error = shell("sleep 60 & wait", &dir).unwrap_err().to_string();
        assert!(error.contains("was stopped"), "{error}");
        assert_nothing_left(&dir);
    }

    /// With an `AppImage` this is what fails when its server is shared with others or stays.
    #[test]
    fn kicad_leaves_nothing_behind() {
        if program().is_none() {
            eprintln!("skipped: no kicad-cli");
            return;
        }
        let dir = TempDir::new().unwrap();
        run_kicad(&[OsStr::new("version")], &dir.0).unwrap();
        assert_nothing_left(&dir);
        assert!(!fs::read_to_string(dir.0.join("printed.txt")).unwrap().trim().is_empty(), "it did run");
    }

    #[test]
    fn another_content_has_another_name() {
        let name = |text: &str| {
            let files = BTreeMap::from([(PathBuf::from("a.kicad_sch"), text.as_bytes().to_vec())]);
            Project { files, schematic: "a.kicad_sch".into() }.cache_name()
        };
        assert_eq!(name("one"), name("one"));
        assert_ne!(name("one"), name("two"));
        assert!(name("one").starts_with("a-"));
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
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let into = dir.0.join("copy");
        let copy = Project::read(&dir.0.join("a/./main.kicad_sch")).unwrap().copy_into(&into).unwrap();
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
