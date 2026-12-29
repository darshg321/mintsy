//! The signal nets of a board as circuits of lines, and what an edge does on them: what arrives where and when, what the neighbours get,
//! what the driver has to give, and the current loops that radiate.
//!
//! Everything is linear and is computed for a step of one volt. A net that couples into another is taken to be not disturbed by it, which
//! is right to about the square of the coupling (a tenth gives a hundredth).
use crate::copper::{Copper, Graph, Kind, Stretch};
use crate::line::Lines;
use crate::matter::{EPS_0, MM, MU_0};
use crate::radiate::EdgeSpectrum;
use crate::transient::{Circuit, Course, Element, Push, Ramp, Simplified, Wire};
use kicad::layout::NetId;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::PI;

/// A pin on a net.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Pin {
    /// Index into the pads of the layout.
    pub pad: usize,
    pub farad: f64,
    /// Resistance to a fixed voltage: a termination, a pull resistor, an output that holds its level. `None` for an input.
    pub ohms: Option<f64>,
}

/// A part between two pads through which signals go on: a series resistor, a coupling capacitor, a coil.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Series {
    pub a: usize,
    pub b: usize,
    pub element: Element,
}

/// Nets that are joined by series parts.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Group {
    circuit: Circuit,
    /// Pad and node.
    pads: Vec<(usize, usize)>,
    /// Node, resistance and pad of what holds the net.
    holds: Vec<(usize, f64, usize)>,
}

/// Two wires that run beside each other for a while.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct Coupling {
    /// Group and wire.
    one: (usize, usize),
    other: (usize, usize),
    /// They were drawn in opposite directions.
    turned: bool,
    /// Mutual capacitance and inductance of the whole length, and its delay.
    farad: f64,
    henry: f64,
    delay: f64,
}

/// Data without any reference to the board: it can be kept, sent and stored.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Wiring {
    groups: Vec<Group>,
    /// Group and node of every pad.
    pads: BTreeMap<usize, (usize, usize)>,
    /// The net of every pad.
    nets: BTreeMap<usize, NetId>,
    couplings: Vec<Coupling>,
}

/// What arrives at a pad for a step of one volt, a value for each time step from the start of the edge.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Arrival {
    pub pad: usize,
    pub net: NetId,
    pub volts: Vec<f32>,
}

/// Everything an edge of one volt does.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Answer {
    /// Seconds between the values.
    pub step: f64,
    /// Every pad on the net and on nets behind series parts.
    pub pads: Vec<Arrival>,
    /// Pads of other nets that get something by coupling.
    pub victims: Vec<Arrival>,
}

/// An edge on the net of its driver.
struct Sent {
    group: usize,
    circuit: Simplified,
    course: Course,
}

/// How far a wave goes and how fast, which limits what can come over from it.
struct Extent {
    first: f64,
    span: f64,
    slope: f64,
}

impl Extent {
    fn of(wave: &[f32]) -> Self {
        let first = wave.first().copied().unwrap_or(0.0);
        let (mut low, mut high, mut slope, mut before) = (0.0_f32, 0.0_f32, 0.0_f32, first);
        for now in wave {
            (low, high, slope) = (low.min(*now), high.max(*now), slope.max((now - before).abs()));
            before = *now;
        }
        Self { first: f64::from(first.abs()), span: f64::from(high - low), slope: f64::from(slope) }
    }
    /// The most by which two moments differ that are so many steps apart.
    fn change(&self, steps: f64) -> f64 {
        self.span.min(self.first + self.slope * steps)
    }
}

/// How a receiver sees an edge.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Crossings {
    /// When it sees the first change, from the start of the edge. `None` if never.
    pub first: Option<f64>,
    /// When it sees the last one.
    pub last: Option<f64>,
    /// How many changes it sees; one is right.
    pub count: u32,
    pub highest: f64,
    pub lowest: f64,
}

/// A wire of a net while it is put together: where on which track it lies.
struct Laid {
    track: usize,
    from_mm: f64,
    to_mm: f64,
    around: Stretch,
    group: usize,
    wire: usize,
    net: NetId,
}

