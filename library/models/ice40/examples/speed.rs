//! How fast designs run:
//! `cargo run --profile fast -p ice40 --example speed -- [--ms N] [--events] [--clock PIN HZ] [--uart PIN] [--first PIN FILE] file.bin ...`.
//! All pads stay high, as idle serial lines and released buttons do, except a clock at one pin, 15 MHz at pin 15 if nothing else is
//! said, for designs that use it. `--events` takes the slower evaluator, `--uart` sends characters at 3 Mbaud to a pin of the SG48, and `--first` sends a
//! file there before the measurement. Time is processor time of this thread, so that other programs disturb less.
use fpga::edges::{Beat, Rate};
use ice40::bitstream::Bitstream;
use ice40::clockwork;
use ice40::design::Design;
use std::time::Instant;

/// Seconds that this thread has run, or wall-clock time where Linux does not tell.
fn worked(since: Instant) -> f64 {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
    let ns = text.split(' ').next().and_then(|t| t.parse::<f64>().ok());
    ns.map_or_else(|| since.elapsed().as_secs_f64(), |ns| ns / 1e9)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (mut ms, mut waves, mut uart) = (20, true, None);
    let mut first: Option<(String, Vec<u8>)> = None;
    let mut clock = ("15".to_string(), 15_000_000);
    let mut arguments = std::env::args().skip(1);
    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--ms" => {
                ms = arguments.next().ok_or("--ms needs a number")?.parse()?;
                continue;
            }
            "--clock" => {
                let (Some(pin), Some(hertz)) = (arguments.next(), arguments.next()) else {
                    return Err("--clock needs a pin and hertz".into());
                };
                clock = (pin, hertz.parse()?);
                continue;
            }
            "--first" => {
                let (Some(pin), Some(file)) = (arguments.next(), arguments.next()) else {
                    return Err("--first needs a pin and a file".into());
                };
                first = Some((pin, std::fs::read(file)?));
                continue;
            }
            "--uart" => {
                uart = Some(arguments.next().ok_or("--uart needs a pin")?);
                continue;
            }
            "--events" => {
                waves = false;
                continue;
            }
            _ => {}
        }
        let image = Bitstream::parse(&std::fs::read(&argument)?).map_err(|e| e.to_string())?;
        let started = Instant::now();
        let mut design = Design::with_probes(&image, |_| false, waves)?;
        let ready = started.elapsed();
        let mut clocks = clockwork::of(&design, [48_000_000, 10_000]);
        let inputs: Vec<usize> = design.pads.iter().map(|pad| pad.input).collect();
        for input in inputs {
            design.engine.set(input, true);
        }
        clocks.update(&mut design.engine, 0);
        let input_of = |design: &Design, pin: &String| {
            let pio = design.device.package("sg48")?.iter().find(|p| p.0 == pin)?.1;
            Some(design.pad(pio)?.input)
        };
        if let Some(input) = input_of(&design, &clock.0) {
            clocks.set_beat(&mut design.engine, input, Some(Beat { start: 0, rising: true, rate: Rate::new(clock.1, 1) }), 0);
            clocks.update(&mut design.engine, 0);
        }
        let uart_input = uart.as_ref().and_then(|pin| input_of(&design, pin));
        // oscillators and PLLs start in the first 200 us
        let (mut now, mut changes, mut from, mut evaluations) = (0_u64, 0_u64, 0.0, 0);
        // 3 Mbaud, ten bits a character
        let greeting = first.as_ref().map_or(0, |(_, bytes)| bytes.len() as u64 * 10 * 1_000 / 3 + 100_000);
        for end in [200_000, 200_000 + greeting, 200_000 + greeting + ms * 1_000_000] {
            (changes, from, evaluations) = (0, worked(started), design.engine.evaluations());
            while now < end {
                // a character of 10 bits every 11 bits, with a pattern that changes
                let bit = now * 3 / 1_000;
                let stop = if uart.is_some() { ((bit + 1) * 1_000).div_ceil(3).min(end) } else { end };
                let mut stop = stop;
                if let Some((pin, bytes)) = first.as_ref().filter(|_| now >= 200_000 && end == 200_000 + greeting) {
                    let bit = (now - 200_000) * 3 / 1_000;
                    let byte = bytes.get((bit / 10) as usize).map_or(0x3FF, |byte| u16::from(*byte) << 1 | 0x200);
                    if let Some(input) = input_of(&design, pin) {
                        design.engine.set(input, byte >> (bit % 10) & 1 == 1);
                    }
                    stop = (200_000 + ((bit + 1) * 1_000).div_ceil(3)).min(end);
                }
                if let Some(input) = uart_input {
                    let level = bit % 11 > 8 || bit % 11 > 0 && (bit / 11 * 0x9E37_79B9) >> (bit % 11) & 1 == 1;
                    design.engine.set(input, level);
                }
                now = clocks.run(&mut design.engine, stop);
                changes += 1;
                if design.engine.take_changed() {
                    clocks.update(&mut design.engine, now);
                    design.engine.take_changed();
                }
            }
        }
        let seconds = worked(started) - from;
        let name = argument.rsplit('/').next().unwrap_or(&argument);
        let per_ms = (design.engine.evaluations() - evaluations) as f64 / ms as f64;
        println!(
            "{name}: {:?} gates, flip-flops, blocks; ready in {ready:.0?}; {:.4} times real time, {per_ms:.0} evaluations and {:.0} \
             visible changes per ms, {:.1} ns per evaluation",
            design.size,
            ms as f64 / 1e3 / seconds,
            changes as f64 / ms as f64,
            seconds * 1e9 / (per_ms * ms as f64).max(1.0),
        );
    }
    Ok(())
}
