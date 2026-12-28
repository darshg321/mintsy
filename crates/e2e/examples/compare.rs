//! A board with ideal wires and with its real copper: `cargo run --profile fast -p e2e --example compare -- boards/x [seconds] [ideal|real]`.
//! Shows the findings that only one of them has, and what each costs.
use kicad::Physics;
use machine::Machine;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Instant;

fn main() -> Result<(), String> {
    linked::register();
    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or("which board?")?;
    let seconds: f64 = args.next().map_or(Ok(2.0), |text| text.parse()).map_err(|_| "seconds?")?;
    let only = args.next();
    let mut seen: Vec<(Physics, BTreeMap<String, String>)> = Vec::new();
    for physics in [Physics::Ideal, Physics::Real] {
        if only.as_deref().is_some_and(|only| only != if physics == Physics::Real { "real" } else { "ideal" }) {
            continue;
        }
        let mut loaded =
            kicad::load_board(Path::new(&path), kicad::Source::Schematic, &[]).map_err(|error| format!("{error:#}"))?;
        loaded.physics = physics;
        let start = Instant::now();
        let mut machine = Machine::new(&loaded.spec, linked::model, &loaded.programs)?;
        circuit::lay(&loaded, machine.board());
        let on = start.elapsed();
        let result = machine.run_for(1_000_000);
        let first = start.elapsed() - on;
        let start = Instant::now();
        let result = result.and_then(|()| machine.run_for((seconds * 1e9) as u64));
        println!(
            "{physics:?}: on in {on:.0?}, first ms {first:.0?}, {seconds} s in {:.2?} {}",
            start.elapsed(),
            result.err().unwrap_or_default()
        );
        if let Some(spectrum) = machine.board().spectrum() {
            show(machine.board(), &spectrum);
        }
        let findings = machine
            .board()
            .findings()
            .iter()
            .map(|finding| (finding.brief(), format!("{:?} x{}: {}", finding.severity, finding.count, finding.text())));
        seen.push((physics, findings.collect()));
    }
    for (index, (physics, own)) in seen.iter().enumerate() {
        println!("-- only {physics:?} ({} in all)", own.len());
        for (brief, text) in own.iter().filter(|(brief, _)| seen.len() < 2 || !seen[1 - index].1.contains_key(*brief)) {
            println!("{brief}\n    {text}");
        }
    }
    Ok(())
}

/// The strongest wires, and how far their field is from 40 dBµV/m, the lowest limit for homes at 3 m.
fn show(board: &board::Fabric, spectrum: &board::Spectrum) {
    let worst = |field: &[board::Field]| {
        let places = field.iter().zip(&spectrum.hertz).map(|(field, hertz)| (field[1], field[0], field[2], hertz / 1e6));
        places.max_by(|a, b| a.0.total_cmp(&b.0)).unwrap_or_default()
    };
    let (all, low, high, mhz) = worst(&spectrum.total);
    println!("field at 3 m: {all:.0} dBµV/m ({low:.0} to {high:.0}) at {mhz:.0} MHz");
    let mut wires: Vec<_> = spectrum.wires.iter().map(|wire| (worst(&wire.field), wire)).collect();
    wires.sort_by(|a, b| b.0.0.total_cmp(&a.0.0));
    for ((level, _, _, mhz), wire) in wires.iter().take(5) {
        println!("  {level:.0} at {mhz:.0} MHz: {} {:?}", board.net_name(wire.traffic.net), wire.traffic.rate);
    }
}
