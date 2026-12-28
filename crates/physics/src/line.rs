//! Traces as transmission lines: impedance, delay, coupling, from the cross-section that the board really has at each place.
use crate::copper::{Beside, Company, Copper, Neighbour, Stretch};
use crate::field::{self, Conductor, Dielectric, Section, Solved, Wave};
use crate::matter::{COPPER, MM};
use crate::method::Method;
use crate::stack::Stack;
use crate::value::{Unit, Value};
use kicad::layout::NetId;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// A cross-section of traces on one layer, not bound to a place: also for widths that are only considered. Millimetres.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cut {
    pub layer: usize,
    /// Widths of the traces from left to right, and the gaps between them.
    pub widths: Vec<f64>,
    pub gaps: Vec<f64>,
    /// Layers with a plane, towards the front and towards the back.
    pub above: Option<usize>,
    pub below: Option<usize>,
    /// Gap to a ground area beside the traces on the same layer.
    pub left_ground: Option<f64>,
    pub right_ground: Option<f64>,
    /// One more trace on another layer: that layer, its width, and how far its middle lies to the right of that of the first one.
    pub behind: Option<(usize, f64, f64)>,
}

/// If nothing at all is near that could carry the return current, it is taken to flow this far away. The inductance grows only with
/// the logarithm of the distance.
const NOWHERE_MM: f64 = 5.0;

impl Stack {
    /// The section for the field solver. `None` if a layer does not exist or the traces have no width.
    pub fn section(&self, cut: &Cut) -> Option<Section> {
        let foil = *self.foils.get(cut.layer)?;
        let count = self.foils.len();
        if cut.widths.is_empty() || cut.gaps.len() + 1 != cut.widths.len() || cut.above.is_some_and(|l| l >= cut.layer) {
            return None;
        }
        let below = cut.below.filter(|layer| *layer > cut.layer && *layer < count);
        // heights count up from the plane: towards the front, or towards the back if the only plane is above
        let flipped = below.is_none() && cut.above.is_some();
        let face = |layer: usize| self.foils[layer].depth_mm;
        let has_ground = cut.left_ground.is_some() || cut.right_ground.is_some();
        let nowhere = if has_ground { 0.0 } else { NOWHERE_MM };
        let zero = match (below, cut.above) {
            (Some(plane), _) => face(plane),
            (None, Some(plane)) => face(plane) + self.foils[plane].thickness_mm,
            (None, None) => self.thickness_mm() + nowhere,
        };
        let height = |depth: f64| if flipped { depth - zero } else { zero - depth };
        let bottom = height(if flipped { foil.depth_mm } else { foil.depth_mm + foil.thickness_mm });
        let roof = below.and(cut.above).map(|plane| height(face(plane) + self.foils[plane].thickness_mm));
        let highest = roof.unwrap_or(f64::INFINITY);
        // the resin fills the gaps between the traces of inner layers: a sheet reaches to the next one
        let mut dielectrics: Vec<Dielectric> = Vec::new();
        for (index, sheet) in self.sheets.iter().enumerate() {
            let end = self.sheets.get(index + 1).map_or(sheet.to_mm, |next| next.from_mm);
            let (one, other) = (height(sheet.from_mm), height(end));
            let (low, high) = (one.min(other).max(0.0), one.max(other).min(highest));
            if high > low {
                dielectrics.push(Dielectric { bottom: low, top: high, er: sheet.er, loss: sheet.loss });
            }
        }
        dielectrics.sort_by(|a, b| a.bottom.total_cmp(&b.bottom));
        let has_plane = below.is_some() || cut.above.is_some();
        let trace = |left: f64, right: f64, ground: bool| Conductor {
            left,
            right,
            bottom,
            thickness: foil.thickness_mm,
            slant: 0.0,
            ground,
        };
        let mut conductors = Vec::new();
        let mut at = 0.0;
        for (index, width) in cut.widths.iter().enumerate() {
            conductors.push(trace(at, at + width, false));
            at += width + cut.gaps.get(index).copied().unwrap_or(0.0);
        }
        // three times as wide as what it guards is as good as endless
        if let Some((layer, width, aside)) = cut.behind {
            let foil = *self.foils.get(layer).filter(|_| layer != cut.layer)?;
            let bottom = height(if flipped { foil.depth_mm } else { foil.depth_mm + foil.thickness_mm });
            let left = cut.widths[0] / 2.0 + aside - width / 2.0;
            conductors.push(Conductor { bottom, thickness: foil.thickness_mm, ..trace(left, left + width, false) });
        }
        let ground = |gap: f64| (3.0 * (at + 2.0 * gap)).max(1.0);
        if let Some(gap) = cut.left_ground {
            conductors.push(trace(-gap - ground(gap), -gap, true));
        }
        if let Some(gap) = cut.right_ground {
            conductors.push(trace(at + gap, at + gap + ground(gap), true));
        }
        // the mask is on the trace only if it is outside and looks away from the plane
        let faces_air = if flipped { cut.layer + 1 == count } else { cut.layer == 0 };
        let mask = self.mask.filter(|_| faces_air && roof.is_none()).map(|mask| field::Mask {
            on_board: mask.on_board_mm,
            on_copper: mask.on_copper_mm,
            er: mask.er,
            loss: mask.loss,
        });
        Some(Section { plane: has_plane || !has_ground, roof, dielectrics, mask, conductors, fineness: 0 })
    }

