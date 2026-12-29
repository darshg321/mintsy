//! Everything `BoardSim` can do, as one table of commands with typed arguments and JSON results.
//!
//! The command line, the MCP server and the page only translate to and from `Desk::call`. A feature is a line in
//! `commands::all`, and with that it exists everywhere.
//!
//! `World` is a board that is switched on. `Session` gives it a thread of its own and lets time pass, and `Desk` keeps the
//! sessions of this program and finds those of others, which it reaches through a socket (`wire`).
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod alike;
mod args;
pub mod commands;
mod compared;
pub mod config;
mod contents;
mod desk;
pub mod file;
#[cfg(target_os = "linux")]
mod guest;
#[cfg(not(target_os = "linux"))]
#[path = "browser/guest.rs"]
mod guest;
mod keeper;
mod line;
mod mounted;
pub mod parcel;
mod pieces;
mod plugged;
pub mod progress;
mod record;
mod serial;
mod session;
pub mod text;
#[cfg(target_os = "linux")]
mod wire;
#[cfg(not(target_os = "linux"))]
#[path = "browser/wire.rs"]
mod wire;
mod world;

pub use args::{Arg, Args, Kind};
pub use commands::{Answer, Command, Does, Wait};
pub use desk::{Asked, Desk, Keep, Page};
pub use line::HOLD;
#[cfg(target_os = "linux")]
pub use line::hold;
pub use pieces::is_program;
pub use serial::Terminal;
pub use session::{Drawn, Live, Session, Watch, turn};
pub use wire::{Remote, keep_apart, running};
pub use world::{Plan, World};
