//! Talks to Betaflight the way its configurator does: MSP v1/v2 frames and the CLI, over any byte stream.
//!
//! - `Frame` and `Decoder` turn messages into bytes and back; they know nothing about transports.
//! - `messages` decodes the replies a simulator cares about.
//! - `Client` asks and waits, through a `Link` that moves bytes and lets time pass.
mod cli;
mod client;
mod frame;
pub mod messages;

pub use cli::Cli;
pub use client::{Client, Error, Link, RebootMode};
pub use frame::{Decoder, Direction, Frame, Version};

#[cfg(test)]
mod client_tests;
