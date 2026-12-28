//! Which copper and which parts of a board are antennas.
use super::coil::Winding;
use super::course::{Drawn, Spot};
use crate::copper::Copper;
use kicad::layout::{Bounds, NetId, Part, Point, Shape, Sheet};

/// One antenna of the board.
#[derive(Debug, Clone)]
pub struct Antenna {
    pub kind: Kind,
    /// Index into `Layout::parts`; `None` for one drawn with tracks.
    pub part: Option<usize>,
    /// Where the signal goes in: index into `Layout::pads`. `None` for a module, whose antenna is inside.
    pub feed: Option<usize>,
    pub net: Option<NetId>,
    /// The box around its copper, or around what is known of it.
    pub bounds: Bounds,
    /// Rule areas without copper that touch it.
    pub clear: Vec<Shape>,
}

#[derive(Debug, Clone)]
pub enum Kind {
    /// A radio module with its own antenna.
    Module,
    /// A ceramic antenna.
    Chip,
    /// Copper of the board.
    Printed(Printed),
    /// A socket for a cable.
    Connector,
    /// A coil for near fields.
    Coil(Box<Winding>),
}

#[derive(Debug, Clone)]
pub struct Printed {
    pub shapes: Vec<(usize, Shape)>,
    /// Where it leaves the ground, on its layer.
    pub port: (usize, Point),
    /// From there to the end that is farthest away, along the copper.
    pub length_mm: f64,
    /// It also touches ground, as an inverted F does.
    pub is_grounded: bool,
}

/// Names in capitals, cut at everything that is not a letter or digit.
fn words(name: &str) -> impl Iterator<Item = String> + '_ {
    name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).map(str::to_ascii_uppercase)
}

/// The word itself, or the word with a number or a sign behind it.
fn is_one_of(word: &str, list: &[&str]) -> bool {
    list.contains(&word.trim_end_matches(|c: char| c.is_ascii_digit()))
}

/// Names of nets and pins that carry a radio signal.
fn is_radio(name: &str) -> bool {
    const NAMES: [&str; 12] = ["ANT", "ANTENNA", "RF", "RFIO", "RFIN", "RFOUT", "RFI", "RFO", "LNA", "RFP", "RFN", "RFC"];
    words(name).any(|word| is_one_of(&word, &NAMES))
}

fn has(part: &Part, list: &[&str]) -> bool {
    let name = format!("{} {} {}", part.footprint, part.value, part.description).to_ascii_uppercase();
    list.iter().any(|word| name.contains(word))
}

