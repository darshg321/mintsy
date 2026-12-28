//! How long it takes to load a board: the first time, when modules are read from files, and the best of several times.
use std::time::Instant;
fn main() {
    for path in std::env::args().skip(1) {
        let mut times = Vec::new();
        for _ in 0..30 {
            let start = Instant::now();
            let loaded = kicad::load_board(path.as_ref(), kicad::Source::Schematic, &[]).expect("a board");
            times.push(start.elapsed());
            assert!(!loaded.spec.parts.is_empty());
        }
        println!("{path}: first {:?}, best {:?}", times[0], times.iter().min().expect("times"));
    }
}
