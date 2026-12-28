//! How long it takes to load a board, best of several times.
use std::time::Instant;
fn main() {
    for path in std::env::args().skip(1) {
        let mut best = std::time::Duration::MAX;
        for _ in 0..30 {
            let start = Instant::now();
            let loaded = kicad::load_board(path.as_ref(), kicad::Source::Schematic, &[]).expect("a board");
            best = best.min(start.elapsed());
            assert!(!loaded.spec.parts.is_empty());
        }
        println!("{path}: {best:?}");
    }
}
