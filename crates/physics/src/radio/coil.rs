//! Coils drawn in copper, as the antennas of near-field chips are: inductance, resistance, own capacitance, what metal beside them does, and to which
//! frequency they are tuned with the capacitance of the chip.
use super::course::{Drawn, Spot, straightened, turns};
use super::mesh;
use super::sheets::{Link, Way};
use super::turns::{Piece, crowding, inductance};
use crate::complex::{Complex, ZERO};
use crate::copper::Copper;
use crate::line::Lines;
use crate::matter::{COPPER, EPS_0, MM, MU_0};
use crate::method::Method;
use crate::value::{Unit, Value};
use kicad::layout::{Bounds, NetId, Point, Sheet};
use serde::Serialize;
use std::f64::consts::{PI, TAU};

/// Copper that leads from one pad of a part around in circles to another pad of it.
#[derive(Debug, Clone)]
pub struct Winding {
    /// Indexes into `Layout::pads`.
    pub pads: (usize, usize),
    pub nets: (NetId, NetId),
    /// The part that joins the two nets by its copper.
    pub part: usize,
    pub turns: f64,
    pub way: Vec<Spot>,
}

/// What a coil does at one frequency.
#[derive(Debug, Clone, Serialize)]
pub struct Coil {
    pub hertz: f64,
    pub turns: f64,
    pub length_mm: f64,
    /// Area of all turns together, m².
    pub area: f64,
    /// With the metal around it.
    pub inductance: Value,
    /// As if there were no other copper.
    pub alone: Value,
    pub resistance: Value,
    /// Between its turns and of the traces that lead to it.
    pub capacitance: Value,
    pub quality: Value,
}

impl Winding {
    pub fn length_mm(&self) -> f64 {
        self.way.windows(2).map(|pair| pair[0].at.distance(pair[1].at)).sum()
    }

    /// Sum of the areas of its turns, which is what a field from outside goes through.
    pub fn area(&self) -> f64 {
        // the closing side runs from the last point back to the first one
        let points = self.way.iter().zip(self.way.iter().cycle().skip(1));
        let twice: f64 = points.map(|(a, b)| a.at.x * b.at.y - b.at.x * a.at.y).sum();
        twice.abs() / 2.0 * MM * MM
    }
}

impl Copper<'_> {
    /// Every winding of about one turn or more between two pads of a part.
    pub fn windings(&self) -> Vec<Winding> {
        let layout = self.layout;
        let mut found: Vec<Winding> = Vec::new();
        for (part, _) in layout.parts.iter().enumerate() {
            let pads = layout.parts[part].pad_range();
            let mut nets: Vec<NetId> = layout.pads[pads].iter().filter_map(|pad| pad.net).collect();
            nets.sort_unstable();
            nets.dedup();
            let has_copper = layout.drawings.iter().any(|drawn| drawn.part == Some(part) && matches!(drawn.on, Sheet::Copper(_)));
            let has_shaped_pads = layout.pads_of(part).iter().any(|pad| pad.shapes.iter().any(|shape| shape.points().len() > 40));
            // a plane does not belong to a coil
            if !(2..=3).contains(&nets.len()) || !(has_copper || has_shaped_pads) || nets.iter().any(|net| self.is_plane(*net)) {
                continue;
            }
            found.extend(self.winding(part, &nets));
        }
        found
    }

    fn is_plane(&self, net: NetId) -> bool {
        let area = |area: &usize| self.areas[*area].shape.area();
        self.nets[net].areas.iter().map(area).fold(0.0, f64::max) > 100.0
    }

    fn drawn(&self, part: usize, nets: &[NetId]) -> Drawn<'_> {
        let layout = self.layout;
        let mut drawn = Drawn::default();
        for item in
            layout.drawings.iter().filter(|item| item.part == Some(part) || item.net.is_some_and(|net| nets.contains(&net)))
        {
            if let Sheet::Copper(layer) = item.on {
                drawn.shapes.push((layer, &item.shape));
            }
        }
        for net in nets.iter().map(|net| &self.nets[*net]) {
            // strips of a track are kept as shapes of the layout; those of arcs have many points
            drawn.barrels.extend(net.vias.iter().map(|via| &layout.vias[*via]).map(|via| (via.at, via.from, via.to)));
            for pad in net.pads.iter().map(|pad| &layout.pads[*pad]) {
                for layer in (0..layout.layers.len()).filter(|layer| pad.is_on(*layer)) {
                    drawn.shapes.extend(pad.shapes.iter().map(|shape| (layer, shape)));
                }
                if pad.hole.is_some() {
                    drawn.barrels.push((pad.at, 0, layout.layers.len() - 1));
                }
            }
            drawn.shapes.extend(net.areas.iter().map(|area| (self.areas[*area].layer, &self.areas[*area].shape)));
        }
        drawn
    }

    fn winding(&self, part: usize, nets: &[NetId]) -> Option<Winding> {
        let layout = self.layout;
        let tracks: Vec<_> = nets.iter().flat_map(|net| &self.nets[*net].tracks).map(|track| &layout.tracks[*track]).collect();
        let strips: Vec<_> = tracks.iter().map(|track| (track.layer, track.shape())).collect();
        let mut drawn = self.drawn(part, nets);
        drawn.shapes.extend(strips.iter().map(|(layer, shape)| (*layer, shape)));
        // the two ends at another part if there is one with both, or else at the pads of this one
        let ends = |own: bool| {
            let pads =
                nets.iter().flat_map(|net| &self.nets[*net].pads).filter(move |pad| (layout.pads[**pad].part == part) == own);
            let pads: Vec<usize> = pads.copied().collect();
            let pair = |a: &usize| {
                let one = &layout.pads[*a];
                let other = |b: &&usize| layout.pads[**b].part == one.part && layout.pads[**b].net > one.net;
                pads.iter().find(other).map(|b| (*a, *b))
            };
            pads.iter().find_map(pair)
        };
        let (a, b) = ends(false).or_else(|| ends(true))?;
        let layer = |pad: usize| (0..layout.layers.len()).find(|layer| layout.pads[pad].is_on(*layer));
        let way = drawn.course(layout.layers.len(), (layer(a)?, layout.pads[a].at), (layer(b)?, layout.pads[b].at))?;
        let turns = turns(&way);
        (turns.abs() > 0.8).then_some(Winding {
            pads: (a, b),
            nets: (layout.pads[a].net?, layout.pads[b].net?),
            part,
            turns: turns.abs(),
            way,
        })
    }
}