    /// A single trace. `None` if the section makes no sense.
    pub fn line(&self, cut: &Cut) -> Option<Line> {
        let solved = self.section(cut)?.solve()?;
        Some(self.dressed(&solved, 0, cut))
    }

    /// Two traces beside each other.
    pub fn pair(&self, cut: &Cut) -> Option<Pair> {
        let solved = self.section(cut)?.solve()?;
        (solved.crowding.len() == 2).then(|| self.paired(&solved, cut, false))
    }

    /// The width that gives this impedance to a trace, or this difference impedance to a pair with the given gap; between the least
    /// width and 5 mm.
    pub fn width_for(&self, ohms: f64, least_mm: f64, cut: &Cut) -> Option<f64> {
        const MOST_MM: f64 = 5.0;
        let ohms_at = |width: f64| {
            let cut = Cut { widths: vec![width; cut.widths.len()], ..cut.clone() };
            let solved = self.section(&cut)?.solve()?;
            Some(if cut.widths.len() == 2 { 2.0 * solved.odd().z0 } else { solved.line(0).z0 })
        };
        let (mut low, mut high) = (least_mm, MOST_MM);
        // the impedance falls with the width
        if ohms_at(low)? < ohms || ohms_at(high)? > ohms {
            return None;
        }
        for _ in 0..14 {
            let middle = (low * high).sqrt();
            if ohms_at(middle)? > ohms { low = middle } else { high = middle }
        }
        Some((low * high).sqrt())
    }

    /// What the layers' tolerances do to impedances: a trace over a plane goes with about the square root of the height and of the
    /// permittivity; etching adds some 4 %.
    fn doubt(&self) -> f64 {
        (0.5 * self.height_error).hypot(0.45 * self.er_error).hypot(0.04)
    }

    fn dressed(&self, solved: &Solved, index: usize, cut: &Cut) -> Line {
        let wave = solved.line(index);
        let has_plane = cut.above.is_some() || cut.below.is_some();
        let has_return = has_plane || cut.left_ground.is_some() || cut.right_ground.is_some();
        let doubt = if has_return { self.doubt() } else { 0.3 };
        let value =
            |number: f64, unit: Unit, doubt: f64| Value::new(number, unit, Method::FieldSolver).spread(doubt).beyond(!has_return);
        let area = cut.widths[index] * self.foils[cut.layer].thickness_mm * MM * MM;
        Line {
            z0: value(wave.z0, Unit::Ohm, doubt),
            delay: value(wave.delay, Unit::SecondPerMetre, 0.5 * self.er_error),
            capacitance: value(wave.capacitance, Unit::FaradPerMetre, doubt),
            inductance: value(wave.inductance, Unit::HenryPerMetre, doubt),
            resistance: Value::new(COPPER / area, Unit::OhmPerMetre, Method::SheetMesh),
            wave,
            has_return,
        }
    }

