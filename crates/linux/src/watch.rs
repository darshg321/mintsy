//! Tells when programs open and close files.
use crate::check;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

#[derive(Debug)]
pub struct Watch(File);

/// What happened to the file with this number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Seen {
    pub file: i32,
    /// Else it was closed.
    pub opened: bool,
}

/// Size of `inotify_event` without a name; files that are watched themselves come without one.
const EVENT: usize = 16;

impl Watch {
    pub fn new() -> io::Result<Self> {
        // SAFETY: takes flags only.
        let fd = check(unsafe { libc::inotify_init1(libc::IN_CLOEXEC | libc::IN_NONBLOCK) })?;
        // SAFETY: the descriptor is new and nobody else has it.
        Ok(Self(unsafe { OwnedFd::from_raw_fd(fd) }.into()))
    }
    /// Files that are open already do not count.
    pub fn add(&self, path: &Path) -> io::Result<i32> {
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        let events = libc::IN_OPEN | libc::IN_CLOSE_WRITE | libc::IN_CLOSE_NOWRITE;
        // SAFETY: `name` is a string that ends with a zero.
        check(unsafe { libc::inotify_add_watch(self.0.as_raw_fd(), name.as_ptr(), events) })
    }
    /// What happened since the last call, in order.
    pub fn read(&mut self, mut each: impl FnMut(Seen)) {
        let mut buffer = [0_u8; 64 * EVENT];
        while let Ok(count @ 1..) = self.0.read(&mut buffer) {
            let (events, _) = buffer[..count].as_chunks::<EVENT>();
            for [a, b, c, d, e, f, g, h, ..] in events {
                let mask = u32::from_ne_bytes([*e, *f, *g, *h]);
                if mask & (libc::IN_OPEN | libc::IN_CLOSE_WRITE | libc::IN_CLOSE_NOWRITE) != 0 {
                    each(Seen { file: i32::from_ne_bytes([*a, *b, *c, *d]), opened: mask & libc::IN_OPEN != 0 });
                }
            }
        }
    }
}
