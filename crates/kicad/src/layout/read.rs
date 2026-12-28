//! From the brackets of a `.kicad_pcb` to a `Layout`.
use super::{
    CopperLayer, Drawn, Hole, Keepout, Layout, NetId, Pad, Part, Sheet, Stack, StackLayer, Text, TextKind, Track, Via, ViaKind,
    Zone, ZoneJoint,
};
use crate::drawing::{chained, chained_within, edges, is_hidden, text_strokes};
use crate::geometry::{Point, Shape};
use crate::netlist::{function_name, without_pad};
use crate::pcb::{Place, Reader, outline, pad_shapes, placed, point, points, width};
use crate::sexpr::Node;
use anyhow::Result;
use std::collections::HashMap;

/// `KiCad` 6. Before it, filled areas were drawn with a round pen of the zone's smallest width.
const SHARP_FILLS: u32 = 20_211_014;

/// Ends of the board's edge that are this near to each other are meant to meet, although `KiCad` complains.
const MISSES: f64 = 0.25;

struct Reading<'a> {
    reader: Reader,
    title: Option<Node<'a>>,
    net_ids: HashMap<String, NetId>,
    /// Drill of a via that does not say it, up to `KiCad` 5.
    via_drill: f64,
    copper_pads: usize,
    padstacks: usize,
    layout: Layout,
}

pub fn board(root: Node) -> Result<Layout> {
    let reader = Reader::new(root)?;
    let number = |node: Option<Node>, name: &str| node.and_then(|node| node.child(name)).and_then(|child| child.number(0));
    let setup = root.child("setup");
    let mut reading = Reading {
        title: root.child("title_block"),
        net_ids: HashMap::new(),
        via_drill: number(setup, "via_drill").or(number(root.child("net_class"), "via_drill")).unwrap_or(0.0),
        copper_pads: 0,
        padstacks: 0,
        layout: Layout {
            version: number(Some(root), "version").unwrap_or(0.0) as u32,
            layers: copper_layers(root, &reader),
            thickness: number(root.child("general"), "thickness"),
            mask_margin: number(setup, "pad_to_mask_clearance").unwrap_or(0.0),
            mask_min_web: number(setup, "solder_mask_min_width").unwrap_or(0.0),
            tented: tenting(setup),
            ..Layout::default()
        },
        reader,
    };
    for name in root.children("net").filter_map(|net| net.arg(1)) {
        reading.net_id(name);
    }
    if let Some(stackup) = setup.and_then(|setup| setup.child("stackup")) {
        reading.stackup(stackup);
    }
    for node in root.args().filter(|node| node.is_list()) {
        reading.item(node);
    }
    reading.edges(root);
    if reading.padstacks > 0 {
        let note = format!("{} pads have another shape on every layer; the front shape is used for all", reading.padstacks);
        reading.layout.notes.push(note);
    }
    Ok(reading.layout)
}

fn copper_layers(root: Node, reader: &Reader) -> Vec<CopperLayer> {
    let layers = root.child("layers").into_iter().flat_map(Node::args);
    let kinds: HashMap<&str, &str> = layers.filter_map(|layer| Some((layer.arg(0)?, layer.arg(1)?))).collect();
    let layer = |name: &String| CopperLayer {
        name: name.clone(),
        kind: kinds.get(name.as_str()).copied().unwrap_or("signal").to_owned(),
    };
    reader.layers.iter().map(layer).collect()
}

/// `(tenting front back)` or `(tenting (front yes) (back no))`; `None` where nothing is said.
fn sides(node: Option<Node>, name: &str) -> Option<[bool; 2]> {
    let said = node?.child(name)?;
    Some(["front", "back"].map(|side| said.flag(side) == Some(true)))
}

/// Up to `KiCad` 8 this is a setting of the plot.
fn tenting(setup: Option<Node>) -> [bool; 2] {
    let plot = setup.and_then(|setup| setup.child("pcbplotparams"));
    let is_open = plot.and_then(|plot| plot.flag("viasonmask")).unwrap_or(false);
    sides(setup, "tenting").unwrap_or([!is_open; 2])
}

fn size(node: Node, name: &str, index: usize) -> f64 {
    node.child(name).and_then(|child| child.number(index)).unwrap_or(0.0)
}