    fn paired(&self, solved: &Solved, cut: &Cut, mirrored: bool) -> Pair {
        let (odd, even) = (solved.odd(), solved.even());
        let doubt = if cut.above.is_some() || cut.below.is_some() { self.doubt() } else { 0.1 };
        let ohms = |number: f64| Value::new(number, Unit::Ohm, Method::FieldSolver).spread(doubt);
        let (capacitive, inductive) = if mirrored { solved.coupling(1, 0) } else { solved.coupling(0, 1) };
        Pair {
            odd: ohms(odd.z0),
            even: ohms(even.z0),
            differential: ohms(2.0 * odd.z0),
            common: ohms(even.z0 / 2.0),
            delay: Value::new(odd.delay, Unit::SecondPerMetre, Method::FieldSolver).spread(0.5 * self.er_error),
            capacitive,
            inductive,
            mutual_farad: solved.capacitance[0][1].abs(),
            mutual_henry: solved.inductance[0][1].abs(),
        }
    }
}

/// A trace, per metre.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Line {
    pub z0: Value,
    pub delay: Value,
    pub capacitance: Value,
    pub inductance: Value,
    /// For direct current.
    pub resistance: Value,
    #[serde(skip)]
    pub wave: Wave,
    /// False if there is neither a plane nor an area beside it; the numbers then stand for a return path 5 mm away.
    pub has_return: bool,
}

impl Line {
    /// Decibels per metre.
    pub fn loss(&self, hertz: f64) -> Value {
        /// Root mean square on the side of the glue; common foil has 1 to 3 µm.
        const ROUGH: f64 = 1.5e-6;
        let loss = self.wave.loss(hertz, self.resistance.value, ROUGH);
        Value::new(loss, Unit::DecibelPerMetre, Method::LineLoss).beyond(!(1e6..=1e10).contains(&hertz))
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct Pair {
    pub odd: Value,
    pub even: Value,
    pub differential: Value,
    pub common: Value,
    pub delay: Value,
    /// Mutual over own capacitance and inductance.
    pub capacitive: f64,
    pub inductive: f64,
    /// Per metre.
    pub mutual_farad: f64,
    pub mutual_henry: f64,
}

impl Pair {
    /// Backward crosstalk of a long coupled line, as part of the step on the other one: (Lm/L + Cm/C)/4 (Johnson and Graham, High-Speed
    /// Digital Design, 5.7).
    pub fn backward(&self) -> f64 {
        (self.capacitive + self.inductive) / 4.0
    }

    /// Forward crosstalk, seconds per metre: times the slope of the edge and the length it gives volts.
    pub fn forward(&self) -> f64 {
        (self.capacitive - self.inductive) / 2.0 * self.delay.value
    }
}

/// Lines of a board. Sections that were solved once are kept: a board has few different ones.
#[derive(Debug)]
pub struct Lines<'a> {
    pub copper: &'a Copper<'a>,
    solved: Mutex<BTreeMap<Vec<i64>, Option<Arc<Solved>>>>,
    around: Vec<OnceLock<Vec<Stretch>>>,
}

impl<'a> Lines<'a> {
    pub fn new(copper: &'a Copper<'a>) -> Self {
        Self { copper, solved: Mutex::default(), around: vec![OnceLock::new(); copper.layout.tracks.len()] }
    }

    /// `Copper::around`, worked out once for each track.
    pub fn around(&self, track: usize) -> &[Stretch] {
        self.around[track].get_or_init(|| self.copper.around(track))
    }

    /// How many different sections were solved.
    pub fn sections(&self) -> usize {
        self.solved.lock().map_or(0, |solved| solved.len())
    }

