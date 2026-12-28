//! An open file for a program that `poll` finds ready for writing exactly when we say so: the writing end of a pipe.
use crate::check;
use std::fs::OpenOptions;
use std::io::{self, PipeReader, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::OpenOptionsExt;

/// Programs wait for a USB device by polling its file for "ready to write", which means that a transfer is over. When
/// this is dropped the program finds an error there, as when the device is gone.
#[derive(Debug)]
pub struct Gate {
    ours: PipeReader,
    ready: bool,
}

impl Gate {
    /// And the end for the program. It is not ready.
    pub fn new() -> io::Result<(Self, OwnedFd)> {
        let (ours, theirs) = io::pipe()?;
        // One page is the least there is. A pipe is full when all its pages are in use, by however little.
        // SAFETY: the descriptor is open and the call takes a number.
        check(unsafe { libc::fcntl(ours.as_raw_fd(), libc::F_SETPIPE_SZ, 4096) })?;
        let mut gate = Self { ours, ready: true };
        gate.set_ready(false)?;
        Ok((gate, theirs.into()))
    }
    pub fn set_ready(&mut self, ready: bool) -> io::Result<()> {
        if ready != self.ready {
            if ready {
                self.ours.read_exact(&mut [0])?;
            } else {
                // Opened anew each time: an end that stayed open here would hide that the program has closed its own.
                let path = format!("/proc/self/fd/{}", self.ours.as_raw_fd());
                OpenOptions::new().write(true).custom_flags(libc::O_NONBLOCK).open(path)?.write_all(&[0])?;
            }
            self.ready = ready;
        }
        Ok(())
    }
    /// The program and all it shared the file with have closed it.
    pub fn is_closed(&self) -> bool {
        let mut poll = libc::pollfd { fd: self.ours.as_raw_fd(), events: 0, revents: 0 };
        // SAFETY: one `pollfd`, valid for reading and writing.
        let count = unsafe { libc::poll(&raw mut poll, 1, 0) };
        count == 1 && poll.revents & libc::POLLHUP != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_ready(file: &OwnedFd) -> bool {
        let mut poll = libc::pollfd { fd: file.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
        // SAFETY: one `pollfd`, valid for reading and writing.
        unsafe { libc::poll(&raw mut poll, 1, 0) };
        assert_eq!(poll.revents & !libc::POLLOUT, 0);
        poll.revents != 0
    }

    #[test]
    fn a_gate_opens_and_shuts() {
        let (mut gate, file) = Gate::new().unwrap();
        for ready in [false, true, true, false, false, true] {
            gate.set_ready(ready).unwrap();
            assert_eq!((is_ready(&file), gate.is_closed()), (ready, false));
        }
        let copy = file.try_clone().unwrap();
        drop(file);
        assert!(!gate.is_closed());
        drop(copy);
        assert!(gate.is_closed());
    }
}
