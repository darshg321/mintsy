//! Prints what happens on the pins of one chip or on one net: `tap U6 [count] [fault...]`. With `second` among the
//! faults it listens to the restart after the settings were saved instead of to the first start.
use board::TraceEvent;
use e2e::{Bench, Setup};

fn main() -> Result<(), String> {
    let mut arguments = std::env::args().skip(1);
    let chip = arguments.next().ok_or("which chip?")?;
    let mut left: usize = arguments.next().and_then(|n| n.parse().ok()).unwrap_or(100);
    let (words, faults): (Vec<String>, Vec<String>) = arguments.partition(|word| word == "second");
    let setup = Setup { faults, ..Setup::healthy() };
    let mut bench = Bench::new(&setup)?;
    if !words.is_empty() {
        bench.run_ms(1000)?;
        bench.machine.board().set_trace(true);
        bench.type_settings(&setup.settings, 6_000_000_000)??;
    }
    bench.machine.board().set_trace(true);
    for _ in 0..3000 {
        bench.run_ms(1)?;
        let events = bench.machine.board().take_trace();
        let board = bench.machine.board();
        for event in events {
            let (ns, part, text) = match event {
                TraceEvent::Spi { ns, part, mosi, miso, .. } => (ns, board.part_name(part), format!("{mosi:02x}/{miso:02x}")),
                TraceEvent::I2c { ns, part, kind, byte, .. } => {
                    (ns, part.map_or("nobody", |p| board.part_name(p)), format!("{kind:?} {byte:02x}"))
                }
                TraceEvent::Level { ns, net, level } => (ns, board.net_name(net), format!("{level:?}")),
                _ => continue,
            };
            if part == chip && left > 0 {
                left -= 1;
                println!("{:>12.3} us {chip} {text}", ns as f64 / 1e3);
            }
        }
        if left == 0 {
            break;
        }
    }
    for finding in bench.machine.board().findings() {
        println!("{:?} {} {}", finding.severity, finding.brief(), finding.text());
    }
    Ok(())
}
