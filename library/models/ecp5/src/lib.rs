//! Lattice ECP5 FPGAs running their real, unmodified bitstream.
//!
//! The way of a bitstream: `bitstream` reads it into the configuration memory (`cram`), `routes` follows the wires that its bits
//! connect with the help of the `database`, and `circuit` makes of the cells what the crate `fpga` runs, with `io` for the pads,
//! `ebr` for the block RAM and the memories and multipliers of `cells`. `design` keeps track of what is connected to what.
//!
//! The way of the chip: `chip` looks after supplies and reset, `config` gets a bitstream over the pins as the real
//! configuration logic does, from a flash or through `jtag`, and `user` connects the running design to the `pins` of the board.
pub mod bitstream;
pub mod cells;
pub mod chip;
pub mod circuit;
pub mod config;
pub mod cram;
pub mod database;
pub mod design;
mod ebr;
pub mod figures;
pub mod io;
pub mod jtag;
pub mod pins;
mod reports;
pub mod routes;
pub mod user;

pub use chip::Ecp5;

use board::{Fabric, Model, PartId, PartSpec, Processor};
use std::path::Path;

pub const ECP5: Model = Model {
    name: "ECP5",
    // I/O pads are called after the ball, as in a .lpf file
    roles: &[
        "VCC", "VCCAUX", "VCCIO0", "VCCIO1", "VCCIO2", "VCCIO3", "VCCIO4", "VCCIO5", "VCCIO6", "VCCIO7", "VCCIO8", "GND", "CCLK",
        "PROGRAMN", "INITN", "DONE", "TCK", "TMS", "TDI", "TDO", "CFG_0", "CFG_1", "CFG_2", "NC",
    ],
    required: &["VCC", "GND", "VCCAUX", "VCCIO8"],
    supplies: &[("VCC", "GND"), ("VCCAUX", "GND"), ("VCCIO8", "GND")],
    processor: true,
    numbered_io: true,
    ..Model::CHIP
};

fn new(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    if program.is_some() {
        return Err(format!("{} has no memory of its own: put its bitstream into the flash beside it", spec.reference));
    }
    Ok(Box::new(Ecp5::new(board, part, spec)?))
}

board::module! { processors: { &ECP5 => new } }