impl Lines<'_> {
    /// Everything about a winding at a frequency at which it is much shorter than a wave.
    pub fn coil(&self, winding: &Winding, hertz: f64) -> Coil {
        let copper = self.copper;
        let depth = |layer: usize| copper.stack.foils[layer].depth_mm;
        let thickness = |layer: usize| copper.stack.foils[layer].thickness_mm;
        let space = |spot: &Spot| [spot.at.x * MM, spot.at.y * MM, depth(spot.layer) * MM];
        let pairs = || winding.way.windows(2).filter(|pair| space(&pair[0]) != space(&pair[1]));
        let few = straightened(&winding.way, 0.02);
        let pieces: Vec<Piece> = few
            .windows(2)
            .filter(|pair| space(&pair[0]) != space(&pair[1]))
            .map(|pair| {
                let thick = 0.2235 * (pair[1].width_mm + thickness(pair[1].layer)) * MM;
                Piece { from: space(&pair[0]), to: space(&pair[1]), thick }
            })
            .collect();
        let alone = Value::new(inductance(&pieces), Unit::Henry, Method::CoilInductance);
        let direct: f64 = pairs()
            .filter(|pair| pair[0].layer == pair[1].layer)
            .map(|pair| COPPER * pair[0].at.distance(pair[1].at) / (pair[1].width_mm * thickness(pair[1].layer) * MM))
            .sum();
        let crowded = self.crowded(winding, hertz);
        let metal = self.metal(winding, &pieces, hertz);
        let resistance = Value::new(direct * crowded, Unit::Ohm, Method::CoilResistance);
        let (more, less) = metal.map_or((0.0, 0.0), |change| (change.re.max(0.0), change.im / (TAU * hertz)));
        // the closer the metal, the more its mesh and its distance matter
        let lowered =
            Value::new(alone.value + less, Unit::Henry, Method::CoilInductance).spread(0.25 * (less / alone.value).abs());
        let resistance = Value {
            value: resistance.value + more,
            low: resistance.low + more / 2.0,
            high: resistance.high + more * 2.0,
            ..resistance
        };
        let reactance = |henry: f64| TAU * hertz * henry;
        let quality = Value::between(
            reactance(lowered.value) / resistance.value,
            reactance(lowered.low) / resistance.high,
            reactance(lowered.high) / resistance.low,
            Unit::Ratio,
            Method::CoilResistance,
        );
        Coil {
            hertz,
            turns: winding.turns,
            length_mm: winding.length_mm(),
            area: winding.area(),
            inductance: lowered,
            alone,
            resistance,
            capacitance: self.own_capacitance(winding),
            quality,
        }
    }

    /// Resistance over that at direct current, from cuts through the turns at some places.
    fn crowded(&self, winding: &Winding, hertz: f64) -> f64 {
        const CUTS: usize = 6;
        let way = &winding.way;
        let factors: Vec<f64> = (0..CUTS)
            .filter_map(|cut| {
                let index = (way.len() * (2 * cut + 1) / (2 * CUTS)).clamp(1, way.len().checked_sub(2)?);
                let (here, before, after) = (way[index], way[index - 1].at, way[index + 1].at);
                let along = Point::new(after.x - before.x, after.y - before.y);
                let size = along.x.hypot(along.y);
                let aside = |p: Point| ((p.y - here.at.y) * along.x - (p.x - here.at.x) * along.y) / size;
                let ahead = |p: Point| ((p.x - here.at.x) * along.x + (p.y - here.at.y) * along.y) / size;
                // where the way crosses the line across, not farther than a few widths from the last one
                let mut lines: Vec<(f64, f64)> = way
                    .windows(2)
                    .filter(|pair| pair[0].layer == here.layer && pair[1].layer == here.layer)
                    .filter(|pair| (ahead(pair[0].at) < 0.0) != (ahead(pair[1].at) < 0.0))
                    .map(|pair| (aside(pair[1].at) * MM, pair[1].width_mm * MM))
                    .collect();
                lines.sort_by(|a, b| a.0.abs().total_cmp(&b.0.abs()));
                let near = 6.0 * here.width_mm * MM;
                let mut reach = (0.0, 0.0);
                lines.retain(|(at, _)| {
                    let is_near = *at > reach.0 - near && *at < reach.1 + near;
                    if is_near {
                        reach = (at.min(reach.0), at.max(reach.1));
                    }
                    is_near
                });
                crowding(&lines, self.copper.stack.foils[here.layer].thickness_mm * MM, hertz)
            })
            .collect();
        if factors.is_empty() { 1.0 } else { factors.iter().sum::<f64>() / factors.len() as f64 }
    }

    /// Between neighbouring turns, each piece with its share of the voltage, and the traces of the two nets in series.
    fn own_capacitance(&self, winding: &Winding) -> Value {
        const NEAR: f64 = 5.0;
        let way = &winding.way;
        let mut at = 0.0;
        let along: Vec<f64> = way
            .iter()
            .enumerate()
            .map(|(index, spot)| {
                at += index.checked_sub(1).map_or(0.0, |before| way[before].at.distance(spot.at));
                at
            })
            .collect();
        let length = at.max(1e-9);
        let mut farad = 0.0;
        for (i, one) in way.iter().enumerate().skip(1) {
            let step = along[i] - along[i - 1];
            // the nearest other turn on the outer side and on the inner side would each count half; one of them is enough
            let others = way
                .iter()
                .enumerate()
                .skip(i + 1)
                .filter(|(j, other)| other.layer == one.layer && along[*j] - along[i] > 10.0 * one.width_mm);
            let nearest = others.map(|(j, other)| (other.at.distance(one.at), j)).min_by(|a, b| a.0.total_cmp(&b.0));
            let Some((apart, j)) = nearest.filter(|(apart, _)| *apart < NEAR * one.width_mm) else { continue };
            let gap = (apart - f64::midpoint(one.width_mm, way[j].width_mm)).max(0.02);
            let sheet = self.copper.stack.sheets.first().map_or(4.4, |sheet| sheet.er);
            let share = (along[j] - along[i]) / length;
            farad += EPS_0 * (1.0 + sheet) / 2.0 * strips(gap, one.width_mm) * step * MM * share * share;
        }
        let turns = Value::new(farad, Unit::Farad, Method::CoilCapacitance);
        let (one, other) = (self.farad(winding.nets.0), self.farad(winding.nets.1));
        let series = |a: f64, b: f64| if a + b > 0.0 { a * b / (a + b) } else { 0.0 };
        let leads = Value::between(
            series(one.value, other.value),
            series(one.low, other.low),
            series(one.high, other.high),
            Unit::Farad,
            Method::CoilCapacitance,
        );
        turns.plus(leads)
    }

    /// What currents in the areas around do to the impedance of the coil. `None` if there are none near it.
    fn metal(&self, winding: &Winding, pieces: &[Piece], hertz: f64) -> Option<Complex> {
        const MOST_PLATES: usize = 420;
        let copper = self.copper;
        let bounds = winding.way.iter().map(|spot| Bounds { min: spot.at, max: spot.at }).reduce(Bounds::joined)?;
        let size = (bounds.max.x - bounds.min.x).max(bounds.max.y - bounds.min.y);
        let reach = 0.35 * size;
        let own = [winding.nets.0, winding.nets.1];
        let covers = |layer: usize, p: Point| copper.raster.net(layer, p).is_some_and(|net| !own.contains(&net));
        let depths: Vec<f64> = copper.stack.foils.iter().map(|foil| foil.depth_mm).collect();
        let mut pitch = size / 24.0;
        let sheets = loop {
            let lines = |from: f64, to: f64| mesh::Lines::divided(&[from - reach, to + reach], |_| pitch);
            let lines = mesh::Lines { x: lines(bounds.min.x, bounds.max.x), y: lines(bounds.min.y, bounds.max.y) };
            let sheets = mesh::sheets(&lines, &depths, covers, &[], &[], None)?;
            if sheets.plates.len() <= MOST_PLATES {
                break sheets;
            }
            pitch *= 1.0 + 0.5 * (sheets.plates.len() as f64 / MOST_PLATES as f64 - 1.0).clamp(0.1, 1.0);
        };
        if sheets.links.is_empty() {
            return None;
        }
        // flux of one ampere in the coil along each link
        let flux: Vec<f64> = sheets.links.iter().map(|link| along(link, pieces)).collect();
        let omega = TAU * hertz;
        let volts: Vec<Complex> = flux.iter().map(|flux| Complex::new(0.0, -omega * flux)).collect();
        let amps = sheets.currents(hertz, &volts)?;
        let back = flux.iter().zip(&amps).fold(ZERO, |sum, (flux, amps)| sum + *amps * *flux);
        Some(back * Complex::new(0.0, omega))
    }
}