impl Wiring {
    /// Signal nets with their pins and the parts between them. Nets that are not named (supplies, ground) count as fixed voltages.
    pub fn new(lines: &Lines, nets: &[NetId], pins: &[Pin], series: &[Series]) -> Self {
        Self::new_with(lines, nets, pins, series, &|_| {})
    }

    /// `new`, which tells how much of its work is done, from 0 to 1.
    pub fn new_with(lines: &Lines, nets: &[NetId], pins: &[Pin], series: &[Series], progress: &(dyn Fn(f64) + Sync)) -> Self {
        let copper = lines.copper;
        let layout = copper.layout;
        lines.prepare_with(nets, progress);
        let mut wiring = Self::default();
        let mut group_of: BTreeMap<NetId, usize> = nets.iter().map(|net| (*net, *net)).collect();
        let net_of = |pad: usize| layout.pads.get(pad).and_then(|pad| pad.net).filter(|net| nets.contains(net));
        for part in series {
            if let (Some(a), Some(b)) = (net_of(part.a), net_of(part.b)) {
                let (keep, lose) = (group_of[&a].min(group_of[&b]), group_of[&a].max(group_of[&b]));
                group_of.values_mut().filter(|group| **group == lose).for_each(|group| *group = keep);
            }
        }
        let mut numbers: Vec<usize> = group_of.values().copied().collect();
        numbers.sort_unstable();
        numbers.dedup();
        wiring.groups = vec![Group::default(); numbers.len()];
        let mut laid = Vec::new();
        for (net, group) in &group_of {
            let group = numbers.binary_search(group).unwrap_or(0);
            wiring.add_net(lines, *net, group, &mut laid);
        }
        for pin in pins {
            if let Some((group, node)) = wiring.pads.get(&pin.pad).copied() {
                let group = &mut wiring.groups[group];
                if pin.farad > 0.0 {
                    group.circuit.add(node, None, Element::Capacitor(pin.farad));
                }
                if let Some(ohms) = pin.ohms {
                    group.holds.push((node, ohms.max(LEAST_OHMS), pin.pad));
                }
            }
        }
        for part in series {
            match (wiring.pads.get(&part.a).copied(), wiring.pads.get(&part.b).copied()) {
                (Some((group, a)), Some((_, b))) => wiring.groups[group].circuit.add(a, Some(b), part.element),
                // the other end is a supply: a resistor to it holds the net
                (Some((group, node)), None) | (None, Some((group, node))) => match part.element {
                    Element::Resistor(ohms) => wiring.groups[group].holds.push((node, ohms.max(LEAST_OHMS), usize::MAX)),
                    element => wiring.groups[group].circuit.add(node, None, element),
                },
                (None, None) => {}
            }
        }
        wiring.couple(lines, &laid);
        wiring.couple_layers(lines, &laid);
        wiring
    }

    fn add_net(&mut self, lines: &Lines, net: NetId, number: usize, laid: &mut Vec<Laid>) {
        let copper = lines.copper;
        let graph = Graph::new(copper, net, false);
        let group = &mut self.groups[number];
        let first = group.circuit.nodes;
        group.circuit.nodes += graph.joints.len();
        for pad in &copper.nets[net].pads {
            if let Some(joint) = graph.joint_of(*pad) {
                group.pads.push((*pad, first + joint));
                self.pads.insert(*pad, (number, first + joint));
                self.nets.insert(*pad, net);
            }
        }
        for piece in &graph.pieces {
            let (a, b) = (first + piece.a, first + piece.b);
            match piece.kind {
                Kind::Via(via) => group.circuit.wires.push(barrel(copper, via, piece.length_mm(), a, b)),
                Kind::Track(track) => {
                    let stretches = lines.around(track);
                    let mut from = a;
                    let parts: Vec<(Stretch, f64, f64)> = stretches
                        .iter()
                        .map(|stretch| (*stretch, stretch.from_mm.max(piece.from_mm), stretch.to_mm.min(piece.to_mm)))
                        .filter(|(_, from, to)| to > from)
                        .collect();
                    for (index, (stretch, from_mm, to_mm)) in parts.iter().enumerate() {
                        let to = if index + 1 == parts.len() { b } else { group.circuit.node() };
                        let wire = wire(lines, track, stretch, (*from_mm, *to_mm), (from, to));
                        laid.push(Laid {
                            track,
                            from_mm: *from_mm,
                            to_mm: *to_mm,
                            around: *stretch,
                            group: number,
                            wire: group.circuit.wires.len(),
                            net,
                        });
                        group.circuit.wires.push(wire);
                        from = to;
                    }
                }
            }
        }
        // an area is a plate above whatever is under it
        for area in &copper.nets[net].areas {
            let area = &copper.areas[*area];
            let at = area.shape.points()[0];
            let layers = (0..copper.raster.layers.len())
                .filter(|other| *other != area.layer && copper.raster.net(*other, at).is_some_and(|other| other != net));
            let distance = layers.map(|other| copper.stack.distance_mm(area.layer, other)).fold(f64::INFINITY, f64::min);
            let joint = graph.pieces.iter().flat_map(|piece| [piece.a, piece.b]).chain(0..graph.joints.len()).find(|joint| {
                let joint = &graph.joints[*joint];
                joint.layer == area.layer && area.shape.covers(joint.at)
            });
            if let Some(joint) = joint.filter(|_| distance.is_finite()) {
                const ER: f64 = 4.4;
                let farad = EPS_0 * ER * area.shape.area() * MM * MM / (distance * MM);
                group.circuit.add(first + joint, None, Element::Capacitor(farad));
            }
        }
    }

