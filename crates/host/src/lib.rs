//! What the computer gives a program: files, time on the wall, threads.
//!
//! Everything that also runs in a browser takes them from here and not from `std`. On a computer they are those of `std`,
//! nothing is added. A browser gives a program none of them: files are then a tree in memory (`memory`), which the page fills
//! and saves, the clock is that of the page, and what would be shared by several threads is done by one.
#![cfg_attr(test, allow(clippy::unwrap_used))]
pub mod memory;

#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(not(target_arch = "wasm32"))]
mod computer;

#[cfg(target_arch = "wasm32")]
pub use browser::{fs, home_dir, process_id, temp_dir, thread, time};
#[cfg(not(target_arch = "wasm32"))]
pub use computer::{fs, home_dir, process_id, temp_dir, thread, time};

/// A folder of the program in the one that the user has for such things, `variable` or else `usual` in his home: "XDG Base Directory Specification".
fn own_folder(variable: &str, usual: &str) -> Option<std::path::PathBuf> {
    let named = std::env::var_os(variable).map(std::path::PathBuf::from).filter(|folder| folder.is_absolute());
    Some(named.or_else(|| Some(home_dir()?.join(usual)))?.join("boardsim"))
}
/// Where a program keeps what it can make again: nothing is lost with it.
pub fn cache_dir() -> Option<std::path::PathBuf> {
    own_folder("XDG_CACHE_HOME", ".cache")
}
/// Settings and what somebody has made for all boards.
pub fn config_dir() -> Option<std::path::PathBuf> {
    own_folder("XDG_CONFIG_HOME", ".config")
}

/// Whether this program runs in a browser.
pub const IN_BROWSER: bool = cfg!(target_arch = "wasm32");
