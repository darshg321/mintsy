//! Lattice ECP5 FPGAs running their real, unmodified bitstream.
//!
//! The way of a bitstream: `bitstream` reads it into the configuration memory (`cram`), `routes` follows the wires that its bits
//! connect with the help of the `database`, and `circuit` makes of the cells what the crate `fpga` runs, with `io` for the pads,
//! `ebr` for the block RAM and the memories and multipliers of `cells`.
pub mod bitstream;
pub mod cells;
pub mod circuit;
pub mod cram;
pub mod database;
mod ebr;
pub mod io;
pub mod routes;
