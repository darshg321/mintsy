//! Antennas on the board: what stands in their way.
use crate::{Area, Basis, Board, Place, Remark, Sure, Verdict};
use kicad::layout::{Bounds, Point, Shape};

/// A part that brings an antenna and says by a rule area where nothing may be.
struct Antenna {
    part: usize,
    clear: Vec<Shape>,
}

pub fn look(board: &Board, out: &mut Vec<Remark>) {
    for antenna in antennas(board).0 {
        at_the_edge(board, &antenna, out);
    }
}

/// Modules and antennas whose footprint does not say which place has to stay free: nobody has looked at theirs.
pub fn unknown(board: &Board) -> Vec<String> {
    antennas(board).1.into_iter().map(|part| board.part_name(&board.layout.parts[part])).collect()
}

/// Those with a free area, and the parts without one.
fn antennas(board: &Board) -> (Vec<Antenna>, Vec<usize>) {
    let is_radio = |name: &str| {
        let name = name.to_uppercase();
        ["WROOM", "MINI-1", "WROVER", "ANTENNA", "ANT_", "BLE", "NRF", "WIFI", "RFM", "CYW", "ESP-", "ESP32"]
            .iter()
            .any(|word| name.contains(word))
    };
    let radios = board.fitted().filter(|(_, part)| is_radio(&part.footprint) || is_radio(&part.value));
    let (mut found, mut unknown) = (Vec::new(), Vec::new());
    for (index, _) in radios {
        let bounds = board.layout.pads_of(index).iter().filter_map(kicad::layout::Pad::bounds).reduce(Bounds::joined);
        let Some(bounds) = bounds else { continue };
        // the rule area lies on the part or touches it
        let areas = board.layout.zones.iter().filter(|zone| zone.keepout.is_some_and(|rules| rules.copper && rules.tracks));
        let clear: Vec<Shape> = areas
            .flat_map(|zone| zone.outline.iter())
            .filter(|line| line.len() > 2)
            .map(|line| Shape::polygon(line.clone(), 0.0))
            .filter(|shape| shape.bounds.overlaps(&bounds, 8.0))
            .collect();
        if clear.is_empty() {
            unknown.push(index);
        } else {
            found.push(Antenna { part: index, clear });
        }
    }
    (found, unknown)
}

/// The antenna should look over the edge of the board, or have nothing near it.
fn at_the_edge(board: &Board, antenna: &Antenna, out: &mut Vec<Remark>) {
    /// Espressif, hardware design guidelines, "PCB layout": base board at least this far away from the antenna.
    const CLEAR: f64 = 15.0;
    let Some(line) = board.layout.outline.first() else { return };
    let ground = Shape::polygon(line.clone(), 0.0);
    let Some(bounds) = antenna.clear.iter().map(|shape| shape.bounds).reduce(Bounds::joined) else { return };
    // copper of others within the distance that the antenna wants free
    let mut near: Option<(f64, Place)> = None;
    let around = Bounds {
        min: Point::new(bounds.min.x - CLEAR, bounds.min.y - CLEAR),
        max: Point::new(bounds.max.x + CLEAR, bounds.max.y + CLEAR),
    };
    let module = board.layout.pads_of(antenna.part).iter().filter_map(kicad::layout::Pad::bounds).reduce(Bounds::joined);
    for layer in 0..board.layers() {
        for piece in board.pieces.near(layer, &around, 0.0).map(|index| &board.pieces.all[index]) {
            // below and beside the module itself is where its ground belongs
            let is_behind = module.is_some_and(|module| piece.shape.bounds.overlaps(&module, 1.0));
            if is_behind {
                continue;
            }
            for shape in &antenna.clear {
                let within = near.as_ref().map_or(CLEAR, |(gap, _)| *gap);
                if let Some((gap, at)) = shape.gap(&piece.shape, within) {
                    let nets = board.net(piece.net).into_iter().collect();
                    near = Some((gap, Place { nets, layer: board.layer_name(layer), ..Place::at(at) }));
                }
            }
        }
    }
    let name = board.part_name(&board.layout.parts[antenna.part]);
    // how much of the area the antenna wants free lies over the board at all
    let steps = (0..10).flat_map(|x| (0..10).map(move |y| (f64::from(x) + 0.5, f64::from(y) + 0.5)));
    let (width, height) = (bounds.max.x - bounds.min.x, bounds.max.y - bounds.min.y);
    let spots = steps.map(|(x, y)| Point::new(bounds.min.x + width * x / 10.0, bounds.min.y + height * y / 10.0));
    let inside = spots.filter(|spot| ground.covers(*spot)).count();
    let source =
        "Espressif, ESP hardware design guidelines, PCB layout: antenna at or over the edge, 15 mm clear in all directions";
    let remark = match near {
        Some((gap, place)) if gap <= 0.0 => {
            let why =
                "The area that its maker wants free has copper in it, which takes the antenna's field and shifts its frequency.";
            Remark::new(
                "antenna-clear",
                Area::Radio,
                Verdict::Worth,
                format!("Copper where the antenna of {name} wants none"),
                why,
            )
            .improve("Keep every layer free there.")
            .places(vec![place])
        }
        _ if inside <= 20 => {
            let why = "The area it wants free lies beyond the edge of the board, which is the best place for it.";
            Remark::new("antenna-clear", Area::Radio, Verdict::Fine, format!("The antenna of {name} looks over the edge"), why)
                .found("its free area over the board", inside as f64, "%")
        }
        Some((gap, place)) if gap < 5.0 && inside > 80 => {
            let why = "Copper this near takes part of the antenna's field and shifts its frequency; range suffers first.";
            Remark::new("antenna-clear", Area::Radio, Verdict::Worth, format!("Copper near the antenna of {name}"), why)
                .found("nearest copper", (gap * 10.0).round() / 10.0, "mm")
                .counts("clear all round", CLEAR, "mm")
                .improve("Let the antenna look over the edge of the board, or cut the board away beside it.")
                .places(vec![place])
        }
        Some((gap, place)) => {
            let why = "The antenna is at the edge or has some room; the maker of the module asks for more.";
            let verdict = if gap < 5.0 { Verdict::Minor } else { Verdict::Fine };
            Remark::new("antenna-clear", Area::Radio, verdict, format!("Room around the antenna of {name}"), why)
                .found("nearest copper", (gap * 10.0).round() / 10.0, "mm")
                .counts("clear all round", CLEAR, "mm")
                .places(vec![place])
        }
        None => {
            let why = "No copper of the board lies within the distance that the maker of the module asks for.";
            Remark::new("antenna-clear", Area::Radio, Verdict::Fine, format!("The antenna of {name} is free"), why).counts(
                "clear all round",
                CLEAR,
                "mm",
            )
        }
    };
    out.push(remark.sure(Sure::Likely, Basis::Drawing).source(source));
}
