//! The board as it is drawn, for whoever judges or computes with it: `physics` and `review`.
//!
//! Only what the file says. What it leaves open is `None`, and nothing is assumed here: who needs a value that is missing
//! assumes one and says so. Positions and lengths are in millimetres in the coordinates of `KiCad`, copper layers are
//! indexes from 0 (front), nets are indexes into `Layout::nets`.
mod read;
mod rules;
#[cfg(test)]
mod tests;

pub use crate::geometry::{Bounds, Grid, Point, Shape};
pub use rules::{CustomRule, NetClass, Rules};

use crate::sexpr;
use anyhow::{Context, Result, bail};
use std::path::Path;

pub type NetId = usize;
/// One bit per copper layer, bit 0 is the front.
pub type Layers = crate::pcb::Layers;

#[derive(Debug, Clone, Default)]
pub struct Layout {
    /// Format of the file, a date such as 20241229.
    pub version: u32,
    /// Copper layers, front to back.
    pub layers: Vec<CopperLayer>,
    /// From the top of the board to its bottom. Empty if the file has none.
    pub stackup: Vec<StackLayer>,
    pub finish: Option<String>,
    /// "Impedance controlled" is ticked in the stackup.
    pub impedance_controlled: Option<bool>,
    /// "Castellated pads" and "plated board edge" are ticked in the stackup.
    pub castellated: bool,
    pub plated_edge: bool,
    /// Of the whole board. `KiCad` writes 1.6 if nobody has said anything.
    pub thickness: Option<f64>,
    /// Closed lines of the board's edge, the largest first: the outline, then cutouts and further boards.
    pub outline: Vec<Vec<Point>>,
    /// How many of them only close if gaps of up to 0.25 mm are bridged.
    pub nearly_closed: usize,
    /// Lines on the edge layer that close nothing.
    pub loose_edges: Vec<Vec<Point>>,
    pub nets: Vec<String>,
    pub tracks: Vec<Track>,
    pub vias: Vec<Via>,
    pub pads: Vec<Pad>,
    pub zones: Vec<Zone>,
    pub parts: Vec<Part>,
    /// Everything drawn that is no track, pad or zone: silkscreen, courtyards, mask openings, copper drawings...
    pub drawings: Vec<Drawn>,
    pub texts: Vec<Text>,
    /// How much larger than the pad the mask opening is, on each side, where neither pad nor part says otherwise.
    pub mask_margin: f64,
    pub mask_min_web: f64,
    /// Whether vias are covered by the mask unless they say otherwise, front and back.
    pub tented: [bool; 2],
    pub rules: Rules,
    /// Things that were not understood.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopperLayer {
    pub name: String,
    /// `signal`, `power`, `mixed` or `jumper`, as the designer has set it.
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StackLayer {
    pub name: String,
    pub kind: Stack,
    pub thickness: Option<f64>,
    pub material: Option<String>,
    pub epsilon_r: Option<f64>,
    pub loss_tangent: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stack {
    /// Index of the copper layer.
    Copper(usize),
    Core,
    Prepreg,
    Mask,
    Silk,
    Paste,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Track {
    pub start: Point,
    /// A point on the way, if it is an arc.
    pub mid: Option<Point>,
    pub end: Point,
    pub width: f64,
    pub layer: usize,
    pub net: Option<NetId>,
}

impl Track {
    /// The centre line; an arc in short pieces.
    pub fn points(&self) -> Vec<Point> {
        match self.mid {
            Some(mid) => crate::geometry::arc(self.start, mid, self.end),
            None => vec![self.start, self.end],
        }
    }

    pub fn length(&self) -> f64 {
        self.points().windows(2).map(|pair| pair[0].distance(pair[1])).sum()
    }

    pub fn shape(&self) -> Shape {
        Shape::stroke(self.points(), self.width / 2.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViaKind {
    Through,
    /// Blind or buried: it does not reach both sides.
    Blind,
    /// Drilled by laser.
    Micro,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Via {
    pub at: Point,
    pub size: f64,
    pub drill: f64,
    pub kind: ViaKind,
    /// First and last copper layer it reaches.
    pub from: usize,
    pub to: usize,
    pub net: Option<NetId>,
    /// Covered by the mask, front and back.
    pub tented: [bool; 2],
    pub filled: bool,
    /// Copper over the filling, as a via in a pad needs it.
    pub capped: bool,
    /// Copper rings are left out on inner layers where nothing is connected.
    pub bare_inside: bool,
}

impl Via {
    pub fn layers(&self) -> Layers {
        (self.from..=self.to).fold(0, |set, layer| set | 1 << layer)
    }

    pub fn shape(&self) -> Shape {
        Shape::stroke(vec![self.at], self.size / 2.0)
    }

    pub fn ring(&self) -> f64 {
        (self.size - self.drill) / 2.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hole {
    pub at: Point,
    /// Width and length; the same number twice for a round hole.
    pub size: [f64; 2],
    /// Direction of the longer axis against x, as `KiCad` counts angles. Only matters for slots.
    pub degrees: f64,
    pub plated: bool,
}

impl Hole {
    pub fn is_slot(&self) -> bool {
        (self.size[0] - self.size[1]).abs() > 1e-6
    }

    /// The narrower side: the diameter of the tool.
    pub fn width(&self) -> f64 {
        self.size[0].min(self.size[1])
    }

    pub fn shape(&self) -> Shape {
        let half = (self.size[0] - self.size[1]) / 2.0;
        let along = if half > 0.0 { Point::new(half, 0.0) } else { Point::new(0.0, half) };
        let ends = [along, Point::new(-along.x, -along.y)].map(|p| p.rotated(self.degrees).offset(self.at));
        Shape::stroke(if self.is_slot() { ends.to_vec() } else { vec![self.at] }, self.width() / 2.0)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Pad {
    /// Index into `Layout::parts`.
    pub part: usize,
    /// Empty for copper without a pin.
    pub number: String,
    /// Name of the pin in the schematic, and its electrical type as `KiCad` calls it (`power_in`, `passive`...).
    pub function: String,
    pub pin_type: String,
    pub net: Option<NetId>,
    pub at: Point,
    /// Angle on the board.
    pub degrees: f64,
    pub size: [f64; 2],
    /// Copper of the pad; the shape of the front if it differs by layer.
    pub shapes: Vec<Shape>,
    /// 0 for a hole or an opening without copper.
    pub layers: Layers,
    pub hole: Option<Hole>,
    /// Openings in the mask and in the stencil, front and back.
    pub mask: [bool; 2],
    pub paste: [bool; 2],
    /// How much larger the mask opening is than the pad.
    pub mask_margin: f64,
    pub is_smd: bool,
    pub is_castellated: bool,
    pub is_fiducial: bool,
    pub is_test_point: bool,
    pub is_heatsink: bool,
    pub is_bga: bool,
    /// How a zone joins it, if the pad or its part says so itself.
    pub zone_joint: Option<ZoneJoint>,
    /// Its index in `Pcb::pads`, which only has pads with copper.
    pub copper_index: Option<usize>,
}

impl Pad {
    pub fn is_on(&self, layer: usize) -> bool {
        self.layers & 1 << layer != 0
    }

    pub fn bounds(&self) -> Option<Bounds> {
        self.shapes.iter().map(|shape| shape.bounds).reduce(Bounds::joined)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZoneJoint {
    /// Left out by the zone.
    None,
    #[default]
    Thermal,
    Solid,
    /// Spokes for pads with a hole, solid for the others.
    ThermalForHoles,
}

#[derive(Debug, Clone, Default)]
pub struct Zone {
    pub name: String,
    pub net: Option<NetId>,
    /// Layers it is meant for.
    pub layers: Layers,
    pub priority: u32,
    pub clearance: f64,
    pub min_width: f64,
    pub joint: ZoneJoint,
    pub thermal_gap: f64,
    pub thermal_bridge: f64,
    pub is_teardrop: bool,
    /// What may not be in it, if it is a rule area. Then it has no copper.
    pub keepout: Option<Keepout>,
    /// As drawn by the designer.
    pub outline: Vec<Vec<Point>>,
    /// Copper that was filled in: layer and area.
    pub filled: Vec<(usize, Shape)>,
}

impl Zone {
    /// It should have copper, and nobody has filled it before the file was written.
    pub fn is_unfilled(&self) -> bool {
        self.keepout.is_none() && self.layers != 0 && self.filled.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Keepout {
    pub tracks: bool,
    pub vias: bool,
    pub pads: bool,
    pub copper: bool,
    pub footprints: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Part {
    pub reference: String,
    pub value: String,
    pub footprint: String,
    pub description: String,
    pub back: bool,
    pub at: Point,
    pub degrees: f64,
    pub is_smd: bool,
    pub is_through_hole: bool,
    /// Do not populate.
    pub is_fitted: bool,
    /// Only on the board: a logo, a hole, a fiducial.
    pub is_board_only: bool,
    pub in_positions: bool,
    pub may_lack_courtyard: bool,
    pub may_bridge_mask: bool,
    pub is_net_tie: bool,
    /// Closed lines of its courtyard, front and back.
    pub courtyard: [Vec<Vec<Point>>; 2],
    /// Range in `Layout::pads`.
    pub first_pad: usize,
    pub pads: usize,
}

impl Part {
    pub fn pad_range(&self) -> std::ops::Range<usize> {
        self.first_pad..self.first_pad + self.pads
    }
}

/// Layers for drawings. The number is 0 for the front, 1 for the back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Sheet {
    Copper(usize),
    Silk(usize),
    Mask(usize),
    Paste(usize),
    Courtyard(usize),
    Fab(usize),
    Edge,
}

#[derive(Debug, Clone)]
pub struct Drawn {
    pub on: Sheet,
    /// Index into `Layout::parts`.
    pub part: Option<usize>,
    pub net: Option<NetId>,
    /// Width of the pen; 0 for an area without a border.
    pub width: f64,
    pub shape: Shape,
}

#[derive(Debug, Clone)]
pub struct Text {
    pub on: Sheet,
    pub part: Option<usize>,
    pub what: TextKind,
    pub text: String,
    pub at: Point,
    /// Height and width of a letter, and of the pen.
    pub height: f64,
    pub width: f64,
    pub thickness: f64,
    /// Written with a font of the computer. The strokes are then only about where the letters are.
    pub is_outline_font: bool,
    pub strokes: Vec<Shape>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextKind {
    Reference,
    Value,
    Other,
}

impl Layout {
    /// Reads the board, and the rules of the project beside it.
    pub fn load(path: &Path) -> Result<Self> {
        let text = host::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        let mut layout = Self::parse(&text).with_context(|| format!("cannot understand {}", path.display()))?;
        let project = path.with_extension("kicad_pro");
        if host::fs::is_file(&project) {
            match Rules::load(&project) {
                Ok(rules) => layout.rules = rules,
                Err(error) => layout.notes.push(format!("the design rules of the project cannot be read: {error:#}")),
            }
        }
        Ok(layout)
    }

    pub fn parse(text: &str) -> Result<Self> {
        let tree = sexpr::parse(text)?;
        let root = tree.root();
        if root.name() != "kicad_pcb" {
            bail!("line {}: not a KiCad board (it starts with '{}')", root.line(), root.name());
        }
        read::board(root)
    }

    pub fn net_name(&self, net: Option<NetId>) -> &str {
        net.and_then(|net| self.nets.get(net)).map_or("", String::as_str)
    }

    pub fn part_of(&self, pad: &Pad) -> &Part {
        &self.parts[pad.part]
    }

    pub fn pads_of(&self, part: usize) -> &[Pad] {
        self.parts.get(part).and_then(|part| self.pads.get(part.pad_range())).unwrap_or_default()
    }

    /// The box around the board's edge.
    pub fn bounds(&self) -> Option<Bounds> {
        let points = self.outline.iter().chain(&self.loose_edges).flatten();
        points.map(|p| Bounds { min: *p, max: *p }).reduce(Bounds::joined)
    }

    /// Copper of a layer by thickness, if the stackup says it.
    pub fn copper_thickness(&self, layer: usize) -> Option<f64> {
        self.stackup.iter().find(|stack| stack.kind == Stack::Copper(layer))?.thickness
    }
}
