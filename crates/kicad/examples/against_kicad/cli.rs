//! Runs `kicad-cli` and leaves nothing behind.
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
pub fn program() -> Option<PathBuf> {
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
