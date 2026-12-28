//! From the copper of a supply and its ground to a `Rail`: resistance and inductance between everything that hangs on it.
//!
//! At high frequency the current of a supply spreads in its copper so that its loop with the ground is smallest. Over a plane that is the
//! same problem as direct current in a sheet, with the inductance of a square, µ₀ times the distance of the planes, in the place of the
//! resistance of a square. So the network of the net is solved twice, with resistances and with inductances.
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
        let mut around: Vec<Option<Vec<Stretch>>> = vec![None; copper.layout.tracks.len()];
        let mut henry: Vec<f64> = Vec::with_capacity(network.edges.len());
        for edge in &network.edges {
            henry.push(match edge.made {
                Made::Track { track, from_mm, to_mm } => {
                    let stretches = around[track].get_or_insert_with(|| copper.around(track));
                    track_henry(lines, track, stretches, from_mm, to_mm)
                }
                Made::Via { via, height_mm } => {
                    barrel_henry(copper, copper.layout.vias[via].at, copper.layout.vias[via].drill, height_mm, back)
                }
                Made::Sheet { layer, width_per_length } => {
                    let distance = if is_ground { COUNTED_MM } else { back_distance(copper, layer, network.place(edge.a), back) };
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
        Some(Self { network, slow, fast })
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
