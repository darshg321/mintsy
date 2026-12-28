//! From the copper of a supply and its ground to a `Rail`: resistance and inductance between everything that hangs on it.
//!
//! At high frequency the current of a supply spreads in its copper so that its loop with the ground is smallest. Over a plane that is the
//! same problem as direct current in a sheet, with the inductance of a square, µ₀ times the distance of the planes, in the place of the
//! resistance of a square. So the network of the net is solved twice, with resistances and with inductances.
use crate::complex::Complex;
use crate::copper::{Copper, Stretch};
use crate::direct::{Edge, Made, Network};
use crate::line::Lines;
use crate::matter::{MM, MU_0};
use crate::method::Method;
use crate::rail::{Member, Rail};
use crate::sparse::Factor;
use crate::value::{Unit, Value};
use kicad::layout::{NetId, Point};
use serde::Serialize;
use std::collections::BTreeMap;
use std::f64::consts::PI;
use std::sync::{Arc, Mutex};

/// Something between a supply and its ground, by its pads in the layout.
#[derive(Debug, Clone, PartialEq)]
pub struct Placed {
    pub supply: usize,
    pub ground: usize,
    pub member: Member,
}

/// The copper of one net, solved for direct current and for the fastest.
#[derive(Debug)]
struct Both<'a> {
    network: Network<'a>,
    /// With one node at zero; any two others are found from that.
    slow: Factor,
    fast: Factor,
    /// Of each edge: its inductance, and the distance of the current that returns, in millimetres.
    henry: Vec<f64>,
    height: Vec<f64>,
}

/// The supplies of a board that share a ground. Nets that were solved once are kept.
#[derive(Debug)]
pub struct Supplies<'a> {
    lines: &'a Lines<'a>,
    ground_net: NetId,
    ground: Both<'a>,
    known: Mutex<BTreeMap<NetId, Option<Arc<Both<'a>>>>>,
}

/// Loops of capacitors and other parts, from their pads to a place on the supply.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Loop {
    /// From pad to pad through supply and ground.
    pub inductance: Value,
    pub resistance: Value,
}

/// If no plane is near, a square of wide copper has about this much of a return path: 1 mm of distance.
const NO_PLANE_MM: f64 = 1.0;
/// The inductance of a ground plane is counted with the supply that runs over it.
const COUNTED_MM: f64 = 0.01;
/// Far beyond this the logarithm no longer matters.
const FARTHEST_RETURN_MM: f64 = 10.0;

impl<'a> Both<'a> {
    fn new(lines: &'a Lines<'a>, net: NetId, back: NetId, is_ground: bool) -> Option<Self> {
        let copper = lines.copper;
        lines.prepare(&[net]);
        let network = Network::new(copper, net);
        let start = copper.nets[net].pads.iter().find_map(|pad| network.node(*pad))?;
        let mut henry: Vec<f64> = Vec::with_capacity(network.edges.len());
        let mut height: Vec<f64> = Vec::with_capacity(network.edges.len());
        for edge in &network.edges {
            height.push(match edge.made {
                Made::Track { track, from_mm, .. } => {
                    let stretch = lines.around(track).iter().find(|stretch| stretch.to_mm > from_mm);
                    stretch.and_then(Stretch::plane).map_or(NO_PLANE_MM, |plane| plane.distance_mm)
                }
                Made::Sheet { layer, .. } if !is_ground => back_distance(copper, layer, network.place(edge.a), back),
                _ => 0.0,
            });
            henry.push(match edge.made {
                Made::Track { track, from_mm, to_mm } => track_henry(lines, track, lines.around(track), from_mm, to_mm),
                Made::Via { via, height_mm } => {
                    barrel_henry(copper, copper.layout.vias[via].at, copper.layout.vias[via].drill, height_mm, back)
                }
                Made::Sheet { layer, width_per_length, at } => {
                    let distance = if is_ground { COUNTED_MM } else { back_distance(copper, layer, at, back) };
                    MU_0 * distance * MM / width_per_length
                }
            });
        }
        let slow = network.weighted(|edge| network.conductance(edge)).factor(start);
        let mut index = henry.iter();
        // `weighted` asks for the edges in their order
        let mut fast = network.weighted(|_: &Edge| 0.0);
        for link in &mut fast.links {
            link.2 = index.next().map_or(0.0, |henry| 1.0 / henry);
        }
        let fast = fast.factor(start);
        Some(Self { network, slow, fast, henry, height })
    }

