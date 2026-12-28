//! What a wire radiates by itself and by driving the cables of the board.
use crate::{Circuit, Signals, figures};
use board::{Air, Field, PinId, Rate, Source};
use kicad::layout::{Layout, NetId};
use physics::line::Lines;
use physics::radiate::{self, Antenna};
use physics::{Value, radiate::Traffic};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::f64::consts::SQRT_2;

const METRES: f64 = 3.0;
/// Speed of light, m/s.
const LIGHT: f64 = 299_792_458.0;
/// The measuring receiver charges its needle with 1 ms and lets it sink with 550 ms (CISPR 16-1-1, quasi-peak, bands C and D), so that a
/// clock that runs a hundredth of the time still shows most of its strength.
const LINGERS: f64 = 550.0;
/// Duty cycles differ from a half by about this much, which is what makes the even harmonics.
const SKEW: f64 = 0.05;
/// Shares differ little between traces that are alike to this many decimals of a millimetre.
const ALIKE: f64 = 10.0;

/// How the board as a whole radiates.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Emitter {
    cable_m: f64,
    board_m2: f64,
    /// For each net the part of its voltage that drives the cables.
    shares: BTreeMap<NetId, f64>,
    /// Loop of each net with its return path, m²: length times distance to the plane, all of it in one direction at the most.
    loops: BTreeMap<NetId, f64>,
}

/// Distance of the return path where there is no plane, millimetres.
const OPEN_MM: f64 = 5.0;

impl Emitter {
    #[cfg(test)]
    pub(crate) fn sample([cable_m, board_m2, share]: [f64; 3]) -> Self {
        Self { cable_m, board_m2, shares: BTreeMap::from([(1, share)]), loops: BTreeMap::new() }
    }
    pub(crate) fn new(circuit: &Circuit, layout: &Layout, lines: &Lines, nets: &[NetId]) -> Self {
        let bounds = layout.bounds().map_or([0.0; 2], |b| [b.max.x - b.min.x, b.max.y - b.min.y]);
        let on_board = |part: &&board::PartSpec| part.external && !part.pulled_out;
        let cable_m = circuit.spec.parts.iter().filter(on_board).map(figures::cable_metres).fold(0.0, f64::max);
        let mut emitter = Self { cable_m, board_m2: bounds[0] * bounds[1] * 1e-6, ..Self::default() };
        for (index, track) in layout.tracks.iter().enumerate() {
            let Some(net) = track.net.filter(|net| nets.contains(net)) else { continue };
            let around = lines.copper.around(index);
            let part = around.iter().map(|s| s.length_mm() * s.plane().map_or(OPEN_MM, |plane| plane.distance_mm));
            *emitter.loops.entry(net).or_default() += part.sum::<f64>() * 1e-6;
        }
        let plane = bounds[0].min(bounds[1]);
        let mut known: BTreeMap<(u32, u32), Option<f64>> = BTreeMap::new();
        for net in nets.iter().filter(|_| cable_m > 0.0 && plane > 0.0) {
            // the longest piece stands for the net
            let tracks = layout.tracks.iter().enumerate().filter(|(_, track)| track.net == Some(*net));
            let Some((index, track)) = tracks.max_by(|a, b| a.1.length().total_cmp(&b.1.length())) else { continue };
            let around = lines.copper.around(index);
            let height = around.iter().filter_map(|stretch| stretch.plane()).map(|plane| plane.distance_mm);
            let height = height.reduce(f64::min).unwrap_or(plane / 10.0);
            let round = |mm: f64| (mm * ALIKE).ceil().max(1.0) as u32;
            let share = known.entry((round(track.width), round(height))).or_insert_with_key(|(width, height)| {
                radiate::imbalance(f64::from(*width) / ALIKE, f64::from(*height) / ALIKE, plane)
            });
            emitter.shares.extend(share.map(|share| (*net, share)));
        }
        emitter
    }
}

/// Where in the band around a frequency the strongest line of this traffic is. A clock has lines at its multiples only, and the strong ones
/// at the odd ones; edges without order have some everywhere.
fn line_near(rate: Rate, hertz: f64, band: f64) -> Option<f64> {
    let Rate::Clock { hertz: clock, .. } = rate else { return Some(hertz) };
    let inside = |line: &f64| *line > 0.0 && line / hertz < band && hertz / line < band;
    let odd = (((hertz / clock - 1.0) / 2.0).round().max(0.0) * 2.0 + 1.0) * clock;
    let any = (hertz / clock).round() * clock;
    [odd, any].into_iter().find(inside)
}

impl Signals {
    /// The part of an outside field that ends up between the two ends of a wire: through the loop that it makes with its return path, and
    /// through the cables, whose current the wire shares as it does when it radiates.
    pub(crate) fn pick_up(&self, pin: PinId, air: Air) -> Option<f64> {
        let pad = *self.places.pads(pin).iter().find(|pad| self.wiring.has(**pad))?;
        let net = self.wiring.answer(pad, 50.0, figures::USUAL_RISE, &[])?.pads.iter().find(|own| own.pad == pad)?.net;
        let area = self.emitter.loops.get(&net).copied().unwrap_or(0.0);
        let loops = radiate::received(air.volts_per_metre, air.hertz, area).value;
        let share = self.emitter.shares.get(&net).copied();
        // a cable shorter than half a wave collects field times half of its length (Balanis, Antenna Theory, short dipole)
        let reach = self.emitter.cable_m.min(LIGHT / air.hertz / 2.0) / 2.0;
        Some(SQRT_2 * (loops + share.unwrap_or(0.0) * reach * air.volts_per_metre))
    }
    pub(crate) fn field(&self, source: &Source, swing: f64, rate: Rate, hertz: &[f64]) -> Option<Vec<Field>> {
        let pad = *self.places.pads(source.pin).iter().find(|pad| self.wiring.has(**pad))?;
        let answer = self.wiring.answer(pad, source.ohms, self.rise_of(source), &[])?;
        let edge = answer.spectrum(pad, hertz);
        let (traffic, lingers) = match rate {
            Rate::Clock { hertz, share } => (Traffic::Clock { hertz, skew: SKEW }, share * LINGERS / (1.0 + share * LINGERS)),
            Rate::Data { edges } => (Traffic::Data { edges }, 1.0),
        };
        let less = 20.0 * lingers.max(1e-6).log10();
        let share =
            answer.pads.iter().find(|arrival| arrival.pad == pad).and_then(|own| self.emitter.shares.get(&own.net)).copied();
        let antenna = Antenna { cable_m: self.emitter.cable_m, board_m2: self.emitter.board_m2 };
        // half of the way to the next frequency, as a factor
        let band = if let [one, other, ..] = hertz { (other / one).sqrt() } else { 1.1 };
        let at = |hertz: &f64| {
            let Some(hertz) = line_near(rate, *hertz, band) else { return [-100.0; 3] };
            let hertz = &hertz;
            let traces = radiate::traces(&edge, swing, traffic, *hertz, METRES);
            let cable = share.map(|share| radiate::cable(&edge, swing, traffic, share, antenna, *hertz, METRES));
            let all: Vec<Value> = [Some(traces), cable].into_iter().flatten().collect();
            radiate::together(&all).map_or([-100.0; 3], |sum| [sum.low + less, sum.value + less, sum.high + less])
        };
        Some(hertz.iter().map(at).collect())
    }
}
