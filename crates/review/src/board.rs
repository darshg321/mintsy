//! The board under review: its layout, and what the rules want to know about it more than once.
use crate::circuit::Circuit;
use crate::pieces::{Piece, Pieces};
use crate::ties::{self, Tie};
use crate::{Facts, Run};
use kicad::Loaded;
use kicad::layout::{Layout, NetId, Pad, Part, Point, Sheet, Stack, Track, Via};
use std::collections::{BTreeMap, BTreeSet};

/// 1 oz of copper on a square foot, in millimetres.
pub const OUNCE: f64 = 0.035;

#[derive(Debug)]
pub struct Board {
    pub name: String,
    pub layout: Layout,
    pub(crate) pieces: Pieces,
    pub(crate) circuit: Circuit,
    ties: Vec<Tie>,
    /// Capacitors that the data sheets of its parts ask for, with those that are there.
    pub(crate) asked: Vec<board::needs::Asked>,
    /// What happened while it ran, if it did.
    pub run: Option<Run>,
    /// Nets that the copper leaves in pieces, with the words of the comparison with the schematic.
    pub(crate) in_pieces: Vec<(String, String)>,
    /// Amperes that somebody has stated, by part or net.
    pub(crate) stated: BTreeMap<String, f64>,
    /// What the files do not say, and what was taken instead.
    pub assumed: Vec<String>,
}

impl Board {
    /// The board file alone.
    pub fn new(name: &str, layout: Layout) -> Self {
        Self::build(name, layout, None)
    }

    /// With what the schematic and the library say about its parts.
    pub fn with(name: &str, layout: Layout, loaded: &Loaded) -> Self {
        Self::build(name, layout, Some(loaded))
    }

    /// With readings from a run. They say better than names what voltage a net has.
    #[must_use]
    pub fn after(mut self, run: Run) -> Self {
        for (name, net) in self.layout.nets.iter().zip(&mut self.circuit.nets) {
            // a supply that was not plugged in still has its name
            if let Some(volts) = run.volts.get(name).filter(|volts| volts.abs() > 0.5) {
                net.volts = Some(*volts);
            }
        }
        self.run = Some(run);
        self
    }

    /// Whether there is a part, a net, or a part and a net of this name.
    pub fn has(&self, name: &str) -> bool {
        let is_part = |name: &str| self.layout.parts.iter().any(|part| part.reference == name);
        let is_net = |name: &str| self.layout.nets.iter().any(|net| net == name);
        is_part(name) || is_net(name) || name.split_once(':').is_some_and(|(part, net)| is_part(part) && is_net(net))
    }

    /// With currents that somebody knows and the library does not: amperes by part ("U2"), by part and net ("U2:/5V") or by net ("/5V").
    pub fn stating(mut self, amps: BTreeMap<String, f64>) -> Result<Self, String> {
        if let Some(name) = amps.keys().find(|name| !self.has(name)) {
            return Err(format!("there is no part and no net '{name}' to state a current for"));
        }
        self.stated = amps;
        Ok(self)
    }

    fn build(name: &str, mut layout: Layout, loaded: Option<&Loaded>) -> Self {
        // many leave a part out by its value, and draw it over the one that is there
        for part in &mut layout.parts {
            let value = part.value.to_uppercase();
            if matches!(value.trim(), "DNI" | "DNP" | "DNF" | "DO NOT INSTALL" | "DO NOT POPULATE" | "DO NOT FIT" | "NOT FITTED")
            {
                part.is_fitted = false;
            }
        }
        // the schematic says it too, and the board file only after somebody has carried it over
        let left_out =
            loaded.into_iter().flat_map(|loaded| &loaded.coverage).filter(|own| own.status == kicad::Status::NotFitted);
        let left_out: BTreeSet<&str> = left_out.map(|own| own.reference.as_str()).collect();
        for part in layout.parts.iter_mut().filter(|part| left_out.contains(part.reference.as_str())) {
            part.is_fitted = false;
        }
        let mut assumed = layout.notes.clone();
        let unfilled = layout.zones.iter().filter(|zone| zone.keepout.is_none() && zone.layers != 0 && zone.filled.is_empty());
        let unfilled = unfilled.count();
        if unfilled > 0 {
            assumed.push(format!("{unfilled} copper zones have no fill in the file and are not seen"));
        }
        let outline_fonts = layout.texts.iter().filter(|text| text.is_outline_font).count();
        if outline_fonts > 0 {
            assumed.push(format!("{outline_fonts} texts use a font of the computer; the width of their lines is not known"));
        }
        let (pieces, circuit) = (Pieces::new(&layout), Circuit::new(&layout, loaded));
        let ties = ties::find(&layout, &circuit);
        let mut asked = loaded.map_or_else(Vec::new, |loaded| board::needs::asked(&loaded.spec));
        let is_there = |name: &str| layout.parts.iter().find(|part| part.reference == name).is_none_or(|part| part.is_fitted);
        for own in &mut asked {
            own.there.retain(|(name, _)| is_there(name));
        }
        let compared = loaded.into_iter().flat_map(|loaded| &loaded.copper.findings);
        let in_pieces = compared
            .filter(|own| own.nets.len() == 1 && own.message.contains(" is one net in the schematic"))
            .map(|own| (own.nets[0].clone(), own.message.clone()))
            .collect();
        Self {
            name: name.to_owned(),
            pieces,
            circuit,
            ties,
            in_pieces,
            asked,
            layout,
            run: None,
            stated: BTreeMap::new(),
            assumed,
        }
    }

