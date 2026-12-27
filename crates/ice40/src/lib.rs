//! iCE40 FPGAs running their real, unmodified bitstream.
//!
//! The way of a bitstream: `bitstream` reads the file, `cram` finds the bits of each tile, `netlist` turns them into cells
//! with the help of `chipdb`, `circuit` takes the cells apart, `optimise` shrinks the result and `compile` lays it out for
//! the `engine`, which runs it.
pub mod bitstream;
pub mod blocks;
pub mod chipdb;
pub mod circuit;
pub mod clockwork;
pub mod compile;
pub mod cram;
pub mod design;
pub mod engine;
pub mod netlist;
pub mod optimise;
