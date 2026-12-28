//! Direct current through the copper of a net: resistance between pads, voltage drop, current density.
mod mesh;

pub use mesh::Tile;

use crate::copper::{Copper, Graph, Kind};
use crate::matter::{COPPER, MM};
use crate::method::Method;
use crate::sparse::{Factor, Links};
use crate::value::{Unit, Value};
use kicad::layout::{NetId, Point};
use mesh::{End, Mesh};
use serde::Serialize;
use std::f64::consts::PI;

/// Copper on the wall of a via. IPC-6012 asks for 20 µm on average in class 2, 18 µm at the thinnest spot.
pub const PLATING_MM: f64 = 0.020;

/// What an edge of the network is made of.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Made {
    Track {
        track: usize,
        from_mm: f64,
        to_mm: f64,
    },
    Via {
        via: usize,
        height_mm: f64,
    },
    /// Part of an area: its width over its length.
    Sheet {
        layer: usize,
        width_per_length: f64,
        /// Middle of the square of the mesh that this is a part of.
        at: Point,
    },
}

#[derive(Debug, Clone, Copy)]
pub struct Edge {
    pub a: usize,
    pub b: usize,
    pub made: Made,
}

/// The copper of a net as a network. Its nodes are the joints of the graph, then those of the mesh of its areas.
#[derive(Debug)]
pub struct Network<'a> {
    pub copper: &'a Copper<'a>,
    pub net: NetId,
    pub graph: Graph,
    tiles: Vec<Tile>,
    /// Where the nodes of the mesh are.
    points: Vec<Point>,
    pub edges: Vec<Edge>,
}

impl<'a> Network<'a> {
    pub fn new(copper: &'a Copper<'a>, net: NetId) -> Self {
        let graph = Graph::new(copper, net, true);
        let mesh = Mesh::new(copper, net, &graph.touching);
        let joints = graph.joints.len();
        let pieces = graph.pieces.iter().map(|piece| {
            let made = match piece.kind {
                Kind::Track(track) => Made::Track { track, from_mm: piece.from_mm, to_mm: piece.to_mm },
                Kind::Via(via) => Made::Via { via, height_mm: piece.length_mm() },
            };
            Edge { a: piece.a, b: piece.b, made }
        });
        let node = |end: End| match end {
            End::Joint(joint) => joint as usize,
            End::Point(point) => joints + point as usize,
        };
        let sheets = mesh.links.iter().map(|link| {
            let made = Made::Sheet { layer: link.layer, width_per_length: link.width_per_length, at: link.at };
            Edge { a: node(link.ends.0), b: node(link.ends.1), made }
        });
        let edges = pieces.chain(sheets).filter(|edge| edge.a != edge.b).collect();
        Self { copper, net, graph, tiles: mesh.tiles, points: mesh.points, edges }
    }

    pub fn nodes(&self) -> usize {
        self.graph.joints.len() + self.points.len()
    }

    /// Where a node is, in millimetres.
    pub fn place(&self, node: usize) -> Point {
        match node.checked_sub(self.graph.joints.len()) {
            Some(point) => self.points[point],
            None => self.graph.joints[node].at,
        }
    }

    /// The network with a weight for every edge: conductance, or the inverse of an inductance.
    pub fn weighted(&self, weight: impl Fn(&Edge) -> f64) -> Links {
        let places = (0..self.nodes()).map(|node| self.place(node)).map(|p| (p.x, p.y)).collect();
        let links = self.edges.iter().map(|edge| (edge.a as u32, edge.b as u32, weight(edge))).collect();
        Links { places, links }
    }

    /// Of the copper of a layer, in metres.
    fn thickness(&self, layer: usize) -> f64 {
        self.copper.stack.foils.get(layer).map_or(0.035, |foil| foil.thickness_mm) * MM
    }

    /// Siemens at 20 °C.
    pub fn conductance(&self, edge: &Edge) -> f64 {
        match edge.made {
            Made::Track { track, from_mm, to_mm } => {
                let track = &self.copper.layout.tracks[track];
                // width over length has no unit
                self.thickness(track.layer) * track.width / (COPPER * (to_mm - from_mm))
            }
            Made::Via { via, height_mm } => barrel_area(self.copper.layout.vias[via].drill) / (COPPER * height_mm.max(1e-3) * MM),
            Made::Sheet { layer, width_per_length, .. } => self.thickness(layer) * width_per_length / COPPER,
        }
    }

    /// Ready for questions about direct current, seen from one pad. `None` if the pad has no copper of this net.
    pub fn from_pad(&self, pad: usize) -> Option<Direct<'_>> {
        let from = self.node(pad)?;
        Some(Direct { network: self, factor: self.weighted(|edge| self.conductance(edge)).factor(from), from })
    }

    pub fn node(&self, pad: usize) -> Option<usize> {
        self.graph.joint_of(pad)
    }

    /// Resistance from pad to pad.
    pub fn resistance(&self, from: usize, to: usize) -> Option<Value> {
        self.from_pad(from)?.resistance(to)
    }
}

/// m²; `KiCad`'s drill is the finished hole, the wall is outside of it.
fn barrel_area(drill_mm: f64) -> f64 {
    PI * (drill_mm + PLATING_MM) * PLATING_MM * MM * MM
}

