//! Copper and silkscreen of the board as four layers of SVG for the page.
use kicad::{Drawing, Side};
use std::fmt::Write as _;
use std::path::Path;

/// SVG fragments in board millimetres. They use `currentColor` for ink and `--hole` for holes, so the page
/// decides the colours.
#[derive(Debug, Default)]
pub struct Artwork {
    layers: Vec<(&'static str, String)>,
}

impl Artwork {
    pub fn plot(pcb: &Path) -> Result<Self, String> {
        kicad::draw(pcb).map(|board| Self::of(&board)).map_err(|e| format!("{e:#}"))
    }

    fn of(board: &Drawing) -> Self {
        let copper = |side: &Side, is_front: bool| {
            let mut svg = String::from("<g fill=\"currentColor\">");
            for net in &side.copper {
                area(&mut svg, &net.zones, "");
                lines(&mut svg, &net.tracks);
            }
            let pads = board.parts.iter().flat_map(|part| &part.pads);
            pads.filter(|pad| if is_front { pad.front } else { pad.back }).for_each(|pad| area(&mut svg, &pad.d, ""));
            area(&mut svg, &board.holes, " style=\"fill:var(--hole)\"");
            svg + "</g>"
        };
        let silk = |side: &Side| {
            let mut svg = String::from("<g fill=\"currentColor\">");
            area(&mut svg, &side.silk_areas, "");
            lines(&mut svg, &side.silk);
            svg + "</g>"
        };
        let (front, back) = (&board.front, &board.back);
        let copper = [("front-copper", copper(front, true)), ("back-copper", copper(back, false))];
        Self { layers: copper.into_iter().chain([("front-silk", silk(front)), ("back-silk", silk(back))]).collect() }
    }

    pub fn layer(&self, name: &str) -> Option<&str> {
        self.layers.iter().find(|(n, _)| *n == name).map(|(_, svg)| svg.as_str())
    }
}

fn area(svg: &mut String, d: &str, style: &str) {
    if !d.is_empty() {
        let _ = write!(svg, "<path{style} d=\"{d}\"/>");
    }
}

fn lines(svg: &mut String, lines: &[(f64, String)]) {
    for (width, d) in lines {
        let _ = write!(
            svg,
            "<path fill=\"none\" stroke=\"currentColor\" stroke-linecap=\"round\" stroke-width=\"{width}\" d=\"{d}\"/>"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_board_file_becomes_four_layers() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../kicad/tests/files/kicad10/board.kicad_pcb");
        let art = Artwork::plot(&path).unwrap();
        let layer = |name: &str| art.layer(name).unwrap();
        // four pads, tracks of two nets and a via on the front; four pads, the via and an area on the back; holes on both
        assert_eq!(["front-copper", "back-copper"].map(|name| layer(name).matches("<path").count()), [4 + 3 + 1, 4 + 1 + 1 + 1]);
        assert!(layer("front-copper").contains("var(--hole)") && !layer("front-silk").contains("var(--hole)"));
        assert!(layer("back-silk").contains("stroke-width=\"0.15\""));
        assert!(Artwork::plot(Path::new("/no/board")).is_err() && art.layer("x").is_none());
    }
}
