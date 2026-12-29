//! What stands in for it in a browser.
use std::path::PathBuf;

/// The names of `std::fs`, on the tree in memory.
pub mod fs {
    pub use crate::memory::{
        DirEntry, File, Metadata, OpenOptions, ReadDir, TryLockError, absolute, canonicalize, copy, create_dir, create_dir_all,
        exists, is_dir, is_file, metadata, read, read_dir, read_to_string, remove_dir, remove_dir_all, remove_file, rename,
        space, symlink_metadata, write,
    };
}

pub mod time {
    pub use std::time::Duration;
    pub use web_time::{Instant, SystemTime, UNIX_EPOCH};

    /// Year, month, day, hour, minute and second of now, where the visitor is.
    pub fn local() -> [i32; 6] {
        let now = js_sys::Date::new_0();
        let year = now.get_full_year() as i32;
        let [month, day, hour, minute, second] =
            [now.get_month() + 1, now.get_date(), now.get_hours(), now.get_minutes(), now.get_seconds()].map(|n| n as i32);
        [year, month, day, hour, minute, second]
    }
}

/// As in `std`, but one after the other.
pub mod thread {
    use std::marker::PhantomData;

    pub struct Scope<'scope, 'env: 'scope>(PhantomData<&'scope mut &'env ()>);
    pub struct Handle<T>(T);

    pub fn each<T, R>(items: &[T], work: impl Fn(&T) -> R) -> Vec<R> {
        items.iter().map(work).collect()
    }
    /// A page must not stop, so nobody waits here. Whoever looks for something again and again finds it as fast as he can.
    pub fn sleep(_: std::time::Duration) {}

    pub fn scope<'env, F, T>(does: F) -> T
    where
        F: for<'scope> FnOnce(&'scope Scope<'scope, 'env>) -> T,
    {
        does(&Scope(PhantomData))
    }
    impl<'scope> Scope<'scope, '_> {
        pub fn spawn<F, T>(&'scope self, does: F) -> Handle<T>
        where
            F: FnOnce() -> T + 'scope,
        {
            Handle(does())
        }
    }
    impl<T> Handle<T> {
        /// # Errors
        /// Never: a panic ends the program in a browser.
        pub fn join(self) -> std::thread::Result<T> {
            Ok(self.0)
        }
    }
}

/// The folder that `~` means: of the visitor, in the storage of the page.
pub fn home_dir() -> Option<PathBuf> {
    Some(PathBuf::from("/home"))
}
pub fn temp_dir() -> PathBuf {
    PathBuf::from("/tmp")
}
/// There is nothing to tidy up.
pub fn sweep_temp() {}
pub fn process_id() -> u32 {
    1
}
