//! How the picture of a display stands on a board. The chip says what is up on its glass; which way the glass lies follows from its
//! module: from the body that the footprint draws beside the pins, or from the order of the pins on a header, on which a module
//! can only sit in one way. But through the holes of a header it can come from either side. One that is drawn on the back is there
//! because the module is; one on the front says nothing, so there the picture stays as the chip gives it, and somebody can turn it.
//!
//! What hangs upside down is turned for that. A display that stands on its side, as on a Corne, is read by whoever turns his head: its
//! picture stays as he sees it then.
use board::{BoardSpec, Edge, Mount, Screen};
use kicad::{Drawing, PartDrawing};
use std::collections::BTreeMap;

/// Pads as somebody sees them who looks at the display: from the back left and right change places.
struct Footprint {
    pads: Vec<([f64; 2], String)>,
    /// Left, top, right and bottom of everything that is drawn.
    reach: [f64; 4],
    back: bool,
}

impl Footprint {
    fn new(drawn: &PartDrawing) -> Self {
        let seen = |x: f64| if drawn.back { -x } else { x };
        let [left, top, right, bottom] = drawn.reach;
        let pads = drawn.pads.iter().map(|pad| ([seen(pad.x), pad.y], pad.number.clone())).collect();
        Self { pads, reach: [seen(left).min(seen(right)), top, seen(left).max(seen(right)), bottom], back: drawn.back }
    }
    fn bounds(&self) -> [f64; 4] {
        let start = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
        self.pads.iter().fold(start, |[a, b, c, d], ([x, y], _)| [a.min(*x), b.min(*y), c.max(*x), d.max(*y)])
    }
    /// Whether the pads are one row, as those of a module are: 4 pins for I2C, up to 8 for SPI.
    fn is_row(&self) -> bool {
        let [left, top, right, bottom] = self.bounds();
        let (wide, tall) = (right - left, bottom - top);
        (3..=8).contains(&self.pads.len()) && wide.max(tall) > 4.0 * wide.min(tall)
    }
    /// Where its body is, seen from the pads, if one is drawn that stands out to one side as a display does.
    fn body(&self) -> Option<Edge> {
        /// Millimetres. The housing of a connector stands out less.
        const LEAST: f64 = 8.0;
        let ([left, top, right, bottom], [a, b, c, d]) = (self.bounds(), self.reach);
        let sides = [(Edge::Left, left - a, c - right), (Edge::Right, c - right, left - a)];
        let ends = [(Edge::Top, top - b, d - bottom), (Edge::Bottom, d - bottom, top - b)];
        let across = if right - left > bottom - top { ends } else { sides };
        across.into_iter().find(|(_, out, other)| *out > LEAST && *out > 3.0 * other).map(|(edge, ..)| edge)
    }
}

/// Quarter turns clockwise from the top.
const fn quarters(edge: Edge) -> u8 {
    match edge {
        Edge::Top => 0,
        Edge::Right => 1,
        Edge::Bottom => 2,
        Edge::Left => 3,
    }
}
/// Where this points, mostly.
fn towards([x, y]: [f64; 2]) -> Edge {
    match () {
        () if x.abs() > y.abs() && x > 0.0 => Edge::Right,
        () if x.abs() > y.abs() => Edge::Left,
        () if y > 0.0 => Edge::Bottom,
        () => Edge::Top,
    }
}

/// How many quarters a picture is turned on the board, clockwise. `pad_of` says on which pad a pin of the module is, by its role.
fn turns(mount: &Mount, footprint: &Footprint, pad_of: impl Fn(&str) -> Option<String>) -> Option<u8> {
    if !footprint.is_row() {
        return None;
    }
    let turn = |upright: Edge, here: Edge| (4 + quarters(here) - quarters(upright)) % 4;
    if let Some(body) = footprint.body() {
        return Some(turn(mount.pins.opposite(), body));
    }
    if !footprint.back {
        return None;
    }
    let place = |role: &str| {
        let number = pad_of(role)?;
        footprint.pads.iter().find(|(_, own)| *own == number).map(|(place, _)| *place)
    };
    let ([x, y], [to_x, to_y]) = (place(mount.from)?, place(mount.to)?);
    let reads = if matches!(mount.pins, Edge::Top | Edge::Bottom) { Edge::Right } else { Edge::Bottom };
    Some(turn(reads, towards([to_x - x, to_y - y])))
}

