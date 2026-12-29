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
    use std::sync::atomic::{AtomicUsize, Ordering};
    pub use std::thread::{scope, sleep};

    /// What `work` makes of each item, in their order. Several processors share the items; which does which changes nothing.
    pub fn each<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
        /// More of them would only wait for the memory.
        const MOST: usize = 8;
        let hands = std::thread::available_parallelism().map_or(1, usize::from).min(MOST).min(items.len());
        let next = AtomicUsize::new(0);
        let take = || {
            let one = || {
                let index = next.fetch_add(1, Ordering::Relaxed);
                Some((index, work(items.get(index)?)))
            };
            std::iter::from_fn(one).collect::<Vec<_>>()
        };
        let mut done = scope(|scope| {
            let help = |_| std::thread::Builder::new().spawn_scoped(scope, take).ok();
            let others: Vec<_> = (1..hands).filter_map(help).collect();
            let mut done = take();
            for other in others {
                done.extend(other.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
            }
            done
        });
        done.sort_unstable_by_key(|(index, _)| *index);
        done.into_iter().map(|(_, result)| result).collect()
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn results_stand_in_the_order_of_the_items() {
            let items: Vec<u64> = (0..5000).collect();
            assert!(super::each(&items, |item| item * 3).into_iter().eq((0..5000).map(|item| item * 3)));
            assert!(super::each(&[], |item: &u64| *item).is_empty());
        }
    }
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
