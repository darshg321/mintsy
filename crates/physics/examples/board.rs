//! Prints what the copper of a board does: `cargo run -p physics --example board -- board.kicad_pcb [net]`.
use kicad::layout::Layout;
use physics::Copper;
use physics::direct::Network;
use std::path::Path;
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or("which board?")?;
    let start = Instant::now();
    let layout = Layout::load(Path::new(&path)).map_err(|error| format!("{error:#}"))?;
    println!(
        "read in {:.0?}: {} nets, {} tracks, {} vias, {} pads",
        start.elapsed(),
        layout.nets.len(),
        layout.tracks.len(),
        layout.vias.len(),
        layout.pads.len()
    );
    let start = Instant::now();
    let copper = Copper::new(&layout);
    println!(
        "copper in {:.0?}: {} areas, raster {} x {} at {:.3} mm",
        start.elapsed(),
        copper.areas.len(),
        copper.raster.columns,
        copper.raster.rows,
        copper.raster.pitch
    );
    for assumed in copper.assumed() {
        println!("  assumed {}: {} ({})", assumed.what, assumed.taken, assumed.why);
    }
    let start = Instant::now();
    let (mut stretches, mut bare, mut total) = (0, 0.0, 0.0);
    for track in 0..layout.tracks.len() {
        for stretch in copper.around(track) {
            stretches += 1;
            total += stretch.length_mm();
            bare += if stretch.plane().is_none() { stretch.length_mm() } else { 0.0 };
        }
    }
    println!(
        "surroundings in {:.0?}: {stretches} stretches, {total:.0} mm of track, {bare:.0} mm without a plane",
        start.elapsed()
    );
    let start = Instant::now();
    let breaks: usize = (0..copper.nets.len()).map(|net| copper.breaks(net).len()).sum();
    println!("breaks in {:.0?}: {breaks}", start.elapsed());
    let wanted = args.next();
    let start = Instant::now();
    let (mut worst, mut open) = (Vec::new(), Vec::new());
    for (id, net) in copper.nets.iter().enumerate().filter(|(_, net)| net.pads.len() > 1) {
        if wanted.as_ref().is_some_and(|wanted| *wanted != net.name) {
            continue;
        }
        let began = Instant::now();
        let network = Network::new(&copper, id);
        let Some(direct) = network.from_pad(net.pads[0]) else { continue };
        let mut most = (0.0, String::new());
        for pad in &net.pads[1..] {
            match direct.resistance(*pad) {
                Some(value) if value.value > most.0 => most = (value.value, copper.pad_name(*pad)),
                Some(_) => {}
                None => open.push(format!("{}:{}", net.name, copper.pad_name(*pad))),
            }
        }
        worst.push((
            most.0,
            format!(
                "{} {} to {}: {:.1} mΩ, {} nodes, {:.0?}",
                net.name,
                copper.pad_name(net.pads[0]),
                most.1,
                most.0 * 1e3,
                network.nodes(),
                began.elapsed()
            ),
        ));
    }
    println!("resistances in {:.0?}; not connected: {} {:?}", start.elapsed(), open.len(), &open[..open.len().min(12)]);
    worst.sort_by(|a, b| b.0.total_cmp(&a.0));
    worst.iter().take(6).for_each(|(_, line)| println!("  {line}"));
    worst.sort_by_key(|(_, line)| {
        std::cmp::Reverse(line.split(", ").nth(1).and_then(|n| n.split(' ').next()?.parse::<usize>().ok()))
    });
    worst.iter().take(4).for_each(|(_, line)| println!("  {line}"));
    Ok(())
}