    /// Resistance and inductance from a pad to the copper areas in a ring around it.
    fn local(&self, pad: usize) -> Option<(f64, f64)> {
        const RING_MM: std::ops::Range<f64> = 1.6..2.4;
        let node = self.network.node(pad).filter(|node| self.slow.reaches(*node))?;
        let at = self.network.copper.layout.pads[pad].at;
        let areas = self.network.graph.joints.len()..self.network.nodes();
        let ring: Vec<usize> =
            areas.filter(|node| RING_MM.contains(&self.network.place(*node).distance(at)) && self.slow.reaches(*node)).collect();
        if ring.is_empty() {
            return None;
        }
        // the current leaves the ring evenly; the voltage is that against its mean
        let share = 1.0 / ring.len() as f64;
        let currents: Vec<(usize, f64)> = std::iter::once((node, 1.0)).chain(ring.iter().map(|node| (*node, -share))).collect();
        let drop = |factor: &Factor| {
            let volts = factor.solve(&currents);
            volts[node] - ring.iter().map(|node| volts[*node]).sum::<f64>() * share
        };
        Some((drop(&self.slow), drop(&self.fast)))
    }

    /// Sum of current, length and height over all edges, for the potentials of the fast solution: along x and y, A·m².
    fn moment(&self, volts: &[f64]) -> [f64; 2] {
        let mut sum = [0.0; 2];
        for ((edge, henry), height) in self.network.edges.iter().zip(&self.henry).zip(&self.height) {
            let amps = (volts[edge.a] - volts[edge.b]) / henry;
            let (a, b) = (self.network.place(edge.a), self.network.place(edge.b));
            sum[0] += amps * (b.y - a.y) * height * MM * MM;
            sum[1] -= amps * (b.x - a.x) * height * MM * MM;
        }
        sum
    }

    /// Voltages at some nodes, against the first one, for an ampere from the first one into each of them.
    fn matrix(factor: &Factor, nodes: &[usize]) -> Vec<Vec<f64>> {
        let columns: Vec<Vec<f64>> = nodes.iter().map(|node| factor.solve(&[(*node, 1.0)])).collect();
        let first = nodes[0];
        let at = |row: usize, column: usize| {
            columns[column][nodes[row]] - columns[0][nodes[row]] - columns[column][first] + columns[0][first]
        };
        (0..nodes.len()).map(|row| (0..nodes.len()).map(|column| at(row, column)).collect()).collect()
    }
}

/// Of a part of a track with its return path.
fn track_henry(lines: &Lines, track: usize, stretches: &[Stretch], from_mm: f64, to_mm: f64) -> f64 {
    /// A trace in the open: about 1 nH/mm.
    const OPEN: f64 = 1e-6;
    let parts = stretches.iter().map(|stretch| {
        let length = (stretch.to_mm.min(to_mm) - stretch.from_mm.max(from_mm)).max(0.0) * MM;
        if length > 0.0 { length * lines.of(track, stretch).map_or(OPEN, |line| line.inductance.value) } else { 0.0 }
    });
    parts.sum::<f64>().max(1e-13)
}