    fn solve(&self, cut: &Cut, rough: bool) -> Option<Arc<Solved>> {
        let key = key(cut, rough);
        let known = self.solved.lock().ok().and_then(|solved| solved.get(&key).cloned());
        known.unwrap_or_else(|| {
            let found = self.solve_quickly(cut, rough);
            if let Ok(mut solved) = self.solved.lock() {
                solved.insert(key, found.clone());
            }
            found
        })
    }

    fn solve_quickly(&self, cut: &Cut, rough: bool) -> Option<Arc<Solved>> {
        let section = self.copper.stack.section(cut)?;
        let fineness = if rough { -2 } else { -1 };
        Section { fineness, ..section }.solve().map(Arc::new)
    }

    /// Solves the sections of these nets at once, on several processors if there are any. Without it they are solved one by one when they are asked
    /// for.
    pub fn prepare(&self, nets: &[NetId]) {
        self.prepare_with(nets, &|_| {});
    }

    /// `prepare`, which tells how much of its work is done, from 0 to 1.
    pub fn prepare_with(&self, nets: &[NetId], progress: &(dyn Fn(f64) + Sync)) {
        /// Of the time, for finding out what lies around the tracks.
        const LOOKING: f64 = 0.2;
        let copper = self.copper;
        let tracks: Vec<usize> = nets.iter().flat_map(|net| &copper.nets[*net].tracks).copied().collect();
        let found: Mutex<BTreeMap<Vec<i64>, Cut>> = Mutex::default();
        shared(tracks.len(), &|index| {
            let track = tracks[index];
            let own = &copper.layout.tracks[track];
            let mut cuts = Vec::new();
            for stretch in self.around(track) {
                cuts.push(self.cut(own.layer, own.width, stretch));
                let sides = [stretch.left, stretch.right].into_iter().flatten().filter_map(|side| side.net);
                // the coupling to supplies is that to ground, and is in the line alone
                let sides = sides.filter(|net| nets.contains(net));
                cuts.extend(sides.filter_map(|side| self.pair_cut(track, stretch, side)).map(|(cut, _)| cut));
            }
            let is_named = |company: &&Company| copper.layout.tracks[company.track].net.is_some_and(|net| nets.contains(&net));
            let company = copper.along_with(track);
            cuts.extend(company.iter().filter(is_named).filter_map(|company| self.behind(track, company)));
            if let Ok(mut found) = found.lock() {
                found.extend(cuts.into_iter().map(|cut| (key(&cut, is_rough(&cut)), cut)));
            }
            if index % 64 == 0 {
                progress(LOOKING * index as f64 / tracks.len() as f64);
            }
        });
        let mut cuts = found.into_inner().unwrap_or_default();
        if let Ok(solved) = self.solved.lock() {
            cuts.retain(|key, _| !solved.contains_key(key));
        }
        let cuts: Vec<(Vec<i64>, Cut)> = cuts.into_iter().collect();
        shared(cuts.len(), &|index| {
            let (key, cut) = &cuts[index];
            let found = self.solve_quickly(cut, is_rough(cut));
            if let Ok(mut solved) = self.solved.lock() {
                solved.insert(key.clone(), found);
            }
            progress(LOOKING + (1.0 - LOOKING) * index as f64 / cuts.len() as f64);
        });
        progress(1.0);
    }

    /// The section of a trace where it has these surroundings.
    pub fn cut(&self, layer: usize, width: f64, around: &Stretch) -> Cut {
        let near = around.plane().map_or(f64::INFINITY, |plane| plane.distance_mm);
        Cut {
            layer,
            widths: vec![width],
            gaps: Vec::new(),
            above: around.above.map(|plane| plane.layer),
            below: around.below.map(|plane| plane.layer),
            left_ground: beside(around.left, near),
            right_ground: beside(around.right, near),
            behind: None,
        }
    }

