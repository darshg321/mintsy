//! Where things are on the board, for drawing it. Millimetres, y down, angles counter-clockwise, as in `KiCad`.
use serde::Serialize;

#[derive(Debug, Default, Clone, Serialize)]
pub struct Layout {
    pub footprints: Vec<Footprint>,
    pub pads: Vec<Pad>,
    /// The board edge: one list of points per line, arc or circle, not joined up.
    pub outline: Vec<Vec<[f64; 2]>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Footprint {
    #[serde(rename = "ref")]
    pub reference: String,
    pub value: String,
    pub x: f64,
    pub y: f64,
    pub degrees: f64,
    /// Mounted on the bottom.
    pub back: bool,
}

/// A pad with copper. Holes without copper are left out.
#[derive(Debug, Clone, Serialize)]
pub struct Pad {
    #[serde(rename = "ref")]
    pub reference: String,
    /// Empty for copper without a pin.
    pub number: String,
    /// `KiCad`'s name: "rect", "roundrect", "oval", "circle", "custom"...
    pub shape: String,
    /// Centre.
    pub x: f64,
    pub y: f64,
    /// Before rotation. For custom pads this is only the anchor: use `bounds`.
    pub width: f64,
    pub height: f64,
    /// On the board, footprint rotation included.
    pub degrees: f64,
    /// Drawn extent on the board: left, top, right, bottom.
    pub bounds: [f64; 4],
    /// Drill of a plated hole; 0 for surface mount pads.
    pub drill: f64,
    /// Copper layers, e.g. `["F.Cu"]`.
    pub layers: Vec<String>,
    /// Net name written in the board file. `None` for unused pads.
    pub net: Option<String>,
}

impl Layout {
    pub fn pads_of<'a>(&'a self, reference: &'a str) -> impl Iterator<Item = &'a Pad> {
        self.pads.iter().filter(move |pad| pad.reference == reference)
    }

    /// The first pad with this number.
    pub fn pad(&self, reference: &str, number: &str) -> Option<&Pad> {
        self.pads.iter().find(|pad| pad.reference == reference && pad.number == number)
    }

    /// Left, top, right and bottom of the board edge, or of the pads if no edge is drawn.
    pub fn extent(&self) -> Option<[f64; 4]> {
        let grow = |sum: Option<[f64; 4]>, b: [f64; 4]| {
            Some(sum.map_or(b, |s| [s[0].min(b[0]), s[1].min(b[1]), s[2].max(b[2]), s[3].max(b[3])]))
        };
        let edge = self.outline.iter().flatten().map(|p| [p[0], p[1], p[0], p[1]]).fold(None, grow);
        edge.or_else(|| self.pads.iter().map(|pad| pad.bounds).fold(None, grow))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CopperKind {
    Track,
    Via,
    Zone,
    /// Lines and shapes drawn on a copper layer.
    Drawing,
}

/// One piece of copper that is not a pad. Coordinates as in `Layout`.
#[derive(Debug, Clone, Serialize)]
pub struct Copper {
    pub kind: CopperKind,
    /// Net name written in the board file.
    pub net: Option<String>,
    /// Copper layers, e.g. `["F.Cu"]`. A via lists every layer it joins.
    pub layers: Vec<String>,
    /// Corners. Curves are already flattened; a via is a single point.
    pub points: Vec<[f64; 2]>,
    /// Pen width: the track width, the via diameter, 0 for zones.
    pub width: f64,
    /// Close the outline and fill it (even-odd; holes are joined to the edge by slits). Otherwise draw a line with
    /// round ends.
    pub filled: bool,
}