fn joint(word: Option<&str>) -> ZoneJoint {
    match word {
        Some("yes") => ZoneJoint::Solid,
        Some("no") => ZoneJoint::None,
        Some("thru_hole_only") => ZoneJoint::ThermalForHoles,
        _ => ZoneJoint::Thermal,
    }
}

/// `(zone_connect 0)` of a pad or part.
fn own_joint(node: Node) -> Option<ZoneJoint> {
    Some(match node.child("zone_connect")?.number(0)? as u32 {
        0 => ZoneJoint::None,
        1 => ZoneJoint::Thermal,
        2 => ZoneJoint::Solid,
        _ => ZoneJoint::ThermalForHoles,
    })
}

impl<'a> Reading<'a> {
    fn net_id(&mut self, name: &str) -> Option<NetId> {
        if name.is_empty() {
            return None;
        }
        if let Some(id) = self.net_ids.get(name) {
            return Some(*id);
        }
        let id = self.layout.nets.len();
        self.layout.nets.push(name.to_owned());
        self.net_ids.insert(name.to_owned(), id);
        Some(id)
    }

    fn net(&mut self, node: Node) -> Option<NetId> {
        // KiCad 10 calls it "net", earlier versions repeat the name of a zone in "net_name"
        let name = node.text("net_name").map_or_else(|| self.reader.net(node), str::to_owned);
        self.net_id(&name)
    }

    fn stackup(&mut self, node: Node) {
        let layout = &mut self.layout;
        layout.finish = node.text("copper_finish").filter(|finish| *finish != "None").map(str::to_owned);
        layout.impedance_controlled = node.flag("dielectric_constraints");
        layout.castellated = node.flag("castellated_pads") == Some(true);
        layout.plated_edge = node.flag("edge_plating") == Some(true);
        for layer in node.children("layer") {
            let name = layer.arg(0).unwrap_or_default();
            let kind = match layer.text("type").unwrap_or_default().to_lowercase().as_str() {
                "copper" => match self.reader.layers.iter().position(|copper| copper == name) {
                    Some(index) => Stack::Copper(index),
                    None => continue,
                },
                "prepreg" => Stack::Prepreg,
                kind if kind.contains("mask") => Stack::Mask,
                kind if kind.contains("silk") => Stack::Silk,
                kind if kind.contains("paste") => Stack::Paste,
                _ => Stack::Core,
            };
            let name = name.to_owned();
            // a dielectric may be made of several sheets: "addsublayer", and then the same words again
            let mut sheets =
                vec![StackLayer { name, kind, thickness: None, material: None, epsilon_r: None, loss_tangent: None }];
            for word in layer.args() {
                if word.name() == "addsublayer" || word.is_keyword("addsublayer") {
                    sheets.extend(sheets.last().cloned());
                }
                let Some(sheet) = sheets.last_mut() else { continue };
                match word.name() {
                    "thickness" => sheet.thickness = word.number(0),
                    "material" => sheet.material = word.arg(0).map(str::to_owned),
                    "epsilon_r" => sheet.epsilon_r = word.number(0),
                    "loss_tangent" => sheet.loss_tangent = word.number(0),
                    _ => {}
                }
            }
            layout.stackup.extend(sheets);
        }
    }

    fn item(&mut self, node: Node<'a>) {
        match node.name() {
            "segment" | "arc" => self.track(node),
            "via" => self.via(node),
            "zone" => self.zone(node),
            "footprint" | "module" => self.footprint(node),
            name if name.starts_with("gr_") => self.drawn(node, &Place::default(), None),
            _ => {}
        }
    }

    fn track(&mut self, node: Node) {
        let (Some(start), Some(end)) = (point(node, "start"), point(node, "end")) else { return };
        let layers = self.reader.layers_of(node);
        if layers == 0 {
            return;
        }
        let net = self.net(node);
        let (mid, layer) = (point(node, "mid"), layers.trailing_zeros() as usize);
        self.layout.tracks.push(Track { start, mid, end, width: size(node, "width", 0), layer, net });
    }

