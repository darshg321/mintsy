//! System calls of a program that are answered here instead of by the kernel: seccomp with a listener, see
//! `man 2 seccomp_unotify`. The program sleeps in its call until the answer comes.
use crate::check;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd};

/// `linux/audit.h`: other architectures number their calls differently.
#[cfg(target_arch = "x86_64")]
const ARCHITECTURE: u32 = 0xC000_003E;
#[cfg(target_arch = "aarch64")]
const ARCHITECTURE: u32 = 0xC000_00B7;

/// `linux/seccomp.h`: `_IOWR('!', 0, struct seccomp_notif)` and `_IOWR('!', 1, struct seccomp_notif_resp)`.
const RECEIVE: libc::c_ulong = 0xC050_2100;
const SEND: libc::c_ulong = 0xC018_2101;
/// `_IOW('!', 3, struct seccomp_notif_addfd)`.
const ADD_FILE: libc::c_ulong = 0x4018_2103;
const _: () = assert!(size_of::<libc::seccomp_notif>() == 0x50 && size_of::<libc::seccomp_notif_resp>() == 0x18);

/// Offsets in `struct seccomp_data`.
const NUMBER: u32 = 0;
const MACHINE: u32 = 4;
/// The low half of the second argument, on a little-endian machine: the request of `ioctl`, and what `epoll_ctl` shall do.
const REQUEST: u32 = 24;

/// A call that waits for its answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Call {
    pub id: u64,
    /// The thread that makes it.
    pub thread: u32,
    pub number: i64,
    pub args: [u64; 6],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Value(i64),
    /// One of `error`.
    Error(i32),
    /// The kernel does it after all.
    Proceed,
}

/// The program for the kernel that picks the calls out: sleeping, files that shall be watched with `epoll`, and for `ioctl` all
/// requests of the group (second lowest byte) `group`, and these.
pub(crate) fn filter(group: u8, requests: &[u32]) -> Vec<libc::sock_filter> {
    let load = |offset| statement(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, offset);
    let answer = |what| statement(libc::BPF_RET | libc::BPF_K, what);
    let notify = || answer(libc::SECCOMP_RET_USER_NOTIF);
    let allow = || answer(libc::SECCOMP_RET_ALLOW);
    // "if equal, the next instruction, else skip it"
    let mut code = vec![load(MACHINE), when(ARCHITECTURE), jump(1), allow(), load(NUMBER)];
    for sleep in [libc::SYS_nanosleep, libc::SYS_clock_nanosleep] {
        code.extend([when(sleep as u32), notify()]);
    }
    let adds = [load(REQUEST), when(libc::EPOLL_CTL_ADD as u32), notify(), allow()];
    code.extend([when(libc::SYS_epoll_ctl as u32), jump(1), jump(adds.len() as u32)]);
    code.extend(adds);
    code.extend([when(libc::SYS_ioctl as u32), jump(1), allow(), load(REQUEST)]);
    for request in requests {
        code.extend([when(*request), notify()]);
    }
    code.push(statement(libc::BPF_ALU | libc::BPF_AND | libc::BPF_K, 0xFF00));
    code.extend([when(u32::from(group) << 8), notify(), allow()]);
    code
}
fn statement(code: u32, k: u32) -> libc::sock_filter {
    libc::sock_filter { code: code as u16, jt: 0, jf: 0, k }
}
fn when(value: u32) -> libc::sock_filter {
    libc::sock_filter { code: (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16, jt: 0, jf: 1, k: value }
}
/// Skips this many instructions.
fn jump(count: u32) -> libc::sock_filter {
    statement(libc::BPF_JMP | libc::BPF_JA, count)
}

/// Puts the filter on this process and everything it starts. Called between fork and exec: system calls only.
pub(crate) fn install(filter: &[libc::sock_filter]) -> io::Result<libc::c_int> {
    let program = libc::sock_fprog { len: filter.len() as u16, filter: filter.as_ptr().cast_mut() };
    let (operation, flags) = (libc::SECCOMP_SET_MODE_FILTER, libc::SECCOMP_FILTER_FLAG_NEW_LISTENER);
    // SAFETY: `program` points to as many instructions as it says; the kernel copies them.
    let fd = unsafe { libc::syscall(libc::SYS_seccomp, operation, flags, &raw const program) };
    check(fd as libc::c_int)
}

/// Where the calls arrive.
#[derive(Debug)]
pub struct Listener(pub(crate) OwnedFd);

impl Listener {
    /// Waits for the next call. `None` when no program is left that could make one.
    pub fn receive(&self) -> Option<Call> {
        loop {
            // SAFETY: a struct of integers, for which zeros are values; the kernel insists on them.
            let mut call: libc::seccomp_notif = unsafe { std::mem::zeroed() };
            // SAFETY: the request writes one `seccomp_notif`, as its number says.
            if check(unsafe { libc::ioctl(self.0.as_raw_fd(), RECEIVE, &raw mut call) }).is_ok() {
                let libc::seccomp_data { nr, args, .. } = call.data;
                return Some(Call { id: call.id, thread: call.pid, number: i64::from(nr), args });
            }
            // the call was given up before we could look at it, or this is the end
            let mut poll = libc::pollfd { fd: self.0.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            // SAFETY: one `pollfd`, valid for reading and writing.
            let state = check(unsafe { libc::poll(&raw mut poll, 1, 0) });
            if state.is_err() || poll.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                return None;
            }
        }
    }
    /// Puts another file in place of one that the calling program has open, under the same number.
    pub fn replace_file(&self, id: u64, number: u32, file: BorrowedFd) -> io::Result<()> {
        #[repr(C)]
        struct AddFile {
            id: u64,
            flags: u32,
            source: u32,
            number: u32,
            number_flags: u32,
        }
        let mut request = AddFile {
            id,
            flags: libc::SECCOMP_ADDFD_FLAG_SETFD as u32,
            source: file.as_raw_fd() as u32,
            number,
            number_flags: libc::O_CLOEXEC as u32,
        };
        // SAFETY: the request reads one `struct seccomp_notif_addfd`, which `AddFile` is.
        check(unsafe { libc::ioctl(self.0.as_raw_fd(), ADD_FILE, &raw mut request) }).map(drop)
    }
    /// A call that was interrupted meanwhile no longer cares.
    pub fn answer(&self, id: u64, answer: Answer) {
        let (val, error, flags) = match answer {
            Answer::Value(value) => (value, 0, 0),
            Answer::Error(error) => (0, -error, 0),
            Answer::Proceed => (0, 0, libc::SECCOMP_USER_NOTIF_FLAG_CONTINUE as u32),
        };
        let mut response = libc::seccomp_notif_resp { id, val, error, flags };
        // SAFETY: the request reads one `seccomp_notif_resp`, as its number says.
        unsafe { libc::ioctl(self.0.as_raw_fd(), SEND, &raw mut response) };
    }
}