    /// A track where it has these surroundings (one of the stretches of `Copper::around`).
    pub fn of(&self, track: usize, around: &Stretch) -> Option<Line> {
        let track = &self.copper.layout.tracks[track];
        let cut = self.cut(track.layer, track.width, around);
        let solved = self.solve(&cut, false)?;
        let line = self.copper.stack.dressed(&solved, 0, &cut);
        // a plane that catches only a part of the return current makes the line less certain
        let open = around.plane().map_or(0.0, |plane| 0.5 * (1.0 - plane.cover));
        Some(Line {
            z0: line.z0.spread(open),
            inductance: line.inductance.spread(open),
            capacitance: line.capacitance.spread(open),
            ..line
        })
    }

    /// A track with the one that runs beside it, where the first has these surroundings. `None` if the net is not its neighbour there.
    pub fn pair(&self, track: usize, around: &Stretch, other: NetId) -> Option<Pair> {
        let (cut, mirrored) = self.pair_cut(track, around, other)?;
        let solved = self.solve(&cut, false)?;
        Some(self.copper.stack.paired(&solved, &cut, mirrored))
    }

    /// Mutual capacitance and inductance per metre of a track and the one beside it, within some percent: for crosstalk between many of them.
    pub fn mutual(&self, track: usize, around: &Stretch, other: NetId) -> Option<(f64, f64)> {
        let (cut, _) = self.pair_cut(track, around, other)?;
        let solved = self.solve(&cut, true)?;
        Some((solved.capacitance[0][1].abs(), solved.inductance[0][1].abs()))
    }

    /// The section of a track with one on another layer. `None` if an area lies on the layer of the other one there: that takes the field.
    fn behind(&self, track: usize, company: &Company) -> Option<Cut> {
        let copper = self.copper;
        let (own, other) = (&copper.layout.tracks[track], &copper.layout.tracks[company.track]);
        let middle = f64::midpoint(company.from_mm, company.to_mm);
        let around = self.around(track).iter().find(|stretch| stretch.to_mm > middle)?;
        let at = copper.along(track, middle);
        let layers = copper.raster.layers.len();
        let below = (other.layer + 1..layers).find(|layer| copper.raster.net(*layer, at).is_some());
        let single = self.cut(own.layer, own.width, around);
        let coarse = |gap: Option<f64>| gap.map(|gap| in_steps(gap, 0.4));
        // a third of the mean width is fine enough
        let step = (own.width + other.width) / 6.0;
        let aside = (company.offset_mm.abs() / step).round() * step;
        Some(Cut {
            below,
            left_ground: coarse(single.left_ground),
            right_ground: coarse(single.right_ground),
            behind: Some((other.layer, other.width, aside)),
            ..single
        })
    }

    /// Mutual capacitance and inductance per metre of a track and one on another layer that runs along with it.
    pub fn mutual_behind(&self, track: usize, company: &Company) -> Option<(f64, f64)> {
        let solved = self.solve(&self.behind(track, company)?, true)?;
        Some((solved.capacitance[0][1].abs(), solved.inductance[0][1].abs()))
    }

    /// The section of both, and whether it is seen in a mirror: a pair and its mirror image are solved once.
    fn pair_cut(&self, track: usize, around: &Stretch, other: NetId) -> Option<(Cut, bool)> {
        let copper = self.copper;
        let own = &copper.layout.tracks[track];
        let (neighbour, left, beside) = self.neighbour(track, around, other)?;
        let width = copper.layout.tracks[beside].width;
        // what lies on the far sides changes the coupling little: coarser steps, so that more sections are the same
        let single = self.cut(own.layer, own.width, around);
        let coarse = |gap: Option<f64>| gap.map(|gap| in_steps(gap, 0.4));
        let single = Cut { left_ground: coarse(single.left_ground), right_ground: coarse(single.right_ground), ..single };
        let (widths, left_ground, right_ground) = if left {
            (vec![width, own.width], None, single.right_ground)
        } else {
            (vec![own.width, width], single.left_ground, None)
        };
        let cut = Cut { widths, gaps: vec![rounded(neighbour.gap_mm)], left_ground, right_ground, ..single };
        let mirrored = Cut {
            widths: cut.widths.iter().rev().copied().collect(),
            left_ground: cut.right_ground,
            right_ground: cut.left_ground,
            ..cut.clone()
        };
        Some(if key(&mirrored, false) < key(&cut, false) { (mirrored, true) } else { (cut, false) })
    }

