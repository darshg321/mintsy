//! The computer's own.
use std::path::PathBuf;

pub mod fs {
    pub use std::fs::{
        DirEntry, File, Metadata, OpenOptions, ReadDir, TryLockError, copy, create_dir, create_dir_all, metadata, read, read_dir,
        read_to_string, remove_dir, remove_dir_all, remove_file, rename, symlink_metadata, write,
    };
    pub use std::path::absolute;
    use std::path::{Path, PathBuf};

    pub fn is_file(path: impl AsRef<Path>) -> bool {
        path.as_ref().is_file()
    }
    pub fn is_dir(path: impl AsRef<Path>) -> bool {
        path.as_ref().is_dir()
    }
    pub fn exists(path: impl AsRef<Path>) -> bool {
        path.as_ref().exists()
    }
    /// What it takes on the disk, without the holes.
    #[cfg(unix)]
    pub fn space(about: &Metadata) -> u64 {
        use std::os::unix::fs::MetadataExt;
        about.blocks() * 512
    }
    #[cfg(not(unix))]
    pub fn space(about: &Metadata) -> u64 {
        about.len()
    }
    pub fn canonicalize(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
        path.as_ref().canonicalize()
    }
}

pub mod time {
    pub use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
}

pub mod thread {
    pub use std::thread::{scope, sleep};
}

pub fn home_dir() -> Option<PathBuf> {
    std::env::home_dir()
}
pub fn temp_dir() -> PathBuf {
    std::env::temp_dir()
}
/// For names of files that only this program uses.
pub fn process_id() -> u32 {
    std::process::id()
}
