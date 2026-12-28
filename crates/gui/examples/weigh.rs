//! What the picture of a board costs, and whether its areas are filled as they should be: `weigh FILE.kicad_pcb`.
use gui::shape::{Patch, pieces};
use std::collections::BTreeMap;
use std::time::Instant;

const SCALES: [f32; 6] = [100.0, 20.0, 8.0, 4.0, 2.0, 1.0];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for file in std::env::args().skip(1) {
        let start = Instant::now();
        let drawing = kicad::draw(file.as_ref())?;
        let drawn = start.elapsed();
        let picture = gui::picture::Picture::new(&drawing);
        let (triangles, corners) = picture.weight();
        println!(
            "{file}: read {drawn:.0?}, made ready {:.0?}, {triangles} triangles, {corners} corners",
            start.elapsed().saturating_sub(drawn)
        );
        // by what it is: patches, and corners in all
        let mut kinds: BTreeMap<String, (usize, [usize; 6])> = BTreeMap::new();
        for (ink, patch) in picture.front.copper.iter().chain(&picture.front.pads) {
            let name = format!("{ink:?}");
            let own = kinds.entry(name.split('(').next().unwrap_or_default().to_owned()).or_default();
            own.0 += 1;
            for (sum, scale) in own.1.iter_mut().zip(SCALES) {
                *sum += patch.at(scale).corners.len();
            }
        }
        println!("  front, corners at {SCALES:?} pixels per millimetre: {kinds:?}");
        let zones = [&drawing.front, &drawing.back]
            .into_iter()
            .flat_map(|side| &side.copper)
            .map(|copper| (copper.net.clone(), &copper.zones));
        let areas = zones.chain([(Some("outline".into()), &drawing.outline), (Some("silk".into()), &drawing.front.silk_areas)]);
        for (name, path) in areas {
            for area in pieces(path) {
                let (covered, size) = Patch::covered(&[&area]);
                if (covered - size).abs() > 0.001 * size.max(1.0) {
                    println!(
                        "  {}: {} corners, {covered:.2} of {size:.2} mm2 from {:?}",
                        name.clone().unwrap_or_default(),
                        area.len(),
                        area[0]
                    );
                }
            }
        }
    }
    Ok(())
}
