//! The program behind a system call: its memory and its open files.
use std::fs::{File, Metadata};
use std::os::unix::fs::FileExt;

/// A thread that waits in a system call.
#[derive(Debug, Clone, Copy)]
pub(super) struct Caller(pub u32);

impl Caller {
    fn path(self, name: &str) -> String {
        format!("/proc/{}/{name}", self.0)
    }
    pub fn read(self, address: u64, length: usize) -> Option<Vec<u8>> {
        let mut data = vec![0; length];
        if length > 0 {
            File::open(self.path("mem")).ok()?.read_exact_at(&mut data, address).ok()?;
        }
        Some(data)
    }
    pub fn read_array<const N: usize>(self, address: u64) -> Option<[u8; N]> {
        self.read(address, N)?.try_into().ok()
    }
    pub fn read_word(self, address: u64) -> Option<u32> {
        self.read_array(address).map(u32::from_ne_bytes)
    }
    pub fn write(self, address: u64, data: &[u8]) -> Option<()> {
        if !data.is_empty() {
            File::options().write(true).open(self.path("mem")).ok()?.write_all_at(data, address).ok()?;
        }
        Some(())
    }
    /// What an open file of the program is.
    pub fn file(self, descriptor: u64) -> Option<Metadata> {
        std::fs::metadata(self.path(&format!("fd/{}", descriptor as u32))).ok()
    }
    /// Number of the process the thread belongs to.
    pub fn process(self) -> u32 {
        let status = std::fs::read_to_string(self.path("status")).unwrap_or_default();
        let line = status.lines().find_map(|line| line.strip_prefix("Tgid:"));
        line.and_then(|number| number.trim().parse().ok()).unwrap_or(self.0)
    }
}

/// A field of a struct that the program and the kernel share.
pub(super) fn word(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).and_then(|bytes| bytes.try_into().ok()).map_or(0, u32::from_ne_bytes)
}
pub(super) fn long(data: &[u8], at: usize) -> u64 {
    data.get(at..at + 8).and_then(|bytes| bytes.try_into().ok()).map_or(0, u64::from_ne_bytes)
}