    /// Finds the wires that run beside each other. Each pair is seen from both sides and counted once.
    fn couple(&mut self, lines: &Lines, laid: &[Laid]) {
        let layout = lines.copper.layout;
        let mut on_track: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (index, one) in laid.iter().enumerate() {
            on_track.entry(one.track).or_default().push(index);
        }
        for one in laid {
            let sides = [one.around.left, one.around.right].into_iter().flatten();
            for net in sides.filter_map(|side| side.net).filter(|net| *net > one.net) {
                let Some((_, _, track)) = lines.neighbour(one.track, &one.around, net) else { continue };
                let (from, to) = (lines.copper.along(one.track, one.from_mm), lines.copper.along(one.track, one.to_mm));
                let middle = lines.copper.along(one.track, f64::midpoint(one.from_mm, one.to_mm));
                // the wire of the other net beside the middle of this one
                let candidates = on_track.get(&track).map(Vec::as_slice).unwrap_or_default();
                let near = |index: &&usize| {
                    let other = &laid[**index];
                    lines.copper.along(track, f64::midpoint(other.from_mm, other.to_mm)).distance(middle)
                        - (other.to_mm - other.from_mm) / 2.0
                };
                let Some(other) = candidates.iter().min_by(|a, b| near(a).total_cmp(&near(b))).map(|index| &laid[*index]) else {
                    continue;
                };
                if other.group == one.group {
                    continue;
                }
                let Some((farad, henry)) = lines.mutual(one.track, &one.around, net) else { continue };
                let beside = &layout.tracks[track];
                let along = (to.x - from.x) * (beside.end.x - beside.start.x) + (to.y - from.y) * (beside.end.y - beside.start.y);
                let length = (one.to_mm - one.from_mm) * MM;
                self.couplings.push(Coupling {
                    one: (one.group, one.wire),
                    other: (other.group, other.wire),
                    turned: along < 0.0,
                    farad: farad * length,
                    henry: henry * length,
                    delay: self.groups[one.group].circuit.wires[one.wire].delay,
                });
            }
        }
    }