    fn via(&mut self, node: Node) {
        let Some(at) = point(node, "at") else { return };
        let last = self.reader.layers.len() - 1;
        let layers = self.reader.layers_of(node);
        let (from, to) =
            if layers == 0 { (0, last) } else { (layers.trailing_zeros() as usize, 63 - layers.leading_zeros() as usize) };
        let says = |word: &str| node.args().any(|own| own.is_keyword(word));
        let kind = if says("micro") {
            ViaKind::Micro
        } else if says("blind") || says("buried") || (from, to) != (0, last) {
            ViaKind::Blind
        } else {
            ViaKind::Through
        };
        let net = self.net(node);
        self.layout.vias.push(Via {
            at,
            size: size(node, "size", 0),
            drill: node.child("drill").and_then(|drill| drill.number(0)).unwrap_or(self.via_drill),
            kind,
            from,
            to,
            net,
            tented: sides(Some(node), "tenting").unwrap_or(self.layout.tented),
            filled: node.flag("filling") == Some(true),
            capped: node.flag("capping") == Some(true),
            bare_inside: node.flag("remove_unused_layers") == Some(true),
        });
    }

    fn zone(&mut self, node: Node) {
        let min_width = size(node, "min_thickness", 0);
        let is_sharp = self.layout.version >= SHARP_FILLS || node.flag("filled_areas_thickness") == Some(false);
        let pen = if is_sharp { 0.0 } else { min_width / 2.0 };
        let layers = self.reader.layers_of(node);
        let mut filled = Vec::new();
        for area in node.children("filled_polygon") {
            // before KiCad 6 a zone had one layer, written on the zone itself
            let own = if area.child("layer").is_some() { self.reader.layers_of(area) } else { layers };
            let shape = Shape::polygon(points(area), pen);
            if own != 0 && !shape.is_empty() {
                filled.push((own.trailing_zeros() as usize, shape));
            }
        }
        let keepout = node.child("keepout").map(|rules| {
            let forbids = |what: &str| rules.text(what) == Some("not_allowed");
            Keepout {
                tracks: forbids("tracks"),
                vias: forbids("vias"),
                pads: forbids("pads"),
                copper: forbids("copperpour"),
                footprints: forbids("footprints"),
            }
        });
        let (fill, connect) = (node.child("fill"), node.child("connect_pads"));
        let number = |node: Option<Node>, name: &str| node.map_or(0.0, |node| size(node, name, 0));
        let net = self.net(node);
        self.layout.zones.push(Zone {
            name: node.text("name").unwrap_or_default().to_owned(),
            net,
            layers,
            priority: size(node, "priority", 0) as u32,
            clearance: number(connect, "clearance"),
            min_width,
            joint: joint(connect.and_then(|connect| connect.arg(0))),
            thermal_gap: number(fill, "thermal_gap"),
            thermal_bridge: number(fill, "thermal_bridge_width"),
            is_teardrop: node.child("attr").is_some_and(|attr| attr.child("teardrop").is_some()),
            keepout,
            outline: node.children("polygon").map(points).collect(),
            filled,
        });
    }

    fn footprint(&mut self, node: Node<'a>) {
        let place = Place::of(node);
        let old_style = |kind: &str| node.children("fp_text").find(|text| text.arg(0) == Some(kind))?.arg(1);
        let property = |name: &str| node.children("property").find(|p| p.arg(0) == Some(name)).and_then(|p| p.arg(1));
        let value = property("Value").or_else(|| old_style("value")).filter(|value| *value != "~");
        let words: Vec<&str> = node.children("attr").flat_map(Node::args).filter_map(Node::as_atom).collect();
        let says = |word: &str| words.contains(&word);
        let (index, first_pad) = (self.layout.parts.len(), self.layout.pads.len());
        self.layout.parts.push(Part {
            reference: property("Reference").or_else(|| old_style("reference")).unwrap_or_default().to_owned(),
            value: value.unwrap_or_default().to_owned(),
            footprint: node.arg(0).unwrap_or_default().to_owned(),
            description: property("Description").or(node.text("descr")).unwrap_or_default().to_owned(),
            back: node.text("layer") == Some("B.Cu"),
            at: place.at,
            degrees: place.degrees,
            is_smd: says("smd"),
            is_through_hole: says("through_hole"),
            is_fitted: !says("dnp"),
            is_board_only: says("board_only") || says("virtual"),
            in_positions: !says("exclude_from_pos_files") && !says("virtual"),
            may_lack_courtyard: says("allow_missing_courtyard"),
            may_bridge_mask: says("allow_soldermask_bridges"),
            is_net_tie: node.child("net_tie_pad_groups").is_some(),
            first_pad,
            ..Part::default()
        });
        let mask_margin = node.child("solder_mask_margin").and_then(|margin| margin.number(0));
        let mut courtyard: [Vec<Vec<Point>>; 2] = Default::default();
        for child in node.args().filter(|child| child.is_list()) {
            match child.name() {
                "pad" => self.pad(child, &place, mask_margin, own_joint(node)),
                "zone" => self.zone(child),
                "property" => self.drawn(child, &place, Some(node)),
                name if name.starts_with("fp_") => {
                    if let Some(Sheet::Courtyard(side)) = self.sheet(child)
                        && let Some((mut line, filled, _)) = outline(child)
                    {
                        if filled {
                            line.extend(line.first().copied());
                        }
                        courtyard[side].push(line.into_iter().map(|p| place.apply(p)).collect());
                    }
                    self.drawn(child, &place, Some(node));
                }
                _ => {}
            }
        }
        let pads = self.layout.pads.len() - first_pad;
        // a part without its attribute, from KiCad 5 or made by hand, is told by its pads
        let is_drilled = self.layout.pads[first_pad..].iter().any(|pad| !pad.is_smd && pad.layers != 0);
        let part = &mut self.layout.parts[index];
        part.pads = pads;
        if !part.is_smd && !part.is_through_hole && pads > 0 {
            (part.is_smd, part.is_through_hole) = (!is_drilled, is_drilled);
        }
        part.courtyard = courtyard.map(|lines| chained(lines).into_iter().filter(|line| closes(line, 0.02)).collect());
    }

