//! How fast the evaluator runs: `cargo run --profile fast -p ice40 --example speed -- [--cycles N] file.bin ...`.
//! Time is processor time of this thread, so that other programs disturb less.
//! All inputs stay high, as idle serial lines and released buttons do; every internal clock gets N cycles.
use ice40::bitstream::Bitstream;
use ice40::design::Design;
use std::time::Instant;

/// Seconds that this thread has run, or wall-clock time where Linux does not tell.
fn worked(since: Instant) -> f64 {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
    let ns = text.split(' ').next().and_then(|t| t.parse::<f64>().ok());
    ns.map_or_else(|| since.elapsed().as_secs_f64(), |ns| ns / 1e9)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut cycles = 2_000_000;
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        if argument == "--cycles" {
            cycles = arguments.next().ok_or("--cycles needs a number")?.parse()?;
            continue;
        }
        let image = Bitstream::parse(&std::fs::read(&argument)?).map_err(|e| e.to_string())?;
        let started = Instant::now();
        let mut design = Design::new(&image)?;
        let ready = started.elapsed();
        let engine = &mut design.engine;
        for pad in &design.pads {
            engine.set(pad.input, true);
        }
        let clocks: Vec<usize> = design.clocks.iter().map(|c| c.input).collect();
        let plls = design.specials.iter().filter(|s| s.cell.kind == "PLL");
        let mut plls: Vec<usize> = plls.filter_map(|p| p.output("GLOBAL_A").or(p.output("CORE_A"))).collect();
        for special in &design.specials {
            special.output("LOCK").into_iter().for_each(|lock| engine.set(lock, true));
        }
        plls.extend(clocks);
        let name = argument.rsplit('/').next().unwrap_or(&argument);
        println!("{name}: {:?} gates, flip-flops, blocks; ready in {ready:.1?}", design.size);
        for clock in plls {
            if engine.is_unused(clock) {
                continue;
            }
            let falling = engine.needs_falling(clock);
            engine.evaluations = 0;
            let from = worked(started);
            for _ in 0..cycles {
                if falling {
                    engine.set(clock, true);
                    engine.set(clock, false);
                } else {
                    engine.pulse(clock);
                }
            }
            let seconds = worked(started) - from;
            println!(
                "  clock {clock}: {:.1} million cycles/s, {:.1} gates per cycle, {:.0} million gates/s{}",
                f64::from(cycles) / seconds / 1e6,
                engine.evaluations as f64 / f64::from(cycles),
                engine.evaluations as f64 / seconds / 1e6,
                if falling { ", both edges" } else { "" }
            );
        }
    }
    Ok(())
}
