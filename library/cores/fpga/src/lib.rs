//! Runs the digital circuit inside of a programmable chip. Knows no chip: a chip's own crate reads the bitstream, takes the cells
//! apart into a `circuit::Circuit` and says with a `model::Model` how its memories and multipliers work.
//!
//! The way of a circuit: `optimise` shrinks it, `compile` lays it out for the two evaluators, and `runner` runs it with whichever
//! suits the moment: `waves`, which computes hundreds of clock edges ahead, or `engine`, which goes from event to event. `edges`
//! says when the clocks tick. A circuit with several clocks may come apart (`split`), and `fleet` looks after the parts.
pub mod circuit;
pub mod clockwork;
pub mod compile;
pub mod edges;
pub mod engine;
pub mod fleet;
pub mod model;
pub mod optimise;
pub mod pins;
pub mod reports;
pub mod runner;
mod split;
pub mod streams;
pub mod waves;
