//! The computer against simulated boards.
mod bench;
mod bridges;
#[cfg(target_os = "linux")]
mod exec;
#[cfg(target_os = "linux")]
mod kernel;
mod line;
mod ports;
mod program;