    /// The same for traces on different layers without an area between them.
    fn couple_layers(&mut self, lines: &Lines, laid: &[Laid]) {
        let mut on_track: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for (index, one) in laid.iter().enumerate() {
            on_track.entry(one.track).or_default().push(index);
        }
        for (track, wires) in &on_track {
            for company in lines.copper.along_with(*track) {
                let Some(others) = on_track.get(&company.track) else { continue };
                let Some((farad, henry)) = lines.mutual_behind(*track, &company) else { continue };
                for one in wires.iter().map(|index| &laid[*index]) {
                    let (from, to) = (one.from_mm.max(company.from_mm), one.to_mm.min(company.to_mm));
                    if to - from < 0.1 {
                        continue;
                    }
                    let middle = lines.copper.along(*track, f64::midpoint(from, to));
                    let far = |index: &&usize| {
                        let other = &laid[**index];
                        lines.copper.along(company.track, f64::midpoint(other.from_mm, other.to_mm)).distance(middle)
                            - (other.to_mm - other.from_mm) / 2.0
                    };
                    let nearest = others.iter().min_by(|a, b| far(a).total_cmp(&far(b))).map(|index| &laid[*index]);
                    let Some(other) = nearest.filter(|other| other.group != one.group) else { continue };
                    let length = (to - from) * MM;
                    // less than half a millivolt for a fast edge of one volt
                    if farad * length < 5e-15 && henry * length < 20e-12 {
                        continue;
                    }
                    let wire = &self.groups[one.group].circuit.wires[one.wire];
                    self.couplings.push(Coupling {
                        one: (one.group, one.wire),
                        other: (other.group, other.wire),
                        turned: company.turned,
                        farad: farad * length,
                        henry: henry * length,
                        delay: wire.delay * (to - from) / (one.to_mm - one.from_mm).max(1e-6),
                    });
                }
            }
        }
    }

    /// Whether the pad is on one of the nets.
    pub fn has(&self, pad: usize) -> bool {
        self.pads.contains_key(&pad)
    }

    /// What an edge does that a pin sends with this output resistance and this time from 0 to 100 %. A line that is released and rises by its pull
    /// resistor is an edge that the resistor's pad sends, with a time of 0. `held` are pads of any net that hold their level just now, with
    /// their resistance, beside what `new` was told.
    pub fn answer(&self, driver: usize, ohms: f64, rise: f64, held: &[(usize, f64)]) -> Option<Answer> {
        let sent = self.send(driver, ohms, rise, held)?;
        let [victims] = self.victims(&sent, rise, [held]);
        Some(Answer { step: sent.course.step, pads: self.arrivals(sent.group, &sent.course), victims })
    }

    /// `answer`, and what the neighbours get while only `loose` holds them. The driver's own net is as it is with `held`.
    pub fn answer_with(
        &self,
        driver: usize,
        ohms: f64,
        rise: f64,
        held: &[(usize, f64)],
        loose: &[(usize, f64)],
    ) -> Option<(Answer, Vec<Arrival>)> {
        let sent = self.send(driver, ohms, rise, held)?;
        let [victims, free] = self.victims(&sent, rise, [held, loose]);
        Some((Answer { step: sent.course.step, pads: self.arrivals(sent.group, &sent.course), victims }, free))
    }

    /// Such an edge over frequency, for what it radiates.
    pub fn spectrum(&self, driver: usize, ohms: f64, rise: f64, hertz: &[f64]) -> Option<EdgeSpectrum> {
        let Sent { circuit, course, .. } = self.send(driver, ohms, rise, &[])?;
        // magnetic moment of all current loops along x and y, A·m²
        let mut moment = vec![[0.0_f32; 2]; course.steps];
        for (wire, [there, back]) in circuit.circuit.wires.iter().zip(&course.waves) {
            let area = wire.area.map(|area| (area / wire.z0) as f32);
            for (sum, (there, back)) in moment.iter_mut().zip(there.iter().zip(back)) {
                sum[0] += (there - back) * area[0];
                sum[1] += (there - back) * area[1];
            }
        }
        let (_, node) = self.pads.get(&driver)?;
        Some(EdgeSpectrum::new(course.step, &course.volts[*node], &moment, hertz))
    }

    fn send(&self, driver: usize, ohms: f64, rise: f64, held: &[(usize, f64)]) -> Option<Sent> {
        let (group, node) = *self.pads.get(&driver)?;
        let ohms = ohms.max(LEAST_OHMS);
        let circuit = self.groups[group].ready(rise, Some(driver), held);
        let (charge, path) = circuit.circuit.slowness(ohms);
        let (step, steps) = steps(rise, charge, path);
        let course = circuit.circuit.run(Some(Ramp { node, ohms, rise }), &[], step, steps);
        Some(Sent { group, circuit, course })
    }
    /// What every pad of a group gets.
    fn arrivals(&self, group: usize, course: &Course) -> Vec<Arrival> {
        let pads = self.groups[group].pads.iter();
        pads.filter_map(|(pad, node)| Some(Arrival { pad: *pad, net: self.net_of(*pad)?, volts: course.volts[*node].clone() }))
            .collect()
    }
    /// The net of a pad.
    pub fn net_of(&self, pad: usize) -> Option<NetId> {
        self.nets.get(&pad).copied()
    }

