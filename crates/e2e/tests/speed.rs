//! How long real boards take. Run by hand: `cargo test --profile fast -p e2e --test speed -- --ignored --nocapture --test-threads=1`,
//! with `BOARDSIM_BOARDS="pico corne"` only these.
#![allow(clippy::unwrap_used)]
use machine::Machine;
use std::path::Path;
use std::time::Instant;

fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/thread-self/stat").unwrap();
    let fields: Vec<f64> =
        stat.rsplit(')').next().unwrap().split_whitespace().skip(11).take(2).map(|n| n.parse().unwrap()).collect();
    (fields[0] + fields[1]) / 100.0
}

#[test]
#[ignore = "measures time"]
fn boards() {
    linked::register();
    let only = std::env::var("BOARDSIM_BOARDS").ok();
    let boards = [("mini-air", 6), ("ultisense", 4), ("icey", 3), ("pico", 4), ("corne", 2), ("picorom", 2)];
    for (name, seconds) in boards.into_iter().filter(|(name, _)| only.as_ref().is_none_or(|only| only.contains(name))) {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards").join(name);
        let mut loaded = kicad::load_board(&folder, kicad::Source::Schematic, &[]).unwrap();
        if std::env::var("BOARDSIM_PHYSICS").is_ok_and(|physics| physics == "ideal") {
            loaded.physics = kicad::Physics::Ideal;
        }
        let mut best = f64::INFINITY;
        for _ in 0..3 {
            let start = Instant::now();
            let mut machine = Machine::new(&loaded.spec, linked::model, &loaded.programs).unwrap();
            circuit::lay(&loaded, machine.board());
            usb::load_programs(&mut machine);
            let on = start.elapsed().as_secs_f64();
            machine.run_for(1_000_000_000).unwrap();
            let before = cpu_seconds();
            machine.run_for(seconds * 1_000_000_000).unwrap();
            best = best.min((cpu_seconds() - before) / seconds as f64);
            print!("[{on:.3}] ");
        }
        println!("{name}: {best:.3} s of processor time for a second of the board");
    }
}