/// The displays that hang upside down, and by how many degrees their pictures are turned for that, as somebody sees them who looks at the
/// side of the board on which the display is. `mounts` by part, `sits_at` where plugs are.
pub fn turned(
    spec: &BoardSpec,
    mounts: &BTreeMap<String, Mount>,
    sits_at: &BTreeMap<String, Vec<String>>,
    drawing: &Drawing,
) -> BTreeMap<String, u16> {
    let find = |name: &str| spec.parts.iter().find(|part| part.reference == name);
    let turned = mounts.iter().filter_map(|(name, mount)| {
        let part = find(name)?;
        let net = |role: &str| part.pins.iter().find(|pin| pin.name == role)?.net.clone();
        // a plug that goes into several places hangs on wires, and then it lies as one likes
        let at = match sits_at.get(name).map(Vec::as_slice) {
            Some([connector]) => find(connector)?,
            Some(_) => return None,
            None => part,
        };
        let footprint = Footprint::new(drawing.parts.iter().find(|drawn| drawn.reference == at.reference)?);
        let quarters = turns(mount, &footprint, |role| {
            let net = net(role)?;
            at.pins.iter().find(|pin| pin.net.as_ref() == Some(&net)).map(|pin| pin.number.clone())
        })?;
        (quarters == 2).then(|| (name.clone(), 180))
    });
    turned.collect()
}

/// Another one for every turn, so that whoever looks draws it again.
pub fn version(screen: &Screen, degrees: u16) -> u64 {
    screen.version * 4 + u64::from(degrees / 90 % 4)
}