    /// What the other groups get from an edge, for each way in which they may be held.
    fn victims<const WAYS: usize>(&self, sent: &Sent, rise: f64, held: [&[(usize, f64)]; WAYS]) -> [Vec<Arrival>; WAYS] {
        let mut victims = [const { Vec::new() }; WAYS];
        let mut disturbed: Vec<usize> = self.coupled(sent.group).map(|(_, other, _)| other.0).collect();
        disturbed.sort_unstable();
        disturbed.dedup();
        if disturbed.is_empty() {
            return victims;
        }
        let extents: Vec<[Extent; 2]> =
            sent.course.waves.iter().map(|[there, back]| [Extent::of(there), Extent::of(back)]).collect();
        for other in disturbed {
            // whoever holds it does so at its pads, which are there in any case: the waves are the same
            let mut quiet = self.groups[other].ready(rise, None, held[0]);
            let pushes = self.pushes(sent, &extents, other, &quiet);
            let most =
                pushes.iter().flat_map(|push| push.at_a.iter().chain(&push.at_b)).fold(0.0_f32, |most, v| most.max(v.abs()));
            if most <= NOTHING {
                continue;
            }
            for (way, victims) in victims.iter_mut().enumerate() {
                if way > 0 {
                    quiet = self.groups[other].ready(rise, None, held[way]);
                }
                let course = quiet.circuit.run(None, &pushes, sent.course.step, sent.course.steps);
                victims.extend(self.arrivals(other, &course));
            }
        }
        victims
    }

    /// Couplings of a group: its own wire, the other wire, the coupling.
    fn coupled(&self, group: usize) -> impl Iterator<Item = (usize, (usize, usize), &Coupling)> {
        self.couplings.iter().filter_map(move |coupling| match (coupling.one, coupling.other) {
            ((one, wire), other) if one == group => Some((wire, other, coupling)),
            (other, (one, wire)) if one == group => Some((wire, other, coupling)),
            _ => None,
        })
    }

