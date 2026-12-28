//! iCE40 FPGAs running their real, unmodified bitstream.
//!
//! The way of a bitstream: `bitstream` reads the file, `cram` finds the bits of each tile, `netlist` turns them into cells
//! with the help of `chipdb`, `circuit` takes the cells apart, `optimise` shrinks the result and `compile` lays it out for
//! the evaluator, which runs it: `waves` as a rule, or the slower `engine`. `design` keeps track of what is connected to what, `clockwork` makes the clock edges.
//!
//! The way of the chip: `chip` looks after supplies and reset, `config` gets a bitstream over the pins as the real
//! configuration logic does, and `user` connects the running design to the `pins` of the board.
pub mod bitstream;
pub mod blocks;
pub mod chip;
pub mod chipdb;
pub mod circuit;
pub mod clockwork;
pub mod compile;
pub mod config;
pub mod cram;
pub mod design;
pub mod edges;
pub mod engine;
pub mod figures;
pub mod netlist;
pub mod optimise;
pub mod pins;
mod reports;
pub mod runner;
pub mod user;
pub mod waves;

pub use chip::Ice40;