impl Copper<'_> {
    /// All antennas that can be told by their copper, their names and the areas they want free.
    pub fn antennas(&self) -> Vec<Antenna> {
        let mut found: Vec<Antenna> = Vec::new();
        for winding in self.windings() {
            let bounds = winding.way.iter().map(|spot| Bounds { min: spot.at, max: spot.at }).reduce(Bounds::joined);
            let Some(bounds) = bounds else { continue };
            found.push(Antenna {
                part: Some(winding.part),
                feed: Some(winding.pads.0),
                net: Some(winding.nets.0),
                clear: self.clear(bounds),
                kind: Kind::Coil(Box::new(winding)),
                bounds,
            });
        }
        for (part, about) in self.layout.parts.iter().enumerate() {
            if about.is_fitted && !found.iter().any(|antenna| antenna.part == Some(part)) {
                found.extend(self.of_part(part, about));
            }
        }
        found.extend(self.of_tracks(&found));
        found
    }

    fn of_part(&self, part: usize, about: &Part) -> Option<Antenna> {
        const SOCKETS: [&str; 9] = ["U.FL", "UFL", "IPEX", "MHF", "SMA_", "MMCX", "COAXIAL", "SMPM", "W.FL"];
        const MODULES: [&str; 16] = [
            "RF_MODULE",
            "WROOM",
            "WROVER",
            "-MINI-1",
            "ESP-12",
            "ESP-07",
            "ESP-01",
            "PICO_W",
            "PICOW",
            "RAYTAC",
            "BMD-3",
            "BC832",
            "RN48",
            "RN24",
            "CC2564MODA",
            "BLE_MODULE",
        ];
        let layout = self.layout;
        let pads = layout.pads_of(part);
        let library = about.footprint.split(':').next().unwrap_or_default().to_ascii_uppercase();
        let is_named = library == "RF_ANTENNA" || is_one_of(&words(&about.reference).next().unwrap_or_default(), &["AE", "ANT"]);
        let bounds = pads.iter().filter_map(kicad::layout::Pad::bounds).reduce(Bounds::joined)?;
        let signal = || {
            let first = about.first_pad;
            let with = |ok: &dyn Fn(&kicad::layout::Pad) -> bool| (first..first + about.pads).find(|pad| ok(&layout.pads[*pad]));
            with(&|pad| pad.net.is_some_and(|net| !self.is_ground(net)) && is_radio(&pad.function))
                .or_else(|| with(&|pad| pad.net.is_some_and(|net| !self.is_ground(net))))
        };
        let drawn = |sheet: &Sheet| matches!(sheet, Sheet::Copper(_));
        if layout.drawings.iter().any(|item| item.part == Some(part) && drawn(&item.on))
            && (is_named || is_radio(&about.footprint))
        {
            return self.printed(Some(part), signal()?);
        }
        if about.reference.starts_with('J') || has(about, &SOCKETS) {
            if !has(about, &SOCKETS) {
                return None;
            }
            let feed = signal()?;
            let net = layout.pads[feed].net;
            return Some(Antenna { kind: Kind::Connector, part: Some(part), feed: Some(feed), net, bounds, clear: Vec::new() });
        }
        if is_named {
            let feed = signal()?;
            let net = layout.pads[feed].net;
            let clear = self.clear(bounds);
            return Some(Antenna { kind: Kind::Chip, part: Some(part), feed: Some(feed), net, bounds, clear });
        }
        // a module wants an area free, or is known by its name; one without an antenna of its own has a socket and no such area
        if pads.len() > 7 && has(about, &MODULES) {
            let clear = self.clear(bounds);
            let area = clear.iter().map(|shape| shape.bounds).reduce(Bounds::joined)?;
            return Some(Antenna { kind: Kind::Module, part: Some(part), feed: None, net: None, bounds: area, clear });
        }
        None
    }

    /// Rule areas that keep copper away and touch a box.
    fn clear(&self, bounds: Bounds) -> Vec<Shape> {
        const NEAR_MM: f64 = 3.0;
        let rules = self.layout.zones.iter().filter(|zone| zone.keepout.is_some_and(|rules| rules.copper || rules.tracks));
        rules
            .flat_map(|zone| zone.outline.iter())
            .filter(|line| line.len() > 2)
            .map(|line| Shape::polygon(line.clone(), 0.0))
            .filter(|shape| shape.bounds.overlaps(&bounds, NEAR_MM))
            .collect()
    }

    /// Ground is a net with a name that says so, or else the net with the most area.
    pub(super) fn is_ground(&self, net: NetId) -> bool {
        const NAMES: [&str; 6] = ["GND", "GNDA", "AGND", "DGND", "VSS", "GROUND"];
        words(&self.nets[net].name).any(|word| is_one_of(&word, &NAMES))
    }

    /// Copper of nets with a radio name that leaves the ground and ends there.
    fn of_tracks(&self, known: &[Antenna]) -> Vec<Antenna> {
        let layout = self.layout;
        let is_known = |net: NetId| known.iter().any(|antenna| antenna.net == Some(net));
        let radio = |net: &NetId| {
            let pins = self.nets[*net].pads.iter().any(|pad| is_radio(&layout.pads[*pad].function));
            !self.is_ground(*net)
                && !is_known(*net)
                && !self.nets[*net].pads.is_empty()
                && (pins || is_radio(&self.nets[*net].name))
        };
        let nets = (0..self.nets.len()).filter(radio);
        nets.filter_map(|net| self.printed(None, *self.nets[net].pads.first()?)).collect()
    }

    /// The copper that hangs on a pad, from where it leaves the ground. `None` if it does not leave it for long.
    fn printed(&self, part: Option<usize>, feed: usize) -> Option<Antenna> {
        /// Shorter pieces are traces that miss some ground.
        const LEAST_MM: f64 = 8.0;
        let layout = self.layout;
        let net = layout.pads[feed].net?;
        let own = &self.nets[net];
        let mut shapes: Vec<(usize, Shape)> = Vec::new();
        let mut barrels = Vec::new();
        for item in layout.drawings.iter().filter(|item| part.is_some() && item.part == part) {
            if let Sheet::Copper(layer) = item.on {
                shapes.push((layer, item.shape.clone()));
            }
        }
        if let Some(part) = part {
            // its pads carry the signal and the ground; the traces that lead there are not the antenna
            for pad in layout.pads_of(part) {
                shapes.extend(
                    (0..layout.layers.len())
                        .filter(|layer| pad.is_on(*layer))
                        .flat_map(|layer| pad.shapes.iter().map(move |s| (layer, s.clone()))),
                );
                if pad.hole.is_some() {
                    barrels.push((pad.at, 0, layout.layers.len() - 1));
                }
            }
        } else {
            shapes.extend(own.tracks.iter().map(|track| &layout.tracks[*track]).map(|track| (track.layer, track.shape())));
            shapes.extend(own.areas.iter().map(|area| (self.areas[*area].layer, self.areas[*area].shape.clone())));
            barrels.extend(own.vias.iter().map(|via| &layout.vias[*via]).map(|via| (via.at, via.from, via.to)));
        }
        let drawn = Drawn { shapes: shapes.iter().map(|(layer, shape)| (*layer, shape)).collect(), barrels };
        let from = &layout.pads[feed];
        let layer = (0..layout.layers.len()).find(|layer| from.is_on(*layer))?;
        let way = drawn.longest(layout.layers.len(), (layer, from.at))?;
        let free = way.iter().position(|spot| !self.is_over_ground(spot))?;
        let free = &way[if part.is_some() { 0 } else { free }..];
        let length_mm: f64 = free.windows(2).map(|pair| pair[0].at.distance(pair[1].at)).sum();
        let first = free.first()?;
        let bare = free.iter().filter(|spot| !self.is_over_ground(spot)).count();
        if length_mm < LEAST_MM || bare * 3 < free.len() * 2 {
            return None;
        }
        let port = (first.layer, first.at);
        if part.is_none() {
            // what lies before the port belongs to the feed line
            shapes.retain(|(layer, shape)| {
                !shape.points().iter().all(|p| self.is_over_ground(&Spot { at: *p, layer: *layer, width_mm: 0.0 }))
            });
        }
        let bounds = shapes.iter().map(|(_, shape)| shape.bounds).reduce(Bounds::joined)?;
        let is_grounded =
            part.is_some_and(|part| layout.pads_of(part).iter().any(|pad| pad.net.is_some_and(|net| self.is_ground(net))));
        let kind = Kind::Printed(Printed { shapes, port, length_mm, is_grounded });
        Some(Antenna { kind, part, feed: Some(feed), net: Some(net), bounds, clear: self.clear(bounds) })
    }

    /// Whether an area lies above or below the copper there.
    fn is_over_ground(&self, spot: &Spot) -> bool {
        (0..self.layout.layers.len()).filter(|layer| *layer != spot.layer).any(|layer| self.raster.net(layer, spot.at).is_some())
    }
}