/// Of the barrel of a via with the nearest one that carries the current back; half of the loop of both belongs to each: µ₀h/2π·ln(s/r)
/// (Paul, 4.4, for wires that are not close).
fn barrel_henry(copper: &Copper, at: Point, drill_mm: f64, height_mm: f64, back: NetId) -> f64 {
    let vias = copper.nets[back].vias.iter().map(|via| copper.layout.vias[*via].at);
    let holes = copper.nets[back]
        .pads
        .iter()
        .map(|pad| &copper.layout.pads[*pad])
        .filter(|pad| pad.hole.as_ref().is_some_and(|h| h.plated))
        .map(|pad| pad.at);
    let nearest = vias.chain(holes).map(|other| other.distance(at)).fold(FARTHEST_RETURN_MM, f64::min);
    let radius = (drill_mm / 2.0).max(0.05);
    MU_0 * height_mm * MM / (2.0 * PI) * (nearest / radius).max(2.0).ln()
}

/// To the nearest layer on which the other net lies here.
fn back_distance(copper: &Copper, layer: usize, at: Point, back: NetId) -> f64 {
    let layers = (0..copper.raster.layers.len()).filter(|other| *other != layer && copper.raster.net(*other, at) == Some(back));
    layers.map(|other| copper.stack.distance_mm(layer, other)).fold(NO_PLANE_MM, f64::min)
}

impl<'a> Supplies<'a> {
    /// `None` if the ground has no pad.
    pub fn new(lines: &'a Lines<'a>, ground: NetId) -> Option<Self> {
        // for the ground the return is the supply, which may be any net: its own vias are as good a measure of the distance
        Some(Self { lines, ground_net: ground, ground: Both::new(lines, ground, ground, true)?, known: Mutex::default() })
    }

    pub fn ground(&self) -> NetId {
        self.ground_net
    }

