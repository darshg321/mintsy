//! What the picture of a board costs: `weigh FILE.kicad_pcb`.
use std::time::Instant;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for file in std::env::args().skip(1) {
        let start = Instant::now();
        let drawing = kicad::draw(file.as_ref())?;
        let drawn = start.elapsed();
        let picture = gui::picture::Picture::new(&drawing);
        let (triangles, corners) = picture.weight();
        println!(
            "{file}: read {drawn:.0?}, made ready {:.0?}, {triangles} triangles, {corners} corners",
            start.elapsed() - drawn
        );
    }
    Ok(())
}
