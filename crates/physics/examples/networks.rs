//! Extracts the networks of a board and tries them: `cargo run -p physics --example networks -- board.kicad_pcb [GND]`. Which part is what is
//! guessed from the references, which is good enough to see times and orders of magnitude.
use kicad::layout::Layout;
use physics::capacitor::{Case, Dielectric, body_inductance, series_resistance, under_voltage};
use physics::line::Lines;
use physics::rail::Member;
use physics::supply::{Placed, Supplies};
use physics::wiring::{Pin, Wiring};
use physics::{Copper, Unit, radiate, readable};
use std::path::Path;
use std::time::Instant;

fn farad(value: &str) -> Option<f64> {
    let value = value.split_whitespace().next()?.replace('µ', "u").replace(['F', 'f'], "");
    let at = value.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(value.len());
    let factor = match value[at..].chars().next() {
        Some('p') => 1e-12,
        Some('n') => 1e-9,
        Some('u') => 1e-6,
        _ => return None,
    };
    Some(value[..at].parse::<f64>().ok()? * factor)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let path = args.next().ok_or("which board?")?;
    let ground = args.next().unwrap_or_else(|| "GND".to_owned());
    let layout = Layout::load(Path::new(&path)).map_err(|error| format!("{error:#}"))?;
    let copper = Copper::new(&layout);
    let lines = Lines::new(&copper);
    let ground = copper.net(&ground).ok_or("no such ground")?;
    let kind = |pad: usize| layout.part_of(&layout.pads[pad]).reference.chars().next().unwrap_or(' ');
    let start = Instant::now();
    let supplies = Supplies::new(&lines, ground).ok_or("the ground has no pads")?;
    println!("ground solved in {:.0?}", start.elapsed());
    let mut signals = Vec::new();
    for (id, net) in copper.nets.iter().enumerate().filter(|(id, net)| *id != ground && net.pads.len() > 1) {
        let capacitors: Vec<usize> = net.pads.iter().copied().filter(|pad| kind(*pad) == 'C').collect();
        if capacitors.len() < 2 {
            signals.push(id);
            continue;
        }
        let other =
            |pad: usize| layout.part_of(&layout.pads[pad]).pad_range().find(|other| layout.pads[*other].net == Some(ground));
        let chips = net.pads.iter().copied().filter(|pad| kind(*pad) == 'U');
        let mut placed: Vec<Placed> = Vec::new();
        for chip in chips {
            let Some(back) = other(chip) else { continue };
            let member = if placed.is_empty() {
                Member::Source { ohms: 0.02, henry: 200e-9 }
            } else {
                Member::Load { farad: 1e-9, ohms: 0.1, henry: 1e-9 }
            };
            placed.push(Placed { supply: chip, ground: back, member });
        }
        for pad in &capacitors {
            let part = layout.part_of(&layout.pads[*pad]);
            let (Some(back), Some(farad)) = (other(*pad), farad(&part.value)) else { continue };
            let code = ["0201", "0402", "0603", "0805", "1206", "1210"]
                .into_iter()
                .find(|code| part.footprint.contains(&format!("_{code}_")));
            let case = Case::imperial(code.unwrap_or("0603")).ok_or("size")?;
            let member = Member::Capacitor {
                farad: under_voltage(farad, 3.3, Dielectric::Ferroelectric, case).value,
                ohms: series_resistance(farad).value,
                henry: body_inductance(case).value * 0.5,
            };
            placed.push(Placed { supply: *pad, ground: back, member });
        }
        let start = Instant::now();
        let Some((rail, there)) = supplies.rail(id, &placed) else {
            let has_source = matches!(placed.first(), Some(Placed { member: Member::Source { .. }, .. }));
            let why = if has_source { "but NO network came out of it" } else { "no chip among them that could be the source" };
            println!("{}: {} members, {why}", net.name, placed.len());
            continue;
        };
        let built = start.elapsed();
        if rail.loads().is_empty() {
            println!("{}: {} of {} connected, no chip that draws from it", net.name, there.len(), placed.len());
            continue;
        }
        println!(
            "{}: {} capacitors, {} of {} connected, built in {built:.0?}",
            net.name,
            capacitors.len(),
            there.len(),
            placed.len()
        );
        for (load, member) in rail.loads().iter().enumerate().take(3) {
            let name = copper.pad_name(placed[there[*member]].supply);
            let ohms = |hertz: f64| readable(rail.impedance(load, hertz), Unit::Ohm);
            let sag = rail.sag(load, 0.1, 1e-9, 1e-6, 10);
            let sharp = rail.resonances(load).into_iter().filter(|r| r.quality > 1.5).max_by(|a, b| a.ohms.total_cmp(&b.ohms));
            let start = Instant::now();
            let mut state = rail.start();
            for turn in 0..1000 {
                rail.load(&mut state, load, f64::from(turn % 2) * 0.1);
                rail.advance(&mut state, 1e-7);
            }
            let each = start.elapsed() / 1000;
            println!(
                "  {name}: {} at 100 kHz, {} at 10 MHz, {} at 100 MHz; 100 mA in 1 ns: {} after {}; worst swing {:?}; a step takes {each:.0?}",
                ohms(1e5),
                ohms(1e7),
                ohms(1e8),
                sag.deepest,
                readable(sag.at, Unit::Second),
                sharp.map(|r| (readable(r.hertz, Unit::Hertz), readable(r.ohms, Unit::Ohm)))
            );
        }
    }
    let start = Instant::now();
    let pins: Vec<Pin> =
        signals.iter().flat_map(|net| &copper.nets[*net].pads).map(|pad| Pin { pad: *pad, farad: 4e-12, ohms: None }).collect();
    let wiring = Wiring::new(&lines, &signals, &pins, &[]);
    println!("{} signal nets in {:.0?}, {} cross-sections solved", signals.len(), start.elapsed(), lines.sections());
    let start = Instant::now();
    let hertz = radiate::frequencies(30e6, 1e9, 20);
    let mut found = Vec::new();
    for net in &signals {
        let Some(driver) = copper.nets[*net].pads.iter().copied().find(|pad| kind(*pad) == 'U') else { continue };
        let Some(answer) = wiring.answer(driver, 30.0, 2e-9, &[]) else { continue };
        let Some(edge) = wiring.spectrum(driver, 30.0, 2e-9, &hertz) else { continue };
        let mut seen = (0.0, 0.0, 0);
        for pad in copper.nets[*net].pads.iter().filter(|pad| **pad != driver) {
            if let Some(crossings) = answer.crossings(*pad, 0.0, 3.3, 0.8, 2.0) {
                seen = (crossings.first.unwrap_or(9.0).max(seen.0), crossings.highest.max(seen.1), crossings.count.max(seen.2));
            }
        }
        let victim = answer
            .victims
            .iter()
            .map(|v| (v.volts.iter().fold(0.0_f32, |m, v| m.max(v.abs())), v.pad))
            .max_by(|a, b| a.0.total_cmp(&b.0));
        let clock = radiate::Traffic::Clock { hertz: 10e6, skew: 0.1 };
        let strongest = hertz
            .iter()
            .map(|hertz| (radiate::traces(&edge, 3.3, clock, *hertz, 3.0).value, *hertz))
            .max_by(|a, b| a.0.total_cmp(&b.0));
        found.push((
            seen.1,
            format!(
                "{}: arrives {}, up to {:.2} V, {} edges; neighbour {:?}; 10 MHz clock {:.0?} dBµV/m",
                copper.nets[*net].name,
                readable(seen.0, Unit::Second),
                seen.1,
                seen.2,
                victim.map(|(v, pad)| (v, copper.pad_name(pad))),
                strongest
            ),
        ));
    }
    println!("{} answers with spectrum in {:.0?}", found.len(), start.elapsed());
    found.sort_by(|a, b| b.0.total_cmp(&a.0));
    found.iter().take(8).for_each(|(_, line)| println!("  {line}"));
    Ok(())
}
