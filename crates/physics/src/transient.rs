//! A small circuit solver in time: lines without distortion by the method of characteristics (Bergeron; Dommel, IEEE Trans. PAS-88
//! (1969) 388), lumped parts by the trapezoidal rule, everything linear, the step fixed. A line only knows what left its other end
//! one delay ago, so it separates the circuit into small groups of nodes that are solved on their own.
use crate::dense::Matrix;
use serde::{Deserialize, Serialize};

/// A piece of line between two nodes and the return path below it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Wire {
    pub a: usize,
    pub b: usize,
    /// Ω
    pub z0: f64,
    /// From end to end, seconds.
    pub delay: f64,
    /// From end to end, Ω.
    pub ohms: f64,
    /// Area between the line and its return, m², as the sum of height times way in x and y: what radiates and what picks up fields.
    pub area: [f64; 2],
}

impl Wire {
    fn farad(&self) -> f64 {
        self.delay / self.z0
    }

    fn henry(&self) -> f64 {
        self.delay * self.z0
    }

    fn turned(self) -> Self {
        Self { a: self.b, b: self.a, area: self.area.map(|area| -area), ..self }
    }

    /// Both one after the other: capacitances and inductances add up.
    fn then(self, next: Self) -> Self {
        let (farad, henry) = (self.farad() + next.farad(), self.henry() + next.henry());
        Self {
            a: self.a,
            b: next.b,
            z0: (henry / farad).sqrt(),
            delay: (henry * farad).sqrt(),
            ohms: self.ohms + next.ohms,
            area: [self.area[0] + next.area[0], self.area[1] + next.area[1]],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Element {
    Resistor(f64),
    Capacitor(f64),
    Coil(f64),
}

/// A part between two nodes, or a node and the return.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Lump {
    pub a: usize,
    pub b: Option<usize>,
    pub element: Element,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Circuit {
    pub nodes: usize,
    pub wires: Vec<Wire>,
    pub lumps: Vec<Lump>,
}

/// A voltage that goes from 0 to 1 V in a straight line, behind a resistance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ramp {
    pub node: usize,
    pub ohms: f64,
    pub rise: f64,
}

/// Waves that something outside puts on a wire: added to what arrives at its ends, a value for each step.
#[derive(Debug, Clone)]
pub struct Push {
    pub wire: usize,
    pub at_a: Vec<f32>,
    pub at_b: Vec<f32>,
}

/// What happened, a value for each step from the start of the ramp.
#[derive(Debug, Clone, Default)]
pub struct Course {
    pub step: f64,
    pub steps: usize,
    /// Volts of every node.
    pub volts: Vec<Vec<f32>>,
    /// Waves that leave the ends of the wires: towards `b`, towards `a`.
    pub waves: Vec<[Vec<f32>; 2]>,
}

/// A circuit with fewer wires that does the same at a given rise time.
#[derive(Debug, Clone)]
pub struct Simplified {
    pub circuit: Circuit,
    /// For every wire those of the original it is made of, and whether they are turned round.
    pub made_of: Vec<Vec<(usize, bool)>>,
}

/// A wire and what it is made of, as in `Simplified`.
type Joined = (Wire, Vec<(usize, bool)>);

impl Circuit {
    pub fn node(&mut self) -> usize {
        self.nodes += 1;
        self.nodes - 1
    }

    pub fn add(&mut self, a: usize, b: Option<usize>, element: Element) {
        self.lumps.push(Lump { a, b, element });
    }

    /// Joins wires that follow each other where nothing else is connected and the difference between them is too short or too small to be
    /// seen by an edge of this rise time. `keep` are nodes that must stay.
    pub fn simplified(&self, rise: f64, keep: &[usize]) -> Simplified {
        /// Lines shorter than this part of the rise time are seen as one with their neighbours (Johnson and Graham take a sixth as the border to
        /// a lumped circuit).
        const SHORT: f64 = 0.1;
        const ALIKE: f64 = 0.03;
        let mut fixed = vec![false; self.nodes];
        for node in keep.iter().copied().chain(self.lumps.iter().flat_map(|lump| [Some(lump.a), lump.b]).flatten()) {
            fixed[node] = true;
        }
        let mut wires: Vec<Option<Joined>> =
            self.wires.iter().enumerate().map(|(index, wire)| Some((*wire, vec![(index, false)]))).collect();
        let mut ends: Vec<Vec<usize>> = vec![Vec::new(); self.nodes];
        for (index, wire) in self.wires.iter().enumerate() {
            ends[wire.a].push(index);
            ends[wire.b].push(index);
        }
        for node in 0..self.nodes {
            let [first, second] = ends[node][..] else { continue };
            if fixed[node] || first == second {
                continue;
            }
            let (Some(one), Some(other)) = (&wires[first], &wires[second]) else { continue };
            let is_short = one.0.delay + other.0.delay < SHORT * rise;
            let is_alike = (one.0.z0 - other.0.z0).abs() < ALIKE * (one.0.z0 + other.0.z0);
            if !is_short && !is_alike {
                continue;
            }
            let turned = |(wire, parts): &Joined| {
                (wire.turned(), parts.iter().rev().map(|(index, turned)| (*index, !turned)).collect::<Vec<_>>())
            };
            let (head, mut parts) = if one.0.b == node { one.clone() } else { turned(one) };
            let (tail, more) = if other.0.a == node { other.clone() } else { turned(other) };
            parts.extend(more);
            let joined = head.then(tail);
            // the far end of the second one now belongs to the first
            for end in &mut ends[tail.b] {
                if *end == second {
                    *end = first;
                }
            }
            wires[first] = Some((joined, parts));
            wires[second] = None;
            ends[node].clear();
        }
        let (wires, made_of) = wires.into_iter().flatten().unzip();
        Simplified { circuit: Self { nodes: self.nodes, wires, lumps: self.lumps.clone() }, made_of }
    }

    /// Longest time constants there can be: a resistance that feeds all capacitances, and a wave that runs to and fro.
    pub fn slowness(&self, ohms: f64) -> (f64, f64) {
        let lumps = self.lumps.iter().map(|lump| if let Element::Capacitor(farad) = lump.element { farad } else { 0.0 });
        let farad: f64 = self.wires.iter().map(Wire::farad).chain(lumps).sum();
        (ohms * farad, self.wires.iter().map(|wire| wire.delay).sum())
    }

    /// Runs the circuit from rest. Wires with less delay than a step become a coil and two capacitors.
    pub fn run(&self, ramp: Option<Ramp>, pushes: &[Push], step: f64, steps: usize) -> Course {
        let mut lumps = self.lumps.clone();
        let is_line = |wire: &Wire| wire.delay >= step;
        for wire in self.wires.iter().filter(|wire| !is_line(wire) && wire.delay > 0.0) {
            let half = Element::Capacitor(wire.farad() / 2.0);
            lumps.push(Lump { a: wire.a, b: Some(wire.b), element: Element::Coil(wire.henry()) });
            lumps.push(Lump { a: wire.a, b: None, element: half });
            lumps.push(Lump { a: wire.b, b: None, element: half });
        }
        let conductance = |lump: &Lump| match lump.element {
            Element::Resistor(ohms) => 1.0 / ohms,
            Element::Capacitor(farad) => 2.0 * farad / step,
            Element::Coil(henry) => step / (2.0 * henry),
        };
        let groups = Groups::new(self, &lumps, ramp, is_line, conductance);
        // nothing ever moves a node that is on nothing: many are left over from `simplified`
        let mut is_used = vec![false; self.nodes];
        let on_wires = self.wires.iter().flat_map(|wire| [wire.a, wire.b]);
        let on_lumps = lumps.iter().flat_map(|lump| [Some(lump.a), lump.b]).flatten();
        on_wires.chain(on_lumps).chain(ramp.map(|ramp| ramp.node)).for_each(|node| is_used[node] = true);
        let room = |used: &bool| if *used { Vec::with_capacity(steps) } else { vec![0.0; steps] };
        let mut course = Course {
            step,
            steps,
            volts: is_used.iter().map(room).collect(),
            waves: vec![[Vec::with_capacity(steps), Vec::with_capacity(steps)]; self.wires.len()],
        };
        let used: Vec<usize> = (0..self.nodes).filter(|node| is_used[*node]).collect();
        // the waves on their way: the wire, how many steps, the part of a step that is left, and what is left of the wave
        let ways: Vec<(usize, &Wire, usize, f32, f32)> = self
            .wires
            .iter()
            .enumerate()
            .filter(|(_, wire)| is_line(wire))
            .map(|(index, wire)| {
                let way = (wire.delay / step).max(1.0);
                (index, wire, way as usize, way.fract() as f32, (-wire.ohms / (2.0 * wire.z0)).exp() as f32)
            })
            .collect();
        // parts that remember something, each with its conductance and the current that it holds
        let is_moving = |lump: &&Lump| !matches!(lump.element, Element::Resistor(_));
        let mut moving: Vec<(Lump, f64, f64)> =
            lumps.iter().filter(is_moving).map(|lump| (*lump, conductance(lump), 0.0)).collect();
        let (mut push, mut volts) = (vec![0.0; self.nodes], vec![0.0; self.nodes]);
        let mut arriving = vec![[0.0_f32; 2]; self.wires.len()];
        for now in 0..steps {
            push.fill(0.0);
            for (index, _, way, part, left) in &ways {
                let sent = |wave: &[f32]| {
                    let at = |back: usize| now.checked_sub(back).map_or(0.0, |at| wave[at]);
                    (at(*way) * (1.0 - part) + at(way + 1) * part) * left
                };
                // what left `b` arrives at `a`, and the other way round
                let [there, back] = &course.waves[*index];
                arriving[*index] = [sent(back), sent(there)];
            }
            for more in pushes.iter().filter(|more| is_line(&self.wires[more.wire])) {
                arriving[more.wire][0] += more.at_a.get(now).copied().unwrap_or(0.0);
                arriving[more.wire][1] += more.at_b.get(now).copied().unwrap_or(0.0);
            }
            for (index, wire, ..) in &ways {
                push[wire.a] += 2.0 * f64::from(arriving[*index][0]) / wire.z0;
                push[wire.b] += 2.0 * f64::from(arriving[*index][1]) / wire.z0;
            }
            for (lump, _, held) in &moving {
                push[lump.a] += held;
                if let Some(b) = lump.b {
                    push[b] -= held;
                }
            }
            if let Some(ramp) = ramp {
                let source = if ramp.rise > 0.0 { (now as f64 * step / ramp.rise).min(1.0) } else { 1.0 };
                push[ramp.node] += source / ramp.ohms;
            }
            groups.solve(&push, &mut volts);
            for (lump, g, held) in &mut moving {
                let across = volts[lump.a] - lump.b.map_or(0.0, |b| volts[b]);
                if let Element::Capacitor(_) = lump.element {
                    // the current through it is g·v - held; the trapezoidal rule wants g·v + i for the next step
                    *held = 2.0 * *g * across - *held;
                } else {
                    *held -= 2.0 * *g * across;
                }
            }
            for ((wire, arriving), [there, back]) in self.wires.iter().zip(&arriving).zip(&mut course.waves) {
                there.push(volts[wire.a] as f32 - arriving[0]);
                back.push(volts[wire.b] as f32 - arriving[1]);
            }
            for node in &used {
                course.volts[*node].push(volts[*node] as f32);
            }
        }
        course
    }
}

/// Siemens at every node, so that one that nothing holds stays at zero.
const LEAK: f64 = 1e-9;

/// Nodes that are joined by something other than lines, with the inverse of their conductances.
struct Groups {
    groups: Vec<(Vec<usize>, Matrix)>,
}

impl Groups {
    fn new(
        circuit: &Circuit,
        lumps: &[Lump],
        ramp: Option<Ramp>,
        is_line: impl Fn(&Wire) -> bool,
        conductance: impl Fn(&Lump) -> f64,
    ) -> Self {
        let mut group: Vec<usize> = (0..circuit.nodes).collect();
        let root = |group: &[usize], mut node: usize| {
            while group[node] != node {
                node = group[node];
            }
            node
        };
        for lump in lumps {
            if let Some(b) = lump.b {
                let (a, b) = (root(&group, lump.a), root(&group, b));
                group[a.max(b)] = a.min(b);
            }
        }
        let roots: Vec<usize> = (0..circuit.nodes).map(|node| root(&group, node)).collect();
        let mut place = vec![0; circuit.nodes];
        let mut members: Vec<Vec<usize>> = vec![Vec::new(); circuit.nodes];
        for (node, root) in roots.iter().enumerate() {
            place[node] = members[*root].len();
            members[*root].push(node);
        }
        let mut matrices: Vec<Matrix> = members.iter().map(|members| Matrix::new(members.len())).collect();
        for (node, root) in roots.iter().enumerate() {
            matrices[*root].row_mut(place[node])[place[node]] += LEAK;
        }
        let mut own = |node: usize, siemens: f64| matrices[roots[node]].row_mut(place[node])[place[node]] += siemens;
        for wire in circuit.wires.iter().filter(|wire| is_line(wire)) {
            own(wire.a, 1.0 / wire.z0);
            own(wire.b, 1.0 / wire.z0);
        }
        if let Some(ramp) = ramp {
            own(ramp.node, 1.0 / ramp.ohms);
        }
        for lump in lumps {
            let siemens = conductance(lump);
            own(lump.a, siemens);
            if let Some(b) = lump.b {
                own(b, siemens);
            }
        }
        for lump in lumps {
            if let Some(b) = lump.b {
                let matrix = &mut matrices[roots[b]];
                matrix.row_mut(place[lump.a])[place[b]] -= conductance(lump);
                matrix.row_mut(place[b])[place[lump.a]] -= conductance(lump);
            }
        }
        // a node with nothing but the leak stays at zero
        let is_held = |members: &[usize], matrix: &Matrix| members.len() > 1 || members.len() == 1 && matrix.row(0)[0] > LEAK;
        let groups = members.into_iter().zip(matrices).filter(|(members, matrix)| is_held(members, matrix));
        // the matrix always has an inverse: its diagonal outweighs the rest because of the leak
        Self { groups: groups.filter_map(|(members, matrix)| Some((members, matrix.inverse()?))).collect() }
    }

    fn solve(&self, push: &[f64], volts: &mut [f64]) {
        for (members, inverse) in &self.groups {
            for (row, node) in members.iter().enumerate() {
                volts[*node] = inverse.row(row).iter().zip(members).map(|(ohms, other)| ohms * push[*other]).sum();
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const PS: f64 = 1e-12;

    fn wire(a: usize, b: usize, z0: f64, delay: f64) -> Wire {
        Wire { a, b, z0, delay, ohms: 0.0, area: [0.0; 2] }
    }

    fn at(course: &Course, node: usize, time: f64) -> f64 {
        f64::from(course.volts[node][(time / course.step).round() as usize])
    }

    #[test]
    fn an_open_line_rings_by_the_lattice() {
        // 10 Ω into 50 Ω: 5/6 V travels; the open end doubles it, the source sends -2/3 of it back (Johnson and Graham, 4.3)
        let circuit = Circuit { nodes: 2, wires: vec![wire(0, 1, 50.0, 1000.0 * PS)], lumps: Vec::new() };
        let course = circuit.run(Some(Ramp { node: 0, ohms: 10.0, rise: 100.0 * PS }), &[], 10.0 * PS, 1200);
        let (first, back) = (5.0 / 6.0, -2.0 / 3.0);
        assert!(at(&course, 1, 900.0 * PS).abs() < 1e-6);
        assert!((at(&course, 0, 500.0 * PS) - first).abs() < 1e-6);
        for round in 0..5 {
            let sum: f64 = (0..=round).map(|n| 2.0 * first * f64::powi(back, n)).sum();
            let time = (1500.0 + 2000.0 * f64::from(round)) * PS;
            assert!((at(&course, 1, time) - sum).abs() < 1e-5, "round {round}: {} {sum}", at(&course, 1, time));
        }
    }

    #[test]
    fn a_matched_line_only_delays() {
        let mut circuit = Circuit { nodes: 2, wires: vec![wire(0, 1, 50.0, 333.0 * PS)], lumps: Vec::new() };
        circuit.add(1, None, Element::Resistor(50.0));
        let course = circuit.run(Some(Ramp { node: 0, ohms: 50.0, rise: 100.0 * PS }), &[], 2.0 * PS, 1000);
        // half way up its half volt in the middle of the ramp
        assert!((at(&course, 1, 383.0 * PS) - 0.25).abs() < 6e-3);
        assert!((at(&course, 1, 1500.0 * PS) - 0.5).abs() < 1e-6);
        let most = course.volts[1].iter().copied().fold(0.0, f32::max);
        assert!(most < 0.5001);
    }

    #[test]
    fn a_coil_and_a_capacitor_swing() {
        // 10 Ω, 10 nH, 10 pF: ζ = R/2·√(C/L) = 0.158, overshoot exp(-πζ/√(1-ζ²)) = 0.605, first top after π√(LC)/√(1-ζ²)
        let mut circuit = Circuit { nodes: 2, ..Circuit::default() };
        circuit.add(0, Some(1), Element::Coil(10e-9));
        circuit.add(1, None, Element::Capacitor(10e-12));
        let course = circuit.run(Some(Ramp { node: 0, ohms: 10.0, rise: 0.0 }), &[], 1.0 * PS, 6000);
        let (top, volts) = course.volts[1].iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap();
        let damping: f64 = 5.0 * f64::sqrt(10e-12 / 10e-9);
        let slowed = (1.0 - damping * damping).sqrt();
        assert!((f64::from(*volts) - 1.0 - (-std::f64::consts::PI * damping / slowed).exp()).abs() < 2e-3, "{volts}");
        let time = std::f64::consts::PI * f64::sqrt(10e-9 * 10e-12) / slowed;
        assert!((top as f64 * PS / time - 1.0).abs() < 5e-3);
    }

    #[test]
    fn a_line_in_many_short_pieces_is_one_line() {
        let pieces: Vec<Wire> = (0..50).map(|n| wire(n, n + 1, if n % 2 == 0 { 45.0 } else { 55.0 }, 20.0 * PS)).collect();
        let many = Circuit { nodes: 51, wires: pieces, lumps: Vec::new() };
        let simple = many.simplified(1000.0 * PS, &[0, 50]);
        assert!(simple.circuit.wires.len() < 20, "{}", simple.circuit.wires.len());
        assert_eq!(simple.made_of.iter().map(Vec::len).sum::<usize>(), 50);
        let ramp = Some(Ramp { node: 0, ohms: 20.0, rise: 1000.0 * PS });
        let (full, less) = (many.run(ramp, &[], 10.0 * PS, 1000), simple.circuit.run(ramp, &[], 10.0 * PS, 1000));
        let worst = full.volts[50].iter().zip(&less.volts[50]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(worst < 0.02, "{worst}");
    }

    #[test]
    fn a_branched_net_as_in_ngspice() {
        // 25 Ω, 360 ps of 52 Ω to a fork, 180 ps of 52 Ω with 5 pF and behind 3 nH 2 pF, 310 ps of 68 Ω with 8 pF and 220 Ω; an edge of 400 ps.
        // Voltages of ngspice 42 for the same circuit (ideal lines, steps of 1 ps)
        let mut circuit = Circuit { nodes: 5, ..Circuit::default() };
        circuit.wires = vec![wire(0, 1, 52.0, 360.0 * PS), wire(1, 2, 52.0, 180.0 * PS), wire(1, 3, 68.0, 310.0 * PS)];
        circuit.add(2, None, Element::Capacitor(5e-12));
        circuit.add(3, None, Element::Capacitor(8e-12));
        circuit.add(3, None, Element::Resistor(220.0));
        circuit.add(2, Some(4), Element::Coil(3e-9));
        circuit.add(4, None, Element::Capacitor(2e-12));
        let course = circuit.run(Some(Ramp { node: 0, ohms: 25.0, rise: 400.0 * PS }), &[], 400.0 / 32.0 * PS, 640);
        let times = [800.0, 1200.0, 1600.0, 2400.0, 3500.0, 6000.0];
        for (node, spice) in [
            (2, [0.18675, 0.71014, 0.77667, 0.86071, 1.09051, 0.95636]),
            (3, [0.03428, 0.36925, 0.62122, 1.17218, 0.89735, 0.81855]),
        ] {
            for (time, volts) in times.iter().zip(spice) {
                let found = at(&course, node, time * PS);
                assert!((found - volts).abs() < 0.01, "node {node} at {time} ps: {found:.4} instead of {volts}");
            }
        }
    }
}