    pub fn layers(&self) -> usize {
        self.layout.layers.len()
    }

    pub fn thickness(&self) -> f64 {
        self.layout.thickness.filter(|thickness| *thickness > 0.0).unwrap_or(1.6)
    }

    pub fn is_outer(&self, layer: usize) -> bool {
        layer == 0 || layer + 1 == self.layers()
    }

    /// Weight of the copper on a layer, to the next half ounce.
    pub fn ounces(&self, layer: usize) -> f64 {
        let usual = if self.is_outer(layer) { 1.0 } else { 0.5 };
        let own = self.layout.copper_thickness(layer).filter(|thickness| *thickness > 0.0);
        own.map_or(usual, |thickness| ((thickness / OUNCE * 2.0).round() / 2.0).max(0.5))
    }

    /// The outer copper layer of a side: 0 front, 1 back.
    pub fn side_layer(&self, side: usize) -> usize {
        if side == 0 { 0 } else { self.layers() - 1 }
    }

    pub fn side_name(&self, side: usize) -> &'static str {
        if side == 0 { "F" } else { "B" }
    }

    pub fn layer_name(&self, layer: usize) -> String {
        self.layout.layers.get(layer).map_or_else(String::new, |layer| layer.name.clone())
    }

    pub fn net(&self, net: Option<NetId>) -> Option<String> {
        net.and_then(|net| self.layout.nets.get(net)).cloned()
    }

    /// "R12", or the name of the footprint for a part nobody has numbered.
    pub fn part_name(&self, part: &Part) -> String {
        let is_named = !part.reference.is_empty() && !part.reference.contains('*');
        if is_named { part.reference.clone() } else { part.footprint.rsplit(':').next().unwrap_or_default().to_owned() }
    }

    pub fn pad_name(&self, pad: &Pad) -> String {
        let part = self.part_name(self.layout.part_of(pad));
        if pad.number.is_empty() { part } else { format!("{part}.{}", pad.number) }
    }

    /// Whether a footprint joins the nets of these two pieces with its own copper, right here: a net tie, a jumper that is made closed.
    pub(crate) fn is_joined(&self, one: &Piece, other: &Piece, at: Point) -> bool {
        self.ties.iter().any(|tie| tie.joins(one, other, at, &self.layout))
    }

    /// Whether the footprint of this copper is there to join these nets.
    pub(crate) fn is_tie(&self, piece: &Piece, nets: &BTreeSet<NetId>) -> bool {
        self.ties.iter().any(|tie| tie.is_for(piece, nets, &self.layout))
    }

    pub fn tracks(&self) -> &[Track] {
        &self.layout.tracks
    }

    pub fn vias(&self) -> &[Via] {
        &self.layout.vias
    }

    /// Parts that a machine or a person puts on.
    pub fn fitted(&self) -> impl Iterator<Item = (usize, &Part)> {
        let parts = self.layout.parts.iter().enumerate();
        parts.filter(|(_, part)| part.is_fitted && !part.is_board_only && part.in_positions && part.pads > 0)
    }

    /// The box around the outline: shorter and longer side. `None` without an outline.
    pub fn sides(&self) -> Option<[f64; 2]> {
        let bounds = self.layout.bounds()?;
        let (width, height) = (bounds.max.x - bounds.min.x, bounds.max.y - bounds.min.y);
        Some([width.min(height), width.max(height)])
    }

    pub fn has_blind_vias(&self) -> bool {
        self.layout.vias.iter().any(|via| via.kind != kicad::layout::ViaKind::Through)
    }

    pub fn has_copper_in_stackup(&self) -> bool {
        self.layout.stackup.iter().any(|layer| matches!(layer.kind, Stack::Copper(_)))
    }

    pub(crate) fn drawn_on(&self, on: Sheet) -> impl Iterator<Item = (usize, &kicad::layout::Drawn)> {
        self.layout.drawings.iter().enumerate().filter(move |(_, drawn)| drawn.on == on)
    }

    pub(crate) fn facts(&self) -> Facts {
        let bounds = self.layout.bounds();
        let round = |value: f64| (value * 100.0).round() / 100.0;
        Facts {
            width_mm: bounds.map_or(0.0, |bounds| round(bounds.max.x - bounds.min.x)),
            height_mm: bounds.map_or(0.0, |bounds| round(bounds.max.y - bounds.min.y)),
            layers: self.layers(),
            thickness_mm: self.thickness(),
            parts: self.fitted().count(),
            nets: self.layout.nets.len(),
            vias: self.layout.vias.len(),
        }
    }
}
