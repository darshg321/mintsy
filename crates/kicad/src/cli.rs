//! Runs `kicad-cli`, which owns the schematic format.
//!
//! It works on a copy: `kicad-cli` puts a lock file next to the project it opens, and a `.kicad_prl` if there is
//! none, even when it only exports. The user's project is never written to.
use anyhow::{Context, Result, bail};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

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
}
