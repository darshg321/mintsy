//! What the computer gives a program: files, time on the wall, threads.
//!
//! Everything that also runs in a browser takes them from here and not from `std`. On a computer they are those of `std`,
//! nothing is added. A browser gives a program none of them: files are then a tree in memory (`memory`), which the page fills
//! and saves, the clock is that of the page, and what would be shared by several threads is done by one.
#![cfg_attr(test, allow(clippy::unwrap_used))]
pub mod memory;
mod own;

#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(not(target_arch = "wasm32"))]
mod computer;
#[cfg(not(target_arch = "wasm32"))]
mod sweep;

#[cfg(target_arch = "wasm32")]
pub use browser::{fs, home_dir, process_id, sweep_temp, temp_dir, thread, time};
#[cfg(not(target_arch = "wasm32"))]
pub use computer::{fs, home_dir, process_id, temp_dir, thread, time};
#[cfg(not(target_arch = "wasm32"))]
pub use sweep::sweep_temp;

pub use own::{APART, cache_dir, config_dir, is_apart, state_dir, trash_dir};

/// Whether this program runs in a browser.
pub const IN_BROWSER: bool = cfg!(target_arch = "wasm32");
