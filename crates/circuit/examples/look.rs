//! What the copper of a board does to its edges, before anything runs: `cargo run -p circuit --example look -- boards/x`.
use board::{Fabric, PartId, Source};
use kicad::layout::Layout;
use std::path::Path;
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    linked::register();
    let path = std::env::args().nth(1).ok_or("which board?")?;
    let loaded = kicad::load_board(Path::new(&path), kicad::Source::Schematic, &[]).map_err(|error| format!("{error:#}"))?;
    let start = Instant::now();
    let layout = Layout::load(&loaded.pcb).map_err(|error| format!("{error:#}"))?;
    let fabric = Fabric::new(&loaded.spec, linked::model)?;
    println!("read in {:.0?}", start.elapsed());
    let start = Instant::now();
    let signals = circuit::Circuit::new(&loaded.spec, &fabric, &loaded.sits_at).signals(&layout);
    println!("wiring in {:.0?}", start.elapsed());
    for feeder in fabric.feeders() {
        println!(
            "{}: {:.2} V from {} with {:.3} ohms",
            fabric.net_name(feeder.net),
            feeder.volts,
            fabric.pin_label(feeder.pin),
            feeder.ohms
        );
    }
    for mut supply in board::Copper::supplies(&signals) {
        let chips = supply.chips().len();
        for chip in 0..chips {
            let name = fabric.pin_label(supply.chips()[chip][0]);
            supply.load(chip, 0.1);
            let only: Vec<f64> = (0..chips).map(|other| if other == chip { 0.0 } else { f64::INFINITY }).collect();
            let worst = supply.deepest(&only)[chip];
            supply.load(chip, 0.0);
            supply.advance(1.0);
            println!("  {name}: 100 mA more: {:.0?} mV after {:.0?} ns", worst.map(|w| w.0 * 1e3), worst.map(|w| w.1 * 1e9));
        }
    }
    let (mut count, mut spent) = (0, std::time::Duration::ZERO);
    for index in 0..loaded.spec.parts.len() {
        let part = PartId(index as u32);
        if fabric.pins(part).count() < 5 {
            continue;
        }
        for (pin, _) in fabric.pins(part) {
            if fabric.signal_of(pin).is_none() {
                continue;
            }
            let start = Instant::now();
            let Some(reply) = signals.answer(&Source { pin, ohms: 30.0, rise: None, held: &[], loose: &[] }) else { continue };
            spent += start.elapsed();
            count += 1;
            let most = |volts: &[f32]| volts.iter().copied().fold(0.0_f32, |most, v| most.max(v.abs()));
            let highest =
                reply.pins.iter().filter(|a| a.pin != pin).map(|a| (most(&a.volts), a.pin)).max_by(|a, b| a.0.total_cmp(&b.0));
            let loudest = reply.neighbours.iter().map(|a| (most(&a.volts), a.pin)).max_by(|a, b| a.0.total_cmp(&b.0));
            if highest.is_some_and(|h| h.0 > 1.35) || loudest.is_some_and(|l| l.0 > 0.2) {
                let show = |found: Option<(f32, board::PinId)>| {
                    found.map_or(String::new(), |(v, pin)| format!("{v:.2} at {}", fabric.pin_label(pin)))
                };
                println!("{}: peak {}, neighbour {}", fabric.pin_label(pin), show(highest), show(loudest));
            }
        }
    }
    println!("{count} answers, {:.0?} each", spent / count.max(1));
    Ok(())
}
