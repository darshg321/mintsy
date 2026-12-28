//! Says what a bitstream contains: `cargo run -p ecp5 --example dump -- top.bit`
use ecp5::bitstream::Image;
use ecp5::circuit::Circuit;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let all = std::env::var_os("ALL").is_some();
    for path in std::env::args().skip(1) {
        let start = std::time::Instant::now();
        let image = Image::read(&std::fs::read(&path)?).map_err(|fault| fault.to_string())?;
        let read = start.elapsed();
        let circuit = Circuit::new(&image)?;
        let logic = &circuit.logic;
        println!(
            "{path}: {}, {} block RAMs with contents, read in {read:?}, circuit after {:?}",
            image.device,
            image.ebr.len(),
            start.elapsed()
        );
        println!(
            "{} gates, {} flip-flops, {} blocks, {:?}",
            logic.gates.len(),
            logic.ffs.len(),
            logic.blocks.len(),
            circuit.ports
        );
        for clock in &circuit.clocks {
            println!("{clock:?}");
        }
        for pad in circuit.pads.iter().filter(|pad| all || !pad.standard.is_empty()) {
            println!("{pad:?}");
        }
        for trouble in &circuit.troubles {
            println!("{trouble:?}");
        }
    }
    Ok(())
}
