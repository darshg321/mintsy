//! The computer against simulated boards.
mod bench;
mod bridges;
#[cfg(target_os = "linux")]
mod exec;
mod line;
mod ports;
mod program;
