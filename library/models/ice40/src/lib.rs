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

use board::{Fabric, Model, PartId, PartSpec, Processor};
use std::path::Path;

pub const ICE40: Model = Model {
    name: "ICE40",
    // I/O pads are called after the pad number, as in a .pcf file
    roles: &[
        "VCC", "VCCIO_0", "VCCIO_1", "VCCIO_2", "VCCIO_3", "SPI_VCC", "VCCPLL0", "VCCPLL1", "VPP_2V5", "VPP_FAST", "GND",
        "GNDPLL0", "GNDPLL1", "CDONE", "CRESET", "NC",
    ],
    required: &["VCC", "GND", "CDONE", "CRESET"],
    supplies: &[("VCC", "GND"), ("SPI_VCC", "GND"), ("VPP_2V5", "GND")],
    processor: true,
    numbered_io: true,
    needs: &["clear_us", "flash_mhz", "power_on_volts", "core_volts", "core_volts_max", "io_volts_max", "vpp_min"],
    ..Model::CHIP
};

/// The program is what its one-time programmable memory holds; usually there is none, and it starts from a flash.
fn new(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    let read = |file: &Path| board::host::fs::read(file).map_err(|error| format!("cannot read {}: {error}", file.display()));
    Ok(Box::new(Ice40::new(board, part, spec, program.map(read).transpose()?)?))
}

board::module! { processors: { &ICE40 => new } }