    fn pad(&mut self, node: Node, part_place: &Place, part_margin: Option<f64>, part_joint: Option<ZoneJoint>) {
        let own = Place::of(node);
        // a pad's angle is stored absolute, its position relative to the footprint
        let place = Place { at: part_place.apply(own.at), degrees: own.degrees };
        let kind = node.arg(1).unwrap_or_default();
        let drill = node.child("drill");
        let hole = drill.and_then(|drill| {
            // "(drill 0.3)" or "(drill oval 0.6 1.2)"
            let is_oval = drill.arg(0) == Some("oval");
            let wide = drill.number(usize::from(is_oval)).filter(|wide| *wide > 0.0)?;
            let high = if is_oval { drill.number(2).unwrap_or(wide) } else { wide };
            Some(Hole { at: place.at, size: [wide, high], degrees: place.degrees, plated: kind != "np_thru_hole" })
        });
        let offset = drill.and_then(|drill| point(drill, "offset")).unwrap_or_default();
        let mut shapes = pad_shapes(node);
        for corner in shapes.iter_mut().flat_map(|(points, ..)| points) {
            *corner = corner.offset(offset);
        }
        let shapes: Vec<Shape> =
            shapes.into_iter().map(|outline| placed(outline, &place)).filter(|shape| !shape.is_empty()).collect();
        self.padstacks += usize::from(node.child("padstack").is_some());
        // a hole without plating has copper only if the pad is wider than the hole
        let pad_size = [size(node, "size", 0), size(node, "size", 1)];
        let is_bare = kind == "np_thru_hole"
            && hole.is_some_and(|hole| pad_size[0].max(pad_size[1]) <= hole.size[0].max(hole.size[1]) + 1e-6);
        let layers = if is_bare { 0 } else { self.reader.layers_of(node) };
        let named: Vec<&str> = node.child("layers").into_iter().flat_map(Node::args).filter_map(Node::as_atom).collect();
        let on = |sheet: &str| {
            ["F", "B"].map(|side| {
                let is_here = |name: &str| {
                    name.split_once('.').is_some_and(|(at, what)| what == sheet && (at == side || matches!(at, "*" | "F&B")))
                };
                named.iter().any(|name| is_here(name))
            })
        };
        let is_for = |purpose: &str| node.children("property").any(|property| property.arg(0) == Some(purpose));
        let margin = node.child("solder_mask_margin").and_then(|margin| margin.number(0));
        let number = node.arg(0).unwrap_or_default();
        // the same choice as `Pcb::parse` makes
        let has_copper = self.reader.layers_of(node) != 0 && kind != "np_thru_hole" && !shapes.is_empty();
        let copper_index = has_copper.then_some(self.copper_pads);
        self.copper_pads += usize::from(has_copper);
        let net = self.net(node);
        self.layout.pads.push(Pad {
            part: self.layout.parts.len() - 1,
            number: number.to_owned(),
            function: function_name(without_pad(node.text("pinfunction").unwrap_or_default(), number)),
            pin_type: node.text("pintype").unwrap_or_default().trim_end_matches("+no_connect").to_owned(),
            net,
            at: place.at,
            degrees: place.degrees,
            size: pad_size,
            shapes,
            layers,
            hole,
            mask: on("Mask"),
            paste: on("Paste"),
            mask_margin: margin.or(part_margin).unwrap_or(self.layout.mask_margin),
            is_smd: matches!(kind, "smd" | "connect"),
            is_castellated: is_for("pad_prop_castellated"),
            is_fiducial: is_for("pad_prop_fiducial_glob") || is_for("pad_prop_fiducial_loc"),
            is_test_point: is_for("pad_prop_testpoint"),
            is_heatsink: is_for("pad_prop_heatsink"),
            is_bga: is_for("pad_prop_bga"),
            zone_joint: own_joint(node).or(part_joint),
            copper_index,
        });
    }

