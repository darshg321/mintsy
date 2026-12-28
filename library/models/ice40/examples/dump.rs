//! What is in a bitstream: `cargo run -p ice40 --example dump -- file.bin`.
use ice40::{bitstream::Bitstream, chipdb, netlist::Netlist};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for path in std::env::args().skip(1) {
        let started = std::time::Instant::now();
        let image = Bitstream::parse(&std::fs::read(&path)?).map_err(|e| format!("{path}: {e}"))?;
        let die = image.die().map_err(|e| e.to_string())?;
        println!("{path}: {die}, {:?}, {:?}; parsed in {:?}", image.speed, image.comment, started.elapsed());
        let started = std::time::Instant::now();
        let device = chipdb::device(die).ok_or("die not in the database")?;
        println!("  database in {:?}", started.elapsed());
        let started = std::time::Instant::now();
        let netlist = Netlist::extract(&image, device);
        println!("  netlist in {:?}", started.elapsed());
        let ffs = netlist.logic.iter().filter(|l| l.ff.is_some()).count();
        let carries = netlist.logic.iter().filter(|l| l.carry.is_some()).count();
        println!("  {} logic cells, {ffs} flip-flops, {carries} carries, {} RAMs", netlist.logic.len(), netlist.rams.len());
        for s in &netlist.specials {
            println!("  {} at {},{}: {:?} -> {:?} bits {:?}", s.kind, s.x, s.y, s.inputs, s.outputs, s.bits);
        }
        for p in netlist.pads.iter().filter(|p| p.kind & 0x30 != 0 || p.inputs != [None; 2] || p.global.is_some()) {
            println!(
                "  pad {:?} type {:06b} in {:?} global {:?} out {:?} pull {:?}",
                p.pio, p.kind, p.inputs, p.global, p.outputs, p.pull_up
            );
        }
        for t in &netlist.troubles {
            println!("  {}: {}", t.kind.name(), t.message);
        }
    }
    Ok(())
}
