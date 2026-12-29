//! Modules that are boards of their own: a Raspberry Pi Pico, an Arduino Nano. Their entry in the library lists the parts they are
//! made of (`[[inside]]`), and here these take their place on the board: "U5/U1", "U5/J1". They are found in the library, measured,
//! pressed and plugged into like every other part. The module stays as well, with its pads and nothing behind them.
//!
//! What hangs on a pad of the module is on the net that the pad is on, so a pad that is cut off leaves the inside alone, as it
//! does on a bench. Nets that never leave the module are called "U5/NAME".
use crate::drawing::{Drawing, PadDrawing, PartDrawing, Pen, extent, rounded};
use crate::geometry::Point;
use crate::identify;
use crate::netlist::{Component, Pin};
use crate::wiring::Wiring;
use anyhow::bail;
use library::{Inside, Library};
use std::collections::BTreeMap;

/// Between the module and its part.
pub(crate) const MARK: char = '/';
/// The model that such an entry names.
pub(crate) const MODULE: &str = "Module";

/// Size of a small part that an entry says nothing about: an 0603.
const SMALL: [f64; 2] = [1.6, 0.8];

/// The module that a part sits in, and its name there.
pub fn split(reference: &str) -> Option<(&str, &str)> {
    reference.split_once(MARK)
}

/// Whether a net leaves neither the module that this part sits in nor its pads.
pub fn is_within(net: &str, part: &str) -> bool {
    split(part).is_some_and(|(module, _)| split(net).is_some_and(|(own, _)| own == module))
}

/// What is meant by the name of a module where one of its parts has to be named: that part if it is the only one of
/// `fitting`, else all that could be meant.
pub fn meant<'a>(module: &str, fitting: impl Iterator<Item = &'a str>) -> Result<&'a str, Vec<&'a str>> {
    let of_it = |name: &&str| split(name).is_some_and(|(whole, _)| whole.eq_ignore_ascii_case(module));
    match fitting.filter(of_it).collect::<Vec<_>>()[..] {
        [only] => Ok(only),
        ref several => Err(several.to_vec()),
    }
}

/// Pads with the same name, as places in the list of its pins.
type PadsByName = BTreeMap<String, Vec<usize>>;

/// The parts of the module if the component is one: nothing else has to be read from the library than what recognises it.
fn parts_of<'a>(library: &'a Library, component: &Component) -> Option<(&'a [Inside], PadsByName)> {
    let may_be = library.ways(identify::ids(component)).any(|way| library.head_of(way).model == MODULE);
    if !may_be {
        return None;
    }
    let identified = identify::identify(library, component);
    let part = identified.part.filter(|part| part.model == MODULE)?;
    let entry = library.entry(&identified.coverage.entry)?;
    let mut pads = PadsByName::new();
    for (index, pin) in part.pins.iter().enumerate() {
        pads.entry(pin.name.clone()).or_default().push(index);
    }
    Some((&entry.inside, pads))
}

/// A part of a module that has a place on it.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Placed {
    pub reference: String,
    pub value: String,
    /// As `library::Inside::at`.
    pub at: [f64; 2],
    pub size: [f64; 2],
}

