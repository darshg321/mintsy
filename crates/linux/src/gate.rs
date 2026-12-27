//! A file that `poll` finds ready for writing exactly when we say so: a pipe with a name, one byte long.
use crate::check;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// Programs wait for a USB device by polling its file for "ready to write", which means that a transfer is over.
#[derive(Debug)]
pub struct Gate {
    pipe: File,
    ready: bool,
}

impl Gate {
    /// Makes the file. It is not ready.
    pub fn new(path: &Path) -> io::Result<Self> {
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: `name` is a string that ends with a zero.
        check(unsafe { libc::mkfifo(name.as_ptr(), 0o666) })?;
        let pipe = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(path)?;
        // One page is the least there is. A pipe is full when all its pages are in use, by however little.
        // SAFETY: the descriptor is open and the call takes a number.
        check(unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETPIPE_SZ, 4096) })?;
        let mut gate = Self { pipe, ready: true };
        gate.set_ready(false)?;
        Ok(gate)
    }
    pub fn set_ready(&mut self, ready: bool) -> io::Result<()> {
        if ready != self.ready {
            if ready {
                self.pipe.read_exact(&mut [0])?;
            } else {
                self.pipe.write_all(&[0])?;
            }
            self.ready = ready;
        }
        Ok(())
    }
}
