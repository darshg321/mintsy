//! Prints what the importer makes of a board: `cargo run -p kicad --example inspect -- [--copper] board.toml [fault]...`
use kicad::{Source, Status, load_board};
use std::path::Path;
use std::time::Instant;

fn main() -> anyhow::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let copper = args.iter().position(|arg| arg == "--copper").map(|at| args.remove(at)).is_some();
    anyhow::ensure!(!args.is_empty(), "which board?");
    let path = args.remove(0);
    let start = Instant::now();
    let loaded = load_board(Path::new(&path), if copper { Source::Copper } else { Source::Schematic }, &args)?;
    let sum = loaded.summary();
    println!(
        "{} in {:.1} ms, processors {:?}, {} nets",
        loaded.spec.name,
        start.elapsed().as_secs_f64() * 1000.0,
        loaded.spec.processors,
        loaded.spec.nets.len()
    );
    println!("parts {}/{}, chips {}/{}", sum.parts_modelled, sum.parts, sum.chips_modelled, sum.chips);
    for part in loaded.coverage.iter().filter(|part| part.status != Status::Modelled || !part.why.is_empty()) {
        println!("  {:?} {} '{}' {}: {}", part.status, part.reference, part.value, part.model, part.why);
    }
    let copper = &loaded.copper;
    println!(
        "copper: compared {}, {} pads, {} tracks, {} vias, {} zones, {} islands, {} opens, {} shorts",
        copper.compared, copper.pads, copper.tracks, copper.vias, copper.zones, copper.islands, copper.opens, copper.shorts
    );
    copper.notes.iter().for_each(|note| println!("  note: {note}"));
    for finding in copper.findings.iter().chain(&loaded.checks) {
        println!("  {:?} {}: {}", finding.severity, finding.code, finding.message);
    }
    let layout = &loaded.layout;
    println!("layout: {} footprints, {} pads, extent {:?}", layout.footprints.len(), layout.pads.len(), layout.extent());
    let points: usize = loaded.routing.iter().map(|copper| copper.points.len()).sum();
    println!("routing: {} pieces, {points} points, merged nets {:?}", loaded.routing.len(), loaded.merged_nets);
    Ok(())
}
