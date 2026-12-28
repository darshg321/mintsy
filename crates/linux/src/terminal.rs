//! A pseudo terminal: a program opens one end like a serial port, we hold the other.
use crate::check;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;

#[derive(Debug)]
pub struct Terminal {
    /// Our end. It never blocks.
    pub ours: File,
    /// Keeps the settings alive while no program has the port open, as those of a serial port do.
    _theirs: File,
    pub path: PathBuf,
    /// Device number of the program's end.
    pub device: u64,
}

impl Terminal {
    pub fn new() -> io::Result<Self> {
        let open = |path: &str| {
            let flags = libc::O_NONBLOCK | libc::O_NOCTTY;
            OpenOptions::new().read(true).write(true).custom_flags(flags).open(path)
        };
        let ours = open("/dev/ptmx")?;
        let (mut locked, mut number): (libc::c_int, libc::c_uint) = (0, 0);
        // SAFETY: the call reads an int, and `locked` is one.
        check(unsafe { libc::ioctl(ours.as_raw_fd(), libc::TIOCSPTLCK, &raw mut locked) })?;
        // SAFETY: the call writes an unsigned int, and `number` is one.
        check(unsafe { libc::ioctl(ours.as_raw_fd(), libc::TIOCGPTN, &raw mut number) })?;
        let path = format!("/dev/pts/{number}");
        let theirs = open(&path)?;
        let device = theirs.metadata()?.rdev();
        Ok(Self { ours, _theirs: theirs, path: path.into(), device })
    }
}