/// Vector potential of the pieces at one ampere, along a link and times its length.
fn along(link: &Link, pieces: &[Piece]) -> f64 {
    let axis = match link.way {
        Way::X => 0,
        Way::Y => 1,
        Way::Down { .. } => 2,
    };
    let [w, h] = link.plate.sides();
    let [x, y, z] = link.plate.middle();
    let points = [-1.0, 0.0, 1.0].into_iter().flat_map(|i| [-1.0, 0.0, 1.0].map(|j| [x + i * w / 3.0, y + j * h / 3.0, z]));
    let mean: f64 = points
        .map(|p| pieces.iter().map(|piece| piece.vector()[axis] / piece.length().max(1e-12) * piece.inverse(p)).sum::<f64>())
        .sum::<f64>()
        / 9.0;
    mean * link.length * MU_0 / (4.0 * PI)
}

/// Capacitance per metre of two equal strips side by side in one plane over the permittivity (Gupta et al., Microstrip Lines and Slotlines, 7.3).
fn strips(gap: f64, width: f64) -> f64 {
    let k = gap / (gap + 2.0 * width);
    let other = (1.0 - k * k).sqrt();
    let mean = |mut a: f64, mut b: f64| {
        for _ in 0..8 {
            (a, b) = (f64::midpoint(a, b), (a * b).sqrt());
        }
        a
    };
    // K(k) = π / (2 agm(1, k'))
    mean(1.0, other) / mean(1.0, k)
}

