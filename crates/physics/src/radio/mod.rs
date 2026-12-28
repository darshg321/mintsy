//! Radio: antennas as they are drawn, what feeds them, and how far they reach.
pub mod around;
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod board_tests;
pub mod coil;
mod course;
pub mod find;
mod mesh;
pub mod module;
pub mod network;
pub mod path;
mod plates;
pub mod range;
pub mod response;
mod sheets;
#[cfg(test)]
mod tests;
mod turns;

pub use course::Spot;
pub use sheets::Driven;
