//! Register-level tests: a chip on a small board, no CPU. `machine.rs` adds tiny hand-assembled programs.
mod analog;
mod description;
mod f1;
mod gpio;
mod i2c;
mod machine;
mod review;
mod rig;
mod serial;
mod spi;
mod system;
mod timers;

pub(crate) use rig::Rig;