/// Puts the parts of every module on the board beside it, and says where they can be seen.
pub fn expand(library: &Library, wiring: &mut Wiring) -> anyhow::Result<Vec<Placed>> {
    let mut placed = Vec::new();
    for index in 0..wiring.components.len() {
        let component = wiring.components[index].clone();
        let Some((inside, pads)) = parts_of(library, &component) else { continue };
        let module = &component.reference;
        // pads with the same name are one conductor in the module
        let mut nets: BTreeMap<String, String> = BTreeMap::new();
        for (name, pins) in &pads {
            let mut net: Option<String> = None;
            for pin in pins {
                let Some(own) = wiring.components[index].pins[*pin].net.clone() else { continue };
                net = Some(net.map_or_else(|| own.clone(), |first| wiring.merge(&first, &own)));
            }
            if let Some(net) = net {
                nets.insert(name.clone(), net);
            }
        }
        let shared = |net: &String| inside.iter().flat_map(|part| part.wires.values()).filter(|other| *other == net).count() > 1;
        for part in inside {
            // a smaller variant, with fewer pads, has fewer of the parts
            if !part.wires.values().any(|net| pads.contains_key(net) || shared(net)) {
                continue;
            }
            let mut pins = Vec::new();
            for (role, name) in &part.wires {
                if name.is_empty() {
                    pins.push(Pin { number: role.clone(), function: role.clone(), ..Pin::default() });
                    continue;
                }
                // a merge above may have renamed it
                let net = nets.entry(name.clone()).or_insert_with(|| format!("{module}{MARK}{name}")).clone();
                let net = wiring.net(&net).unwrap_or(net);
                if !wiring.nets.contains(&net) {
                    wiring.nets.push(net.clone());
                }
                pins.push(Pin { number: role.clone(), function: role.clone(), net: Some(net), ..Pin::default() });
            }
            let reference = format!("{module}{MARK}{}", part.reference);
            if wiring.components.iter().any(|other| other.reference == reference) {
                bail!("{reference} is there twice: the entry of {module} in the library lists it more than once");
            }
            if let (Some(at), true) = (part.at, component.fitted) {
                let (reference, value) = (reference.clone(), part.value.clone());
                placed.push(Placed { reference, value, at, size: part.size.unwrap_or(SMALL) });
            }
            let part = Component {
                reference,
                value: part.value.clone(),
                footprint: part.footprint.clone(),
                symbol: part.symbol.clone(),
                fitted: component.fitted,
                pins,
                ..Component::default()
            };
            if parts_of(library, &part).is_some() {
                bail!("{} is a module too, but a module inside of a module cannot be simulated", part.reference);
            }
            wiring.components.push(part);
        }
    }
    Ok(placed)
}

/// Turns and flips a module as it lies on the board. The entry shows it upright, with pad 1 at the top left.
struct Frame {
    middle: Point,
    /// x' = m[0] x + m[1] y, y' = m[2] x + m[3] y.
    matrix: [f64; 4],
    degrees: f64,
}

impl Frame {
    /// From its pads, because footprints are drawn upright by some and lying by others.
    fn of(module: &PartDrawing) -> Option<Self> {
        let place = |pad: &PadDrawing| Point::new(pad.x, pad.y).rotated(-module.degrees);
        let [left, top, right, bottom] = extent(module.pads.iter().map(place))?;
        let middle = Point::new(f64::midpoint(left, right), f64::midpoint(top, bottom));
        let first = place(module.pads.iter().find(|pad| pad.number == "1")?);
        let (across, down) = ((middle.x - first.x).signum(), (middle.y - first.y).signum());
        // from behind it is a mirror image
        let is_mirrored = across * down < 0.0;
        let matrix = if is_mirrored == module.back { [across, 0.0, 0.0, down] } else { [0.0, across, down, 0.0] };
        Some(Self { middle, matrix, degrees: module.degrees })
    }
    fn apply(&self, [x, y]: [f64; 2]) -> Point {
        let m = self.matrix;
        Point::new(m[0] * x + m[1] * y, m[2] * x + m[3] * y).offset(self.middle).rotated(self.degrees)
    }
}

impl Drawing {
    /// Draws the parts of modules, of which a board file knows nothing, on top of their modules.
    pub fn add_inner(&mut self, inner: &[Placed]) {
        for part in inner {
            let module = split(&part.reference).and_then(|(module, _)| self.parts.iter().find(|own| own.reference == module));
            let Some((module, frame)) = module.and_then(|module| Some((module, Frame::of(module)?))) else { continue };
            let ([x, y], [wide, high]) = (part.at, part.size.map(|size| size / 2.0));
            let middle = frame.apply(part.at);
            let corners =
                [[-wide, -high], [wide, -high], [wide, high], [-wide, high]].map(|[dx, dy]| frame.apply([x + dx, y + dy]));
            let mut pen = Pen::fine();
            pen.line(corners, true);
            let bounds = extent(corners.into_iter()).unwrap_or_default().map(rounded);
            let part = PartDrawing {
                reference: part.reference.clone(),
                value: part.value.clone(),
                back: module.back,
                x: rounded(middle.x),
                y: rounded(middle.y),
                degrees: module.degrees,
                body: pen.out,
                bounds,
                reach: bounds,
                ..PartDrawing::default()
            };
            self.parts.push(part);
        }
    }
}