    fn sheet(&self, node: Node) -> Option<Sheet> {
        let name = node.text("layer")?;
        let side = usize::from(name.starts_with("B."));
        Some(match name.split_once('.')?.1 {
            "SilkS" | "Silkscreen" => Sheet::Silk(side),
            "Mask" => Sheet::Mask(side),
            "Paste" => Sheet::Paste(side),
            "CrtYd" | "Courtyard" => Sheet::Courtyard(side),
            "Fab" => Sheet::Fab(side),
            "Cuts" => Sheet::Edge,
            "Cu" => Sheet::Copper(self.reader.layers.iter().position(|layer| layer == name)?),
            _ => return None,
        })
    }

    fn drawn(&mut self, node: Node<'a>, place: &Place, part: Option<Node<'a>>) {
        let Some(on) = self.sheet(node) else { return };
        let owner = part.map(|_| self.layout.parts.len() - 1);
        if matches!(node.name(), "property" | "gr_text" | "fp_text") {
            if !is_hidden(node) {
                self.text(node, on, place, part);
            }
            return;
        }
        let Some(line) = outline(node) else { return };
        let net = self.net(node);
        self.layout.drawings.push(Drawn { on, part: owner, net, width: width(node), shape: placed(line, place) });
    }

    fn text(&mut self, node: Node<'a>, on: Sheet, place: &Place, part: Option<Node<'a>>) {
        let written = text_strokes(self.title, node, place, part);
        let thickness = written.width;
        let what = match (node.name(), node.arg(0)) {
            ("fp_text", Some("reference")) | ("property", Some("Reference")) => TextKind::Reference,
            ("fp_text", Some("value")) | ("property", Some("Value")) => TextKind::Value,
            _ => TextKind::Other,
        };
        let font = node.child("effects").and_then(|effects| effects.child("font"));
        let size = |index| font.and_then(|font| font.child("size")).and_then(|size| size.number(index)).unwrap_or(1.0);
        self.layout.texts.push(Text {
            on,
            part: part.map(|_| self.layout.parts.len() - 1),
            what,
            text: node.arg(usize::from(node.name() != "gr_text")).unwrap_or_default().to_owned(),
            at: place.apply(Place::of(node).at),
            height: size(0),
            width: size(1),
            thickness,
            is_outline_font: font.is_some_and(|font| font.child("face").is_some()),
            strokes: written.strokes.into_iter().map(|stroke| Shape::stroke(stroke, thickness / 2.0)).collect(),
        });
    }

    fn edges(&mut self, root: Node) {
        let (mut closed, loose): (Vec<_>, Vec<_>) = chained(edges(root)).into_iter().partition(|line| closes(line, 0.02));
        // what misses by a little is meant to meet
        let (nearly, loose): (Vec<_>, Vec<_>) =
            chained_within(loose, MISSES).into_iter().partition(|line| closes(line, MISSES));
        self.layout.nearly_closed = nearly.len();
        closed.extend(nearly);
        closed.sort_by(|a, b| area(b).total_cmp(&area(a)));
        self.layout.outline = closed;
        self.layout.loose_edges = loose;
    }
}

/// Whether a chained line comes back to its start, within this gap.
fn closes(line: &[Point], gap: f64) -> bool {
    let [first, .., last] = line else { return false };
    line.len() > 3 && first.distance(*last) < gap
}

fn area(line: &[Point]) -> f64 {
    let next = line.iter().cycle().skip(1);
    line.iter().zip(next).map(|(a, b)| a.x * b.y - b.x * a.y).sum::<f64>().abs() / 2.0
}