/// The network solved with one pad as the reference.
#[derive(Debug)]
pub struct Direct<'n> {
    network: &'n Network<'n>,
    factor: Factor,
    from: usize,
}

/// Currents and voltages in a net.
#[derive(Debug, Clone, Serialize)]
pub struct Flow {
    /// Pads with their voltage against the reference pad; only those that are connected to it.
    pub pads: Vec<(usize, Value)>,
    pub tracks: Vec<TrackFlow>,
    pub vias: Vec<ViaFlow>,
    /// The highest density of current in an area, and where, for each layer that has one.
    pub areas: Vec<AreaFlow>,
    /// Heat in the copper of the net.
    pub power: Value,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct TrackFlow {
    pub track: usize,
    pub from_mm: f64,
    pub to_mm: f64,
    /// Positive from the start of the track to its end.
    pub amps: f64,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct ViaFlow {
    pub via: usize,
    /// The largest current between two of its layers.
    pub amps: f64,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct AreaFlow {
    pub layer: usize,
    pub x_mm: f64,
    pub y_mm: f64,
    /// Current across a strip of a millimetre, A/mm.
    pub amps_per_mm: f64,
}

impl Direct<'_> {
    pub fn is_connected(&self, pad: usize) -> bool {
        self.network.node(pad).is_some_and(|node| self.factor.reaches(node))
    }

    pub fn resistance(&self, to: usize) -> Option<Value> {
        let node = self.network.node(to).filter(|node| self.factor.reaches(*node))?;
        let ohms = if node == self.from { 0.0 } else { self.factor.solve(&[(node, 1.0)])[node] };
        Some(Value::new(ohms, Unit::Ohm, Method::SheetMesh))
    }

    /// Resistances seen from the reference: entry (i, j) is the voltage at pad i for an ampere into pad j.
    pub fn matrix(&self, pads: &[usize]) -> Vec<Vec<f64>> {
        let nodes: Vec<Option<usize>> =
            pads.iter().map(|pad| self.network.node(*pad).filter(|n| self.factor.reaches(*n))).collect();
        let mut rows = vec![vec![0.0; pads.len()]; pads.len()];
        for (column, node) in nodes.iter().enumerate() {
            let Some(node) = node else { continue };
            let volts = self.factor.solve(&[(*node, 1.0)]);
            for (row, other) in nodes.iter().enumerate() {
                rows[row][column] = other.map_or(0.0, |other| volts[other]);
            }
        }
        rows
    }

    /// Currents in amperes into the copper at pads, negative where a load takes it out. The reference pad takes the rest.
    pub fn flow(&self, currents: &[(usize, f64)]) -> Flow {
        let network = self.network;
        let nodes: Vec<(usize, f64)> = currents.iter().filter_map(|(pad, amps)| Some((network.node(*pad)?, *amps))).collect();
        let volts = self.factor.solve(&nodes);
        let (mut tracks, mut vias, mut power) = (Vec::new(), Vec::<ViaFlow>::new(), 0.0);
        let joints = network.graph.joints.len();
        let volt_at = |end: End| match end {
            End::Joint(joint) => volts[joint as usize],
            End::Point(point) => volts[joints + point as usize],
        };
        for edge in &network.edges {
            let drop = volts[edge.a] - volts[edge.b];
            let amps = drop * network.conductance(edge);
            power += drop * amps;
            match edge.made {
                Made::Track { track, from_mm, to_mm } => tracks.push(TrackFlow { track, from_mm, to_mm, amps }),
                Made::Via { via, .. } => match vias.iter_mut().find(|flow| flow.via == via) {
                    Some(flow) => flow.amps = flow.amps.max(amps.abs()),
                    None => vias.push(ViaFlow { via, amps: amps.abs() }),
                },
                Made::Sheet { .. } => {}
            }
        }
        let mut areas: Vec<AreaFlow> = Vec::new();
        for tile in &network.tiles {
            let [a, b, c, d] = tile.corners.map(volt_at);
            // mean slope of the voltage over the square, in volts per millimetre
            let slope = ((b + c - a - d) / 2.0).hypot((c + d - a - b) / 2.0) / tile.size_mm;
            let amps_per_mm = slope * network.thickness(tile.layer) / COPPER * MM;
            let found = AreaFlow { layer: tile.layer, x_mm: tile.at.x, y_mm: tile.at.y, amps_per_mm };
            match areas.iter_mut().find(|area| area.layer == tile.layer) {
                Some(area) if area.amps_per_mm >= amps_per_mm => {}
                Some(area) => *area = found,
                None => areas.push(found),
            }
        }
        let layout = network.copper.layout;
        let own = network.copper.nets[network.net].pads.iter().filter(|pad| layout.pads[**pad].layers != 0);
        let connected = own.filter(|pad| self.is_connected(**pad));
        let volt = |pad: &usize| Value::new(network.node(*pad).map_or(0.0, |node| volts[node]), Unit::Volt, Method::SheetMesh);
        Flow {
            pads: connected.map(|pad| (*pad, volt(pad))).collect(),
            tracks,
            vias,
            areas,
            power: Value::new(power, Unit::Watt, Method::SheetMesh),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
