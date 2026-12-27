//! The computer against simulated boards.
mod bench;
#[cfg(target_os = "linux")]
mod exec;
mod ports;
mod program;