    /// Waves that an edge puts on another group: backward along the coupled length (Lm/Z + Cm·Z)/4T for its own duration, forward
    /// (Cm·Z - Lm/Z)/2 times the slope (Johnson and Graham, High-Speed Digital Design, 5.7; Feller et al. 1965). None if it cannot be
    /// more than `NOTHING`.
    fn pushes(&self, sent: &Sent, extents: &[[Extent; 2]], to: usize, quiet: &Simplified) -> Vec<Push> {
        /// Between a wire of the one circuit and a wire of the other.
        #[derive(Default)]
        struct Together {
            farad: f64,
            henry: f64,
            delay: f64,
        }
        let Sent { group, circuit: active, course } = sent;
        let places = |made: &Simplified| -> BTreeMap<usize, (usize, bool)> {
            let wires = made.made_of.iter().enumerate();
            wires.flat_map(|(now, parts)| parts.iter().map(move |(before, turned)| (*before, (now, *turned)))).collect()
        };
        let (own, others) = (places(active), places(quiet));
        let mut together: BTreeMap<(usize, usize, bool), Together> = BTreeMap::new();
        for (wire, (_, other), coupling) in self.coupled(*group).filter(|(_, other, _)| other.0 == to) {
            let (Some((a, turned_a)), Some((b, turned_b))) = (own.get(&wire), others.get(&other)) else { continue };
            let sum = together.entry((*a, *b, coupling.turned ^ turned_a ^ turned_b)).or_default();
            sum.farad += coupling.farad;
            sum.henry += coupling.henry;
            sum.delay += coupling.delay;
        }
        // both wires, the delay in steps, and the shares that run backward and forward
        let coupled: Vec<(usize, usize, bool, f64, f64, f64)> = together
            .into_iter()
            .map(|((a, b, turned), sum)| {
                let z0 = (active.circuit.wires[a].z0 * quiet.circuit.wires[b].z0).sqrt();
                let (inductive, capacitive) = (sum.henry / z0, sum.farad * z0);
                let backward = (inductive + capacitive) / 4.0 / sum.delay;
                let forward = (capacitive - inductive) / 2.0 / course.step;
                (a, b, turned, sum.delay / course.step, backward, forward)
            })
            .collect();
        let mut most: BTreeMap<usize, f64> = BTreeMap::new();
        for (a, b, _, delay, backward, forward) in &coupled {
            let change = |steps: f64| extents[*a].iter().map(|wave| wave.change(steps)).sum::<f64>();
            *most.entry(*b).or_default() += backward.abs() * change(2.0 * delay) + forward.abs() * change(1.0);
        }
        // a little less, because the sums below are rounded
        if most.values().all(|most| *most < 0.99 * f64::from(NOTHING)) {
            return Vec::new();
        }
        let steps = course.steps;
        let mut pushes: BTreeMap<usize, Push> = BTreeMap::new();
        for (a, b, turned, delay, backward, forward) in coupled {
            let push = pushes.entry(b).or_insert_with(|| Push { wire: b, at_a: vec![0.0; steps], at_b: vec![0.0; steps] });
            let (near, far) = if turned { (&mut push.at_b, &mut push.at_a) } else { (&mut push.at_a, &mut push.at_b) };
            let [there, back] = [0, 1].map(|way| {
                [0.0, 2.0 * delay, delay, delay + 1.0].map(|by| Late {
                    wave: &course.waves[a][way],
                    whole: by.ceil() as usize,
                    part: by.ceil() - by,
                })
            });
            for now in 0..steps {
                let ends = |[first, twice, once, after]: &[Late; 4]| {
                    let near = backward * (first.at(now) - twice.at(now));
                    let far = forward * (once.at(now) - after.at(now));
                    (near as f32, far as f32)
                };
                // what runs back sees the ends the other way round
                let ((near_there, far_there), (far_back, near_back)) = (ends(&there), ends(&back));
                near[now] += near_there + near_back;
                far[now] += far_there + far_back;
            }
        }
        pushes.into_values().collect()
    }
}

/// A wave that arrives so many steps later.
struct Late<'a> {
    wave: &'a [f32],
    whole: usize,
    /// How far on it is towards the next value.
    part: f64,
}

impl Late<'_> {
    fn at(&self, now: usize) -> f64 {
        let Some(index) = now.checked_sub(self.whole) else { return 0.0 };
        let next = self.wave.get(index + 1).or(self.wave.last()).copied().unwrap_or(0.0);
        f64::from(self.wave.get(index).copied().unwrap_or(0.0)) * (1.0 - self.part) + f64::from(next) * self.part
    }
}

/// An output of less is no output.
const LEAST_OHMS: f64 = 0.1;
/// Coupling of less than a thousandth is left out.
const NOTHING: f32 = 1e-3;

impl Group {
    /// The circuit with everything that holds it, except for the pin that drives.
    fn ready(&self, rise: f64, driver: Option<usize>, held: &[(usize, f64)]) -> Simplified {
        let mut circuit = self.circuit.clone();
        for (node, ohms, _) in self.holds.iter().filter(|(.., pad)| Some(*pad) != driver) {
            circuit.add(*node, None, Element::Resistor(*ohms));
        }
        for (pad, node) in &self.pads {
            for (_, ohms) in held.iter().filter(|(holder, _)| holder == pad && Some(*holder) != driver) {
                circuit.add(*node, None, Element::Resistor(ohms.max(LEAST_OHMS)));
            }
        }
        let keep: Vec<usize> = self.pads.iter().map(|(_, node)| *node).collect();
        circuit.simplified(rise, &keep)
    }
}

/// Fine enough for the edge, long enough for the reflections and for the slowest charging.
fn steps(rise: f64, charge: f64, path: f64) -> (f64, usize) {
    const MOST: usize = 4096;
    let fine = rise.max(1e-12) / 32.0;
    let time = 3.0 * rise + 24.0 * path + 8.0 * charge;
    let count = (time / fine).ceil();
    if count <= MOST as f64 { (fine, count.max(64.0) as usize) } else { (time / MOST as f64, MOST) }
}

