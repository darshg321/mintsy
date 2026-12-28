//! The few system calls of Linux that `boardsim exec` needs and the standard library does not have.
//!
//! This is the only crate with `unsafe` in it, for want of another way to call the kernel. It holds no simulator logic:
//! each function is one call, or a short row of them, behind a safe interface.
#![cfg(target_os = "linux")]
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod gate;
mod jail;
mod serial;
mod terminal;
mod trap;
mod watch;

pub use gate::Gate;
pub use jail::Jail;
pub use serial::SerialPort;
pub use terminal::Terminal;
pub use trap::{Answer, Call, Listener};
pub use watch::{Seen, Watch};

/// Error numbers a device answers with.
pub mod error {
    pub use libc::{EAGAIN, EBUSY, EFAULT, EINVAL, EIO, ENODATA, ENODEV, ENOENT, ENOTTY, EPIPE, ESHUTDOWN, ESRCH, ETIMEDOUT};
}
/// System calls that a `Jail` can stop at, by number.
pub mod call {
    pub use libc::{
        SYS_clock_nanosleep as CLOCK_NANOSLEEP, SYS_epoll_ctl as EPOLL_CTL, SYS_ioctl as IOCTL, SYS_nanosleep as NANOSLEEP,
    };
}

use std::io;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The result of a system call that returns -1 for an error.
fn check(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
}

/// Time of one of the kernel's clocks in nanoseconds, `None` for one that does not exist.
pub fn clock(id: i32) -> Option<u64> {
    let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `time` is valid for writing; an unknown clock is an error.
    check(unsafe { libc::clock_gettime(id, &raw mut time) }).ok()?;
    Some(time.tv_sec as u64 * 1_000_000_000 + time.tv_nsec as u64)
}

/// Year, month, day, hour, minute and second of now, where this computer stands.
pub fn local_time() -> [i32; 6] {
    // SAFETY: a null pointer is allowed and means that only the result counts.
    let now = unsafe { libc::time(std::ptr::null_mut()) };
    // SAFETY: a struct of integers and a pointer that may be null, for which zeros are values.
    let mut time: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are valid for the call. When it fails `time` stays zero.
    unsafe { libc::localtime_r(&raw const now, &raw mut time) };
    [time.tm_year + 1900, time.tm_mon + 1, time.tm_mday, time.tm_hour, time.tm_min, time.tm_sec]
}

/// Whether the reader of a pipe that we write to has gone. Without this only the next write would tell, and there may be none.
pub fn is_abandoned(output: &impl AsRawFd) -> bool {
    let mut look = libc::pollfd { fd: output.as_raw_fd(), events: 0, revents: 0 };
    // SAFETY: one `pollfd`, which lives as long as the call, and no waiting.
    let found = unsafe { libc::poll(&raw mut look, 1, 0) };
    found > 0 && look.revents & (libc::POLLERR | libc::POLLNVAL) != 0
}

/// Waits until one of these files has something to read or was closed, but not longer than this.
pub fn wait_for_data<'a, F: AsRawFd + 'a>(files: impl Iterator<Item = &'a F>, time: Duration) {
    let poll = |file: &F| libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    let mut polls: Vec<libc::pollfd> = files.map(poll).collect();
    // rounded up, or a short time would be none at all
    let time = time.as_micros().div_ceil(1000).min(60_000) as libc::c_int;
    // SAFETY: as many `pollfd`s as the call is told, valid for reading and writing.
    unsafe { libc::poll(polls.as_mut_ptr(), polls.len() as libc::nfds_t, time) };
}

static ASKED_TO_END: AtomicBool = AtomicBool::new(false);

extern "C" fn note_end(_signal: libc::c_int) {
    // nothing else is allowed in a signal handler
    ASKED_TO_END.store(true, Ordering::Relaxed);
}

/// From now on Ctrl-C, `kill` and a closed terminal only set this flag, so that the program can end in order. The second time
/// they end it at once.
pub fn catch_end() -> &'static AtomicBool {
    for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        // SAFETY: a struct of integers and a null pointer, for which zeros are values.
        let mut action: libc::sigaction = unsafe { std::mem::zeroed() };
        action.sa_sigaction = note_end as *const () as libc::sighandler_t;
        // the kernel forgets the handler after its first use
        action.sa_flags = libc::SA_RESETHAND | libc::SA_RESTART;
        // SAFETY: the call reads a `sigaction`, and `action` is one. The handler only stores to an atomic.
        unsafe { libc::sigaction(signal, &raw const action, std::ptr::null_mut()) };
    }
    &ASKED_TO_END
}

/// While this lives, Ctrl-C and Ctrl-\ are left to the program that runs in the same terminal.
#[derive(Debug)]
pub struct Interrupts([(libc::c_int, libc::sighandler_t); 2]);

impl Interrupts {
    pub fn ignore() -> Self {
        // SAFETY: ignoring a signal installs no handler.
        Self([libc::SIGINT, libc::SIGQUIT].map(|signal| (signal, unsafe { libc::signal(signal, libc::SIG_IGN) })))
    }
}
impl Drop for Interrupts {
    fn drop(&mut self) {
        for (signal, handler) in self.0 {
            // SAFETY: this is what was there before.
            unsafe { libc::signal(signal, handler) };
        }
    }
}