/// The picture turned clockwise.
pub fn turn(screen: &Screen, degrees: u16) -> Screen {
    let (wide, tall) = (screen.width as usize, screen.height as usize);
    let quarters = degrees / 90 % 4;
    let version = version(screen, degrees);
    let old = screen.rgb.as_chunks::<3>().0;
    if quarters == 0 || old.len() != wide * tall {
        return Screen { version, ..screen.clone() };
    }
    let (width, height) = if quarters == 2 { (wide, tall) } else { (tall, wide) };
    let mut rgb = Vec::with_capacity(screen.rgb.len());
    for y in 0..height {
        for x in 0..width {
            let (from_x, from_y) = match quarters {
                1 => (y, tall - 1 - x),
                2 => (wide - 1 - x, tall - 1 - y),
                _ => (wide - 1 - y, x),
            };
            rgb.extend_from_slice(&old[from_y * wide + from_x]);
        }
    }
    Screen { width: width as u32, height: height as u32, rgb, version }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The 0.91 inch module: pins at the left, SDA above and GND below, as the photo of a Bitaxe shows it upside down.
    const SMALL: Mount = Mount { pins: Edge::Left, from: "SDA", to: "GND" };

    fn header(places: [[f64; 2]; 4], back: bool) -> Footprint {
        let reach = places.iter().fold([f64::MAX, f64::MAX, f64::MIN, f64::MIN], |[a, b, c, d], [x, y]| {
            [a.min(x - 1.3), b.min(y - 1.3), c.max(x + 1.3), d.max(y + 1.3)]
        });
        let pads = places.iter().enumerate().map(|(i, [x, y])| kicad::PadDrawing {
            number: (i + 1).to_string(),
            x: *x,
            y: *y,
            ..kicad::PadDrawing::default()
        });
        Footprint::new(&PartDrawing { back, reach, pads: pads.collect(), ..PartDrawing::default() })
    }
    /// GND, supply, SCL, SDA on pads 1 to 4.
    fn pad(role: &str) -> Option<String> {
        ["GND", "VDD", "SCL", "SDA"].iter().position(|own| *own == role).map(|at| (at + 1).to_string())
    }

    #[test]
    fn a_module_on_a_header_lies_as_its_pins_say() {
        // J3 of the Bitaxe, on the back: ground is the uppermost
        let bitaxe = [[87.0, 50.29], [87.41, 52.83], [87.0, 55.37], [87.41, 57.91]];
        assert_eq!(turns(&SMALL, &header(bitaxe, true), pad), Some(2));
        // the other end up, and the same header lying: always turned with it
        let up = [[87.0, 58.0], [87.0, 55.0], [87.0, 52.0], [87.0, 49.0]];
        assert_eq!(turns(&SMALL, &header(up, true), pad), Some(0));
        let row = [[1.0, 5.0], [3.5, 5.0], [6.0, 5.0], [8.5, 5.0]];
        assert_eq!(
            turns(&SMALL, &header(row, true), pad),
            Some(3),
            "seen from behind, SDA is at the left and ground at the right"
        );
        let large = Mount { pins: Edge::Top, from: "GND", to: "SDA" };
        assert_eq!(turns(&large, &header(row, true), pad), Some(2));
        // the AirGradient ONE has such a header on the front, and its display at the back
        assert_eq!(turns(&large, &header(row, false), pad), None, "nobody knows from which side it comes");
    }

    #[test]
    fn a_drawn_module_counts_more_than_the_order_of_its_pins() {
        // some makers have the pins the other way round, and then the footprint knows it
        let column = [[10.0, 1.0], [10.0, 3.5], [10.0, 6.0], [10.0, 8.5]];
        let mut drawn = header(column, false);
        drawn.reach[2] = 46.0;
        assert_eq!(turns(&SMALL, &drawn, pad), Some(0), "the glass is at the right of the pins, as in the hand");
        (drawn.reach[0], drawn.reach[2]) = (-26.0, 11.3);
        assert_eq!(turns(&SMALL, &drawn, pad), Some(2));
        let mut standing = header([[1.0, 5.0], [3.5, 5.0], [6.0, 5.0], [8.5, 5.0]], false);
        standing.reach[1] = -31.0;
        assert_eq!(turns(&SMALL, &standing, pad), Some(3), "it stands on its pins");
    }

    #[test]
    fn what_hangs_on_wires_or_is_a_chip_is_not_turned() {
        let square = header([[0.0, 0.0], [5.0, 0.0], [5.0, 5.0], [0.0, 5.0]], false);
        assert_eq!(turns(&SMALL, &square, pad), None);
        let row = header([[1.0, 5.0], [3.5, 5.0], [6.0, 5.0], [8.5, 5.0]], true);
        assert_eq!(turns(&SMALL, &row, |_| None), None);
    }

    #[test]
    fn four_quarter_turns_are_none() {
        let rgb: Vec<u8> = (0..18).collect();
        let screen = Screen { width: 3, height: 2, rgb, version: 5 };
        let once = turn(&screen, 90);
        assert_eq!((once.width, once.height), (2, 3));
        // clockwise: what was at the lower left is at the upper left
        assert_eq!(once.rgb[..6], [9, 10, 11, 0, 1, 2]);
        let whole = turn(&turn(&turn(&once, 90), 90), 90);
        assert_eq!((whole.width, whole.height, &whole.rgb), (3, 2, &screen.rgb));
        assert_eq!(turn(&screen, 180).rgb, turn(&once, 90).rgb);
        assert_eq!(turn(&screen, 270).rgb, turn(&turn(&once, 90), 90).rgb);
        assert_ne!(turn(&screen, 0).version, turn(&screen, 180).version);
    }
}
