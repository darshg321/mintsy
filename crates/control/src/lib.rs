//! Everything `BoardSim` can do, as one table of commands with typed arguments and JSON results.
//!
//! The command line, the MCP server and the page only translate to and from `Desk::call`. A feature is a line in
//! `commands::all`, and with that it exists everywhere.
//!
//! `World` is a board that is switched on. `Session` gives it a thread of its own and lets time pass, and `Desk` keeps the
//! sessions of this program and finds those of others, which it reaches through a socket (`wire`).
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod args;
pub mod commands;
pub mod config;
mod desk;
mod guest;
mod keeper;
mod line;
mod plugged;
pub mod progress;
mod record;
mod serial;
mod session;
pub mod text;
mod wire;
mod world;

pub use args::{Arg, Args, Kind};
pub use commands::{Answer, Command, Does, Wait};
pub use desk::{Desk, Keep, Page};
pub use line::{HOLD, hold};
pub use serial::Terminal;
pub use session::{Drawn, Live, Session};
pub use wire::{Remote, keep_apart};
pub use world::{Plan, World};