    /// The track of a net that runs beside this one: how it was seen, whether it is on the left, and which it is.
    pub fn neighbour(&self, track: usize, around: &Stretch, other: NetId) -> Option<(Neighbour, bool, usize)> {
        let copper = self.copper;
        let is_other = |side: &Neighbour| side.net == Some(other) && side.kind == Beside::Track;
        let (left, right) = (around.left.filter(is_other), around.right.filter(is_other));
        let neighbour = left.or(right)?;
        let middle = f64::midpoint(around.from_mm, around.to_mm);
        // the one beside the middle, which may be another piece than that at the start
        let there = copper.beside(track, middle, left.is_some()).filter(is_other)?;
        Some((neighbour, left.is_some(), there.track?))
    }
}

/// Does the pieces of a work on several processors if there are any.
fn shared(count: usize, work: &(dyn Fn(usize) + Sync)) {
    const MOST_THREADS: usize = 8;
    let threads = std::thread::available_parallelism().map_or(1, usize::from).min(MOST_THREADS).min(count);
    let next = AtomicUsize::new(0);
    let run = || {
        while let Some(index) = Some(next.fetch_add(1, Ordering::Relaxed)).filter(|index| *index < count) {
            work(index);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..threads {
            // where there are no threads, as in a browser, everything is done here
            let _ = std::thread::Builder::new().spawn_scoped(scope, run);
        }
        run();
    });
}

/// Of sections with two traces only the coupling is wanted when a whole board is prepared.
fn is_rough(cut: &Cut) -> bool {
    cut.widths.len() > 1 || cut.behind.is_some()
}

/// Sections with the same key are the same to a micrometre.
fn key(cut: &Cut, rough: bool) -> Vec<i64> {
    let micro = |mm: Option<f64>| mm.map_or(-1, |mm| (mm * 1000.0).round() as i64);
    let layer = |layer: Option<usize>| layer.map_or(-1, |layer| layer as i64);
    let mut key = vec![
        i64::from(rough),
        cut.layer as i64,
        layer(cut.above),
        layer(cut.below),
        micro(cut.left_ground),
        micro(cut.right_ground),
    ];
    key.extend(cut.widths.iter().chain(&cut.gaps).map(|mm| micro(Some(*mm))));
    if let Some((layer, width, aside)) = cut.behind {
        key.extend([-7, layer as i64, micro(Some(width)), micro(Some(aside))]);
    }
    key
}

/// Gaps change along a trace all the time; steps of 15 % change an impedance by about one percent.
fn rounded(gap_mm: f64) -> f64 {
    in_steps(gap_mm, 0.15)
}

fn in_steps(gap_mm: f64, step: f64) -> f64 {
    ((gap_mm.max(0.02).ln() / step).round() * step).exp()
}

/// Only areas carry a return current, and only near ones matter.
fn beside(side: Option<Neighbour>, plane_mm: f64) -> Option<f64> {
    let side = side.filter(|side| side.kind == Beside::Area && side.net.is_some())?;
    (side.gap_mm < 2.0 * plane_mm).then(|| rounded(side.gap_mm))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::stack::{Foil, Mask, Sheet};

    fn two_layers(thickness: f64, er: f64) -> Stack {
        Stack {
            foils: vec![Foil { thickness_mm: 0.035, depth_mm: 0.0 }, Foil { thickness_mm: 0.035, depth_mm: 0.035 + thickness }],
            sheets: vec![Sheet { from_mm: 0.035, to_mm: 0.035 + thickness, er, loss: 0.02 }],
            mask: Some(Mask { on_board_mm: 0.03, on_copper_mm: 0.015, er: 3.8, loss: 0.02 }),
            height_error: 0.1,
            er_error: 0.05,
            assumed: Vec::new(),
        }
    }

    #[test]
    fn widths_of_the_jlcpcb_calculator() {
        // a user's result for two layers of 1.6 mm and 1 oz: 107 mil for 50 Ω, 83 mil with ground 30 mil beside it
        // (jlcpcb.com/help/answers/detail/331, read 2026-12-28; the page does not say which permittivity the calculator took)
        const MIL: f64 = 0.0254;
        let stack = two_layers(1.5, 4.5);
        let single = Cut { layer: 0, widths: vec![1.0], below: Some(1), ..Cut::default() };
        let width = stack.width_for(50.0, 0.1, &single).unwrap();
        assert!((width / (107.0 * MIL) - 1.0).abs() < 0.05, "{:.1} mil", width / MIL);
        let coplanar = Cut { left_ground: Some(30.0 * MIL), right_ground: Some(30.0 * MIL), ..single };
        let width = stack.width_for(50.0, 0.1, &coplanar).unwrap();
        assert!((width / (83.0 * MIL) - 1.0).abs() < 0.10, "{:.1} mil", width / MIL);
    }

    #[test]
    fn traces_on_two_layers_couple_as_two_wires_over_a_plane() {
        // thin wires at heights h1 and h2, s apart: µ0/4π · ln(((h1 + h2)² + s²) / ((h1 - h2)² + s²)) (Paul, Analysis of Multiconductor Transmission
        // Lines, 5.2)
        let foil = |depth_mm: f64| Foil { thickness_mm: 0.018, depth_mm };
        let sheet = |from_mm: f64, to_mm: f64| Sheet { from_mm, to_mm, er: 4.4, loss: 0.02 };
        let stack = Stack {
            foils: vec![foil(0.0), foil(0.518), foil(0.836)],
            sheets: vec![sheet(0.018, 0.518), sheet(0.536, 0.836)],
            mask: None,
            height_error: 0.1,
            er_error: 0.05,
            assumed: Vec::new(),
        };
        for aside in [0.0, 0.5, 1.5] {
            let cut = Cut { layer: 0, widths: vec![0.1], below: Some(2), behind: Some((1, 0.1, aside)), ..Cut::default() };
            let section = Section { fineness: -2, ..stack.section(&cut).unwrap() };
            let found = section.solve().unwrap().inductance[0][1];
            let (high, low) = (0.827, 0.309);
            let square = |x: f64| x * x;
            let known = 1e-7 * ((square(high + low) + square(aside)) / (square(high - low) + square(aside))).ln();
            assert!((found / known - 1.0).abs() < 0.12, "{aside} mm: {found:.3e} {known:.3e}");
        }
    }

    #[test]
    fn front_and_back_are_the_same() {
        let stack = two_layers(1.0, 4.4);
        let front = stack.line(&Cut { layer: 0, widths: vec![0.3], below: Some(1), ..Cut::default() }).unwrap();
        let back = stack.line(&Cut { layer: 1, widths: vec![0.3], above: Some(0), ..Cut::default() }).unwrap();
        assert!((front.z0.value - back.z0.value).abs() < 1e-6 * front.z0.value);
        // about 6 ns/m on the outside of FR-4
        assert!(front.delay.value > 5.4e-9 && front.delay.value < 6.3e-9);
    }

    #[test]
    fn a_trace_without_any_return_is_uncertain() {
        let stack = two_layers(1.0, 4.4);
        let line = stack.line(&Cut { layer: 0, widths: vec![0.3], ..Cut::default() }).unwrap();
        assert!(!line.has_return && line.z0.outside && line.z0.uncertainty() > 0.3);
        assert!(line.z0.value > 150.0 && line.z0.value < 300.0, "{}", line.z0.value);
    }
}