impl Coil {
    /// The frequency to which it is tuned with this capacitance across it, given with its range.
    pub fn resonance(&self, chip: Value) -> Value {
        let at = |henry: f64, farad: f64| 1.0 / (TAU * (henry * farad).sqrt());
        let (henry, farad) = (self.inductance, chip.plus(self.capacitance));
        let best = at(henry.value, farad.value);
        let up = (at(henry.low, farad.value) - best).hypot(at(henry.value, farad.low) - best);
        let down = (best - at(henry.high, farad.value)).hypot(best - at(henry.value, farad.high));
        Value::between(best, best - down, best + up, Unit::Hertz, henry.method)
    }

    /// Voltage without load in a field of this many amperes per metre straight through it.
    pub fn volts(&self, amps_per_metre: f64) -> Value {
        Value::new(TAU * self.hertz * MU_0 * amps_per_metre * self.area, Unit::Volt, Method::CoilInductance)
    }

    /// What the voltage grows to at a frequency when the coil is tuned with this capacitance, and loaded with this resistance.
    pub fn raised(&self, chip: f64, load: f64, hertz: f64) -> f64 {
        let omega = TAU * hertz;
        let series = Complex::new(self.resistance.value, omega * self.inductance.value);
        let across = Complex::new(1.0 / load, omega * (chip + self.capacitance.value));
        1.0 / (Complex::from(1.0) + series * across).size()
    }
}