/// A part of a track as a wire.
fn wire(lines: &Lines, track: usize, stretch: &Stretch, (from_mm, to_mm): (f64, f64), (a, b): (usize, usize)) -> Wire {
    /// Height of the loop where nothing carries the current back.
    const OPEN_MM: f64 = 5.0;
    let length = (to_mm - from_mm) * MM;
    let (from, to) = (lines.copper.along(track, from_mm), lines.copper.along(track, to_mm));
    let height = stretch.plane().map(|plane| plane.distance_mm).or_else(|| {
        let sides = [stretch.left, stretch.right].into_iter().flatten().filter(|side| side.kind == crate::copper::Beside::Area);
        sides.map(|side| side.gap_mm).min_by(f64::total_cmp)
    });
    let height = height.unwrap_or(OPEN_MM) * MM;
    let area = [(to.x - from.x) * MM * height, (to.y - from.y) * MM * height];
    // a section that cannot be solved is a trace like many
    let (z0, delay, ohms) =
        lines.of(track, stretch).map_or((100.0, 6e-9, 1.0), |line| (line.wave.z0, line.wave.delay, line.resistance.value));
    Wire { a, b, z0, delay: delay * length, ohms: ohms * length, area }
}

/// The barrel of a via: its inductance with a return about a millimetre away, its capacitance against the planes it passes
/// (Johnson and Graham, High-Speed Digital Design, eq. 7.6 and 7.10).
pub(crate) fn barrel(copper: &Copper, via: usize, height_mm: f64, a: usize, b: usize) -> Wire {
    /// Usual clearance of planes around a via.
    const CLEARANCE_MM: f64 = 0.2;
    let via = &copper.layout.vias[via];
    let height = height_mm.max(0.01) * MM;
    let henry = MU_0 * height / (2.0 * PI) * ((4.0 * height_mm / via.drill.max(0.05)).max(1.0).ln() + 1.0);
    // 1.41·εr·T·D1/(D2 - D1) pF with inches is 55.5 pF/m
    let farad = 55.5e-12 * 4.4 * height * via.size / (2.0 * CLEARANCE_MM);
    Wire { a, b, z0: (henry / farad).sqrt(), delay: (henry * farad).sqrt(), ohms: 0.0, area: [0.0; 2] }
}

impl Answer {
    /// How a receiver with these thresholds sees an edge between two voltages.
    pub fn crossings(&self, pad: usize, from: f64, to: f64, low: f64, high: f64) -> Option<Crossings> {
        let arrival = self.pads.iter().chain(&self.victims).find(|arrival| arrival.pad == pad)?;
        Some(crossings(&arrival.volts, self.step, |volts| from + (to - from) * volts, low, high))
    }

    /// How a pin of a neighbour that rests at a voltage sees an edge of this swing.
    pub fn disturbance(&self, pad: usize, rests_at: f64, swing: f64, low: f64, high: f64) -> Option<Crossings> {
        let arrival = self.victims.iter().find(|arrival| arrival.pad == pad)?;
        Some(crossings(&arrival.volts, self.step, |volts| rests_at + swing * volts, low, high))
    }
}

fn crossings(volts: &[f32], step: f64, real: impl Fn(f64) -> f64, low: f64, high: f64) -> Crossings {
    let mut seen = Crossings { lowest: f64::INFINITY, highest: f64::NEG_INFINITY, ..Crossings::default() };
    let mut is_high = real(0.0) > f64::midpoint(low, high);
    let mut before = real(0.0);
    for (index, volts) in volts.iter().enumerate() {
        let now = real(f64::from(*volts));
        seen.lowest = seen.lowest.min(now);
        seen.highest = seen.highest.max(now);
        let border = if is_high { low } else { high };
        if (is_high && now < low) || (!is_high && now > high) {
            let part = if now == before { 0.0 } else { ((border - before) / (now - before)).clamp(0.0, 1.0) };
            let time = (index as f64 - 1.0 + part).max(0.0) * step;
            is_high = !is_high;
            seen.first.get_or_insert(time);
            seen.last = Some(time);
            seen.count += 1;
        }
        before = now;
    }
    seen
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests;
