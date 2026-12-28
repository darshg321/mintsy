//! The computer goes to sleep. With a device in the virtual USB port it would not: the port's driver refuses
//! (`vhci_hcd_suspend`: "We have 1 active connection. Do not suspend."), and a laptop would stay awake with its lid closed. So
//! the devices leave when sleep is announced, and come back afterwards.
//!
//! systemd-logind announces it to everybody and waits for those who hold a lock of the kind "delay" (at most five seconds,
//! `InhibitDelayMaxSec`). Two programs do the talking, `gdbus` of GLib and `systemd-inhibit`. On a computer without them, a
//! board has to be unplugged by hand before the computer can sleep.
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// `$!` goes when the input ends, which is when this process ends in whatever way.
const MONITOR: &str = "gdbus monitor --system --dest org.freedesktop.login1 --object-path /org/freedesktop/login1 & cat; kill $!";
const LOCK: &str = "exec systemd-inhibit --what=sleep --mode=delay --who=boardsim --why='unplugs simulated boards' cat";

/// A program that runs until its input ends.
struct Helper(Child);

impl Helper {
    fn start(script: &str, output: Stdio) -> Option<Self> {
        let mut shell = Command::new("sh");
        shell.args(["-c", script]).stdin(Stdio::piped()).stdout(output).stderr(Stdio::null());
        shell.spawn().ok().map(Self)
    }
}
impl Drop for Helper {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        let _ = self.0.wait();
    }
}

pub(crate) struct Sleep {
    is_coming: Arc<AtomicBool>,
    lock_script: &'static str,
    /// While it is there, the computer waits before it sleeps.
    lock: Option<Helper>,
    _monitor: Option<Helper>,
}

impl Sleep {
    pub fn watch() -> Self {
        Self::with(MONITOR, LOCK)
    }
    fn with(monitor: &str, lock_script: &'static str) -> Self {
        let is_coming = Arc::new(AtomicBool::new(false));
        let mut monitor = Helper::start(monitor, Stdio::piped());
        if let Some(lines) = monitor.as_mut().and_then(|helper| helper.0.stdout.take()) {
            let flag = is_coming.clone();
            // ends with the monitor
            std::thread::spawn(move || {
                for line in BufReader::new(lines).lines().map_while(Result::ok) {
                    // "/org/freedesktop/login1: org.freedesktop.login1.Manager.PrepareForSleep (true,)"
                    if let Some((_, value)) = line.split_once(".PrepareForSleep (") {
                        flag.store(value.starts_with("true"), Ordering::Release);
                    }
                }
            });
        }
        Self { is_coming, lock_script, lock: Helper::start(lock_script, Stdio::null()), _monitor: monitor }
    }

    /// From the announcement until the computer is awake again.
    pub fn is_coming(&self) -> bool {
        self.is_coming.load(Ordering::Acquire)
    }
    /// The same for another thread.
    pub fn sign(&self) -> Arc<AtomicBool> {
        self.is_coming.clone()
    }
    /// The computer still waits for `let_go`.
    pub fn is_held(&self) -> bool {
        self.lock.is_some()
    }
    pub fn let_go(&mut self) {
        self.lock = None;
    }
    /// For the next time.
    pub fn hold(&mut self) {
        if self.lock.is_none() {
            self.lock = Helper::start(self.lock_script, Stdio::null());
        }
    }
}

#[cfg(test)]
impl Sleep {
    /// The announcement comes when `file` appears, and the end of the sleep when it goes.
    pub fn when(file: &std::path::Path) -> Self {
        let file = file.display();
        let say =
            |what: &str| format!("echo '/org/freedesktop/login1: org.freedesktop.login1.Manager.PrepareForSleep ({what},)'");
        let wait = |test: &str| format!("while [ {test} {file} ]; do sleep 0.01; done");
        let (sleeps, wakes) = (say("true"), say("false"));
        let script = format!("({}; {sleeps}; {}; {wakes}) & cat; kill $!", wait("! -e"), wait("-e"));
        Self::with(&script, "cat")
    }
}
