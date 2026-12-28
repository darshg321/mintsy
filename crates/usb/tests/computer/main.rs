//! The computer against simulated boards.
mod bench;
#[cfg(target_os = "linux")]
mod exec;
mod line;
mod ports;
mod program;