    fn supply(&self, net: NetId) -> Option<Arc<Both<'a>>> {
        let known = self.known.lock().ok().and_then(|known| known.get(&net).cloned());
        known.unwrap_or_else(|| {
            let solved = Both::new(self.lines, net, self.ground_net, false).map(Arc::new);
            if let Ok(mut known) = self.known.lock() {
                known.insert(net, solved.clone());
            }
            solved
        })
    }

    /// What it takes from the pads of a part into the planes: traces, vias and the spreading in the copper up to 2 mm around, there and back.
    /// `None` if there is no area of both nets around it: then the part is connected by traces, and `loops` says how far away it is.
    pub fn mounting(&self, net: NetId, supply: usize, ground: usize) -> Option<Loop> {
        let there = self.supply(net)?;
        let (one, other) = (there.local(supply)?, self.ground.local(ground)?);
        Some(Loop {
            inductance: Value::new(one.1 + other.1, Unit::Henry, Method::LoopInductance),
            resistance: Value::new(one.0 + other.0, Unit::Ohm, Method::SheetMesh),
        })
    }

    /// Resistance and inductance between members, seen from the first one: entry (i, j) is the voltage at i for a current into j.
    /// Members that the copper does not reach are left out: the numbers of those that remain come first.
    #[allow(clippy::type_complexity)]
    pub fn matrices(&self, net: NetId, placed: &[Placed]) -> Option<(Vec<usize>, Vec<Vec<f64>>, Vec<Vec<f64>>)> {
        let supply = self.supply(net)?;
        let nodes = |both: &Both, pad: usize| both.network.node(pad).filter(|node| both.slow.reaches(*node));
        let found: Vec<(usize, usize, usize)> = placed
            .iter()
            .enumerate()
            .filter_map(|(at, one)| Some((at, nodes(&supply, one.supply)?, nodes(&self.ground, one.ground)?)))
            .collect();
        if found.len() < 2 || found[0].0 != 0 {
            return None;
        }
        let (there, back): (Vec<usize>, Vec<usize>) = found.iter().map(|(_, supply, ground)| (*supply, *ground)).unzip();
        let sum = |a: Vec<Vec<f64>>, b: Vec<Vec<f64>>| -> Vec<Vec<f64>> {
            a.into_iter().zip(b).map(|(a, b)| a.into_iter().zip(b).map(|(a, b)| a + b).collect()).collect()
        };
        let ohms = sum(Both::matrix(&supply.slow, &there), Both::matrix(&self.ground.slow, &back));
        let henry = sum(Both::matrix(&supply.fast, &there), Both::matrix(&self.ground.fast, &back));
        Some((found.iter().map(|(at, ..)| *at).collect(), ohms, henry))
    }

    /// From one pad of a net to another one, there and back in the ground; and the magnetic moment of that loop for an ampere.
    pub(crate) fn between(&self, net: NetId, from: usize, to: usize) -> Option<(Loop, f64)> {
        let both = self.supply(net)?;
        let node = |pad: usize| both.network.node(pad).filter(|node| both.slow.reaches(*node));
        let (a, b) = (node(from)?, node(to)?);
        let currents = [(a, 1.0), (b, -1.0)];
        let (slow, fast) = (both.slow.solve(&currents), both.fast.solve(&currents));
        let found = Loop {
            inductance: Value::new(fast[a] - fast[b], Unit::Henry, Method::LoopInductance),
            resistance: Value::new(slow[a] - slow[b], Unit::Ohm, Method::SheetMesh),
        };
        let [x, y] = both.moment(&fast);
        Some((found, x.hypot(y)))
    }

    /// Magnetic moment of the loops between the first of these places and the others, for these currents into them.
    pub(crate) fn moment(&self, net: NetId, placed: &[Placed], there: &[usize], amps: &[Complex]) -> f64 {
        /// Height that the body of a part adds.
        const BODY_MM: f64 = 0.4;
        let Some(both) = self.supply(net) else { return 0.0 };
        let layout = self.lines.copper.layout;
        let mut currents: Vec<(usize, f64)> = Vec::new();
        let mut sum = [0.0; 2];
        for (at, amps) in there.iter().zip(amps).skip(1) {
            let (supply, ground) = (layout.pads[placed[*at].supply].at, layout.pads[placed[*at].ground].at);
            if let Some(node) = both.network.node(placed[*at].supply) {
                currents.push((node, -amps.re));
            }
            // through the part, above the ground that is under it
            let height = (BODY_MM + self.lines.copper.stack.thickness_mm().min(0.3)) * MM;
            sum[0] += amps.re * (ground.y - supply.y) * MM * height;
            sum[1] -= amps.re * (ground.x - supply.x) * MM * height;
        }
        if let Some(node) = both.network.node(placed[0].supply) {
            currents.push((node, amps.iter().skip(1).map(|amps| amps.re).sum()));
        }
        let [x, y] = both.moment(&both.fast.solve(&currents));
        (sum[0] + x).hypot(sum[1] + y)
    }

    /// The supply as a network. The first member is the source. Also gives the numbers of the members that are connected at all; the rail counts
    /// only these.
    pub fn rail(&self, net: NetId, placed: &[Placed]) -> Option<(Rail, Vec<usize>)> {
        let (there, ohms, henry) = self.matrices(net, placed)?;
        let members: Vec<Member> = there.iter().map(|at| placed[*at].member).collect();
        Some((Rail::new(&members, &ohms, &henry)?, there))
    }

    /// The loop from each of the parts to the first one, without what the parts themselves have. `None` for those without a connection.
    pub fn loops(&self, net: NetId, placed: &[Placed]) -> Vec<Option<Loop>> {
        let mut loops = vec![None; placed.len()];
        if let Some((there, ohms, henry)) = self.matrices(net, placed) {
            for (row, at) in there.iter().enumerate() {
                loops[*at] = Some(Loop {
                    inductance: Value::new(henry[row][row], Unit::Henry, Method::LoopInductance),
                    resistance: Value::new(ohms[row][row], Unit::Ohm, Method::SheetMesh),
                });
            }
        }
        loops
    }
}

