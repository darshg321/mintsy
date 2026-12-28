//! Prints the block RAMs of a bitstream
use ecp5::{bitstream::Image, cells::Cell, circuit::Circuit};
fn main() {
    let args: Vec<String> = std::env::args().collect();
    let image = Image::read(&std::fs::read(&args[1]).unwrap()).unwrap();
    for (number, words) in &image.ebr { println!("contents {number}: {:03X?}", &words[..12]); }
    let circuit = Circuit::new(&image).unwrap();
    for block in &circuit.logic.blocks {
        let Cell::Ebr(ram) = &block.model else { continue };
        println!("{:?} rows {:09X?}", ram.sides, &ram.rows[..4]);
        for port in &block.ports { println!("  {:?} {:?} in {:?} out {:?}", port.role, port.clock, port.inputs, port.outputs); }
    }
}