/// Two round vias that carry the same current there and back: µ₀h/π·arcosh(s/d) (Paul, Inductance: Loop and Partial, 4.4).
pub fn via_pair(height_mm: f64, distance_mm: f64, drill_mm: f64) -> Value {
    let henry = MU_0 * height_mm * MM / PI * (distance_mm / drill_mm).max(1.0).acosh();
    Value::new(henry, Unit::Henry, Method::LoopInductance)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use kicad::layout::Layout;

    /// A supply on the front and its ground on the back, 200 mm wide and 0.2 mm apart, with parts whose supply pad lies on the one and whose ground pad
    /// on the other.
    fn board(parts: &[(&str, f64)], more: &str) -> Layout {
        let head = r#"(kicad_pcb (version 20241229) (general (thickness 0.27))
            (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 "") (net 1 "V") (net 2 "G")
            (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035))
                (layer "dielectric 1" (type "core") (thickness 0.2) (epsilon_r 4.4) (loss_tangent 0.02))
                (layer "B.Cu" (type "copper") (thickness 0.035))))"#;
        let points = "(xy -100 -100) (xy 100 -100) (xy 100 100) (xy -100 100)";
        let zone = |net: u8, name: &str, layer: &str| {
            format!(
                r#"(zone (net {net}) (net_name "{name}") (layer "{layer}") (polygon (pts {points})) (filled_polygon (layer "{layer}") (pts {points})))"#
            )
        };
        let part = |(name, x): &(&str, f64)| {
            format!(
                r#"(footprint "P" (layer "F.Cu") (at {x} 0) (property "Reference" "{name}")
                    (pad "1" smd circle (at 0 0) (size 2 2) (layers "F.Cu") (net 1 "V")) (pad "2" smd circle (at 0 0) (size 2 2) (layers "B.Cu") (net 2 "G")))"#
            )
        };
        let parts: Vec<String> = parts.iter().map(part).collect();
        Layout::parse(&format!("{head}{}{}{}{more})", zone(1, "V", "F.Cu"), zone(2, "G", "B.Cu"), parts.concat())).unwrap()
    }

    fn placed(copper: &Copper, name: &str, member: Member) -> Placed {
        Placed { supply: copper.pad(name, "1").unwrap(), ground: copper.pad(name, "2").unwrap(), member }
    }

    const SOURCE: Member = Member::Source { ohms: 0.01, henry: 1e-9 };

    #[test]
    fn a_switched_loop_is_what_lies_between_chip_and_capacitor() {
        use crate::converter::{Switched, Working};
        // the capacitor 20 mm from the chip, its 0.5 nH and that of the planes; another one 60 mm away takes a small share
        let layout = board(&[("U1", 0.0), ("C1", 20.0), ("C2", 60.0)], "");
        let copper = Copper::new(&layout);
        let lines = Lines::new(&copper);
        let supplies = Supplies::new(&lines, copper.net("G").unwrap()).unwrap();
        let (net, pad) = (copper.net("V").unwrap(), |name: &str, number: &str| copper.pad(name, number).unwrap());
        let capacitor = |name: &str| placed(&copper, name, Member::Capacitor { farad: 10e-6, ohms: 0.005, henry: 0.5e-9 });
        let switched =
            |capacitors: Vec<Placed>| Switched { supply: net, pads: (pad("U1", "1"), pad("U1", "2")), capacitors, between: None };
        let alone = supplies.fast_loop(&switched(vec![capacitor("C1")])).unwrap();
        let expected = MU_0 * 0.2e-3 / PI * 10.0_f64.acosh() + 0.5e-9;
        assert!((alone.inductance.value / expected - 1.0).abs() < 0.05, "{:?} instead of {expected:.3e}", alone.inductance);
        // the current goes 20 mm there and 0.2 mm below it back, however it spreads
        assert!((alone.moment / 4.0e-6 - 1.0).abs() < 0.03, "{:.3e}", alone.moment);
        let both = supplies.fast_loop(&switched(vec![capacitor("C1"), capacitor("C2")])).unwrap();
        let shares: Vec<f64> = both.shares.iter().map(|share| share.unwrap()).collect();
        assert!((shares.iter().sum::<f64>() - 1.0).abs() < 0.01 && shares[0] > 0.5 && shares[0] < 0.75, "{shares:?}");
        assert!(both.inductance.value < alone.inductance.value && both.moment > alone.moment);
        // the ripple at a place without a capacitor lies between that at the coil and that at the capacitor
        let working = Working { hertz: 1e6, duty: 0.5, volts: 5.0, amps: 1.0, rise: 5e-9, henry: 2.2e-6 };
        let looks = Member::Load { farad: 0.0, ohms: 0.0, henry: 0.0 };
        let places = [placed(&copper, "U1", SOURCE), capacitor("C1"), placed(&copper, "C2", looks)];
        let ripple = supplies.ripple(net, &places, &working).unwrap();
        let volts: Vec<f64> = ripple.iter().map(|ripple| ripple.unwrap().volts.value).collect();
        // at 1 MHz the capacitor is still one, and the inductance before it takes some of the swing away again
        let (least, most) = (volts[0].min(volts[1]), volts[0].max(volts[1]));
        assert!((least..=most).contains(&volts[2]) && least > 0.005 * ripple[1].unwrap().coil_amps, "{volts:?}");
    }

    #[test]
    fn planes_spread_as_between_two_cylinders() {
        // two discs of radius a at a distance D on a pair of planes: L = µ₀·h/π·arcosh(D/2a), as for the resistance of a sheet (Novak and Miller,
        // Frequency-Domain Characterization of Power Distribution Networks, 2007, on spreading inductance)
        let layout = board(&[("U1", 0.0), ("C1", 20.0), ("C2", 60.0)], "");
        let copper = Copper::new(&layout);
        let lines = Lines::new(&copper);
        let supplies = Supplies::new(&lines, copper.net("G").unwrap()).unwrap();
        let net = copper.net("V").unwrap();
        let capacitor = Member::Capacitor { farad: 100e-9, ohms: 0.02, henry: 0.5e-9 };
        let all = [placed(&copper, "U1", SOURCE), placed(&copper, "C1", capacitor), placed(&copper, "C2", capacitor)];
        let loops = supplies.loops(net, &all);
        for (found, distance) in loops[1..].iter().zip([20.0_f64, 60.0]) {
            let expected = MU_0 * 0.2e-3 / PI * (distance / 2.0).acosh();
            let found = found.unwrap().inductance.value;
            // the edge of the board turns the current back, which adds a little for the far one
            assert!(found / expected > 0.97 && found / expected < 1.12, "{distance} mm: {found:.3e} instead of {expected:.3e}");
        }
        // from pads of 1 mm radius to 2 mm around them, µ₀·h/2π·ln(2); the ground plane's part is counted with the supply
        let mounting = supplies.mounting(net, all[1].supply, all[1].ground).unwrap().inductance.value;
        let expected = MU_0 * 0.2e-3 / (2.0 * PI) * 2.0_f64.ln();
        assert!((mounting / expected - 1.0).abs() < 0.2, "{mounting:.3e} instead of {expected:.3e}");
        // as a rail: at the frequency where the capacitor is a coil, a chip sees the way to it
        let load = Member::Load { farad: 1e-12, ohms: 0.001, henry: 1e-11 };
        let members = [
            placed(&copper, "U1", Member::Source { ohms: 1.0, henry: 1e-3 }),
            placed(&copper, "C1", load),
            placed(&copper, "C2", capacitor),
        ];
        let (rail, there) = supplies.rail(net, &members).unwrap();
        assert_eq!(there, [0, 1, 2]);
        let hertz = 100e6;
        let henry = MU_0 * 0.2e-3 / PI * (40.0_f64 / 2.0).acosh() + 0.5e-9;
        let expected = 2.0 * PI * hertz * henry - 1.0 / (2.0 * PI * hertz * 100e-9);
        let found = rail.impedance(0, hertz);
        assert!((found / expected - 1.0).abs() < 0.12, "{found} instead of {expected}");
    }

    #[test]
    fn a_ground_under_a_part_of_the_supply() {
        // the ground of the board has holes everywhere, as traces cut them: squares of the supply's mesh lie half over it and half not. The matrix of
        // inductances must stay that of a passive network.
        let cut = |ground: &str| {
            let layout = board(&[("U1", 0.0), ("C1", 20.0), ("C2", 60.0)], "");
            let mut layout = layout;
            let net = layout.nets.iter().position(|name| name == "G").unwrap();
            let zone = layout.zones.iter_mut().find(|zone| zone.net == Some(net)).unwrap();
            let teeth: Vec<Point> = match ground {
                "all" => return layout,
                _ => (0..60)
                    .flat_map(|tooth| {
                        let x = f64::from(tooth) * 3.3 - 100.0;
                        [
                            (x, -90.0),
                            (x + 1.7, -90.0),
                            (x + 1.7, 95.0 - f64::from(tooth % 3)),
                            (x + 3.3, 95.0 - f64::from(tooth % 3)),
                        ]
                    })
                    .chain([(98.0, -95.0), (99.0, -95.0), (99.0, 99.0), (-100.0, 99.0)])
                    .map(|(x, y)| Point::new(x, y))
                    .collect(),
            };
            zone.filled = vec![(1, kicad::layout::Shape::polygon(teeth, 0.0))];
            layout
        };
        let henry = |ground: &str| {
            let layout = cut(ground);
            let copper = Copper::new(&layout);
            let lines = Lines::new(&copper);
            let supplies = Supplies::new(&lines, copper.net("G").unwrap()).unwrap();
            let capacitor = Member::Capacitor { farad: 100e-9, ohms: 0.02, henry: 0.5e-9 };
            let load = Member::Load { farad: 1e-9, ohms: 0.1, henry: 1e-9 };
            let all = [placed(&copper, "U1", SOURCE), placed(&copper, "C1", capacitor), placed(&copper, "C2", load)];
            let net = copper.net("V").unwrap();
            assert!(supplies.rail(net, &all).is_some(), "{ground}: no rail");
            // the way in the supply alone: that of the ground around its own holds comes on top of it
            let supply = supplies.supply(net).unwrap();
            let nodes = [0, 2].map(|at: usize| supply.network.node(all[at].supply).unwrap());
            Both::matrix(&supply.fast, &nodes)[1][1]
        };
        // no square has less than with ground everywhere, and none more than without any: so it is for the whole (Rayleigh's law for networks)
        let (whole, comb) = (henry("all"), henry("comb"));
        assert!(comb > whole && comb < NO_PLANE_MM / 0.2 * whole, "{comb:.3e} against {whole:.3e}");
    }

    #[test]
    fn vias_carry_the_current_there_and_back() {
        // 1 mm apart through 1.6 mm: µ₀h/π·arcosh(1/0.3) = 1.2 nH
        let pair = via_pair(1.6, 1.0, 0.3).value;
        assert!((pair - 1.2e-9).abs() < 0.03e-9, "{pair:.3e}");
        // a via of the supply with one of the ground beside it takes half of that loop, up to the difference of ln(s/r) and arcosh(s/2r)
        let via = |x: f64, net: u8| format!(r#"(via (at {x} 50) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net {net}))"#);
        let layout = board(&[("U1", 0.0)], &[via(0.0, 1), via(1.0, 2)].concat());
        let copper = Copper::new(&layout);
        let henry = barrel_henry(&copper, Point::new(0.0, 50.0), 0.3, 1.6, copper.net("G").unwrap());
        assert!((henry / (pair / 2.0) - 1.0).abs() < 0.03, "{henry:.3e}");
    }
}
