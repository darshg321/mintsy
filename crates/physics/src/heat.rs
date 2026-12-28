//! How warm copper gets from its own current: the measured curves of IPC-2152 for a trace alone on a board, times what the
//! copper around it changes, which the heat equation gives.
use crate::copper::Copper;
use crate::direct::PLATING_MM;
use crate::matter::{COPPER, COPPER_HEAT, COPPER_PER_KELVIN, MM};
use crate::method::Method;
use crate::value::{Unit, Value};
use kicad::layout::Point;
use std::f64::consts::PI;

/// Air and radiation on each side of a board, W/(m²·K). Adam and Brooks used 11 for the curves of IPC-2152.
pub(crate) const AIR: f64 = 11.0;
/// FR-4 along the board and through it, W/(m·K), as measured by Sarvar, Poole and Witting, Journal of Electronic Materials 19
/// (1990) 1345.
pub(crate) const ALONG: f64 = 0.81;
pub(crate) const ACROSS: f64 = 0.29;
/// Copper this far around a trace takes part in its cooling.
const AROUND_MM: f64 = 15.0;

/// What a current heats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Conductor {
    Track(usize),
    Via(usize),
}

/// A trace and the copper around it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trace {
    pub width_mm: f64,
    pub thickness_mm: f64,
    pub length_mm: f64,
    /// On the outside of the board.
    pub outer: bool,
    /// Thickness of the board.
    pub board_mm: f64,
    /// Copper sheets nearby: their distance from the trace, 0 on the same layer, and thickness times the part of the surroundings
    /// they cover.
    pub sheets: [Option<Sheet>; 4],
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sheet {
    pub distance_mm: f64,
    pub copper_mm: f64,
}

impl Trace {
    /// Watts per metre that leave the trace for each kelvin, by the heat equation: the layer of the trace and the layer of the
    /// nearest sheet are two fins that give heat to the air on their side and to each other through the board. Both fins together
    /// have two ways to fall off to the sides, each of which is a fin of its own (Incropera and `DeWitt` 3.6).
    fn cooling(&self, sheets: &[Option<Sheet>]) -> f64 {
        let all = || sheets.iter().flatten();
        let board = self.board_mm * MM;
        let other = all().map(|sheet| sheet.distance_mm).filter(|mm| *mm > 0.0).fold(self.board_mm, f64::min).max(0.01) * MM;
        let copper = |beside: bool| {
            COPPER_HEAT * all().filter(|s| (s.distance_mm == 0.0) == beside).map(|s| s.copper_mm * MM).sum::<f64>()
        };
        // conductance along each fin, in watts per kelvin for a square of it
        let (own, far) = (ALONG * other / 2.0 + copper(true), ALONG * (board - other / 2.0).max(0.0) + copper(false));
        let between = ACROSS / other;
        let (a, b, c) = ((AIR + between) / own, -between / (own * far).sqrt(), (AIR + between) / far);
        let (middle, half) = (f64::midpoint(a, c), ((a - c) / 2.0).hypot(b));
        let width = self.width_mm * MM;
        let mode = |falls: f64| {
            // share of the trace's layer in this way of falling off
            let share = b * b / (b * b + (falls - a).powi(2));
            let widths = falls.sqrt() * width;
            share / falls * (1.0 + (-widths).exp_m1() / widths)
        };
        own * width / (mode(middle - half) + mode(middle + half))
    }

    /// Kelvin above the air for a direct current, or the same effective value of an alternating one.
    pub fn rise(&self, amps: f64) -> Value {
        let alone = self.alone(amps);
        let bare = self.cooling(&[None; 4]);
        let around = self.cooling(&self.sheets);
        let rise = alone * bare / around;
        // the ends of a short trace are kept cool by what it is connected to: fully (Incropera 3.6 with both ends at the
        // temperature of the board), or not at all. The truth is between.
        let along = (COPPER_HEAT * self.width_mm * self.thickness_mm * MM * MM / around).sqrt() / MM;
        let short = 1.0 - 1.0 / (self.length_mm / 2.0 / along).cosh();
        let method = if around > bare || short < 0.98 { Method::BoardHeat } else { Method::TraceHeat };
        let best = Value::new(rise * f64::midpoint(1.0, short), Unit::Kelvin, method);
        let low = best.low * short / f64::midpoint(1.0, short);
        let value = Value { low: best.low.min(low), high: best.high.max(rise * 1.3), ..best };
        value.beyond(!(0.1..=12.8).contains(&self.width_mm) || rise > 110.0)
    }

    /// The curves of IPC-2152 as fitted by Brooks and Adam (2015), table 3-1 and appendix 6. Widths and thicknesses in mil.
    fn alone(&self, amps: f64) -> f64 {
        const MIL_MM: f64 = 0.0254;
        let (width, thickness) = (self.width_mm / MIL_MM, self.thickness_mm / MIL_MM);
        if self.outer {
            return 215.3 * amps.powi(2) * width.powf(-1.15) / thickness;
        }
        let (constant, current, by_width) = match thickness {
            t if t < 0.95 => (125.0, 2.0, -1.10),
            t if t < 2.0 => (200.0, 1.9, -1.10),
            t if t < 3.4 => (300.3, 2.0, -1.15),
            _ => (240.0, 1.9, -1.15),
        };
        constant * amps.powf(current) * width.powf(by_width) * thickness.powf(-1.52)
    }

    /// Amperes for a rise of so many kelvin.
    pub fn capacity(&self, kelvin: f64) -> Value {
        let method = self.rise(1.0).method;
        // the rise grows with every power of the current between 1.9 and 2
        let solve = |pick: fn(&Value) -> f64| {
            let (mut low, mut high) = (0.0, 1.0);
            while pick(&self.rise(high)) < kelvin && high < 1e5 {
                (low, high) = (high, high * 2.0);
            }
            for _ in 0..40 {
                let middle = f64::midpoint(low, high);
                if pick(&self.rise(middle)) < kelvin { low = middle } else { high = middle }
            }
            low
        };
        let amps = solve(|rise| rise.value);
        // hot copper is a higher resistance: a reading at the edge of the range is the other edge of the current
        let value = Value::between(amps, solve(|rise| rise.high), solve(|rise| rise.low), Unit::Ampere, method);
        Value { outside: self.rise(amps).outside, ..value }
    }

    /// The current that melts it within this time. Far above anything a board should carry; a check whether other numbers make sense.
    pub fn fuse(&self, seconds: f64) -> Value {
        // Onderdonk in the units of Adam and Brooks: A in circular mil, melting at 1083 °C from 25 °C
        const PER_SQUARE_MM: f64 = 1973.5;
        let area = self.width_mm * self.thickness_mm * PER_SQUARE_MM;
        let amps = area * (((1083.0 - 25.0) / (234.0 + 25.0) + 1.0_f64).log10() / (33.0 * seconds)).sqrt();
        Value::new(amps, Unit::Ampere, Method::Fusing).beyond(seconds > 1.0)
    }
}

impl Copper<'_> {
    /// A track as something that gets warm: with the copper areas around its middle.
    pub fn warm(&self, track: usize) -> Trace {
        let track_index = track;
        let track = &self.layout.tracks[track];
        let length_mm = track.length();
        let middle = self.along(track_index, length_mm / 2.0);
        let foil = |layer: usize| self.stack.foils.get(layer).map_or(0.035, |foil| foil.thickness_mm);
        let mut sheets = [None; 4];
        let layers = self.raster.layers.len();
        // the nearest layers count most
        let mut order: Vec<usize> = (0..layers).collect();
        order.sort_by_key(|layer| layer.abs_diff(track.layer));
        let mut next = sheets.iter_mut();
        for layer in order {
            let cover = self.cover(layer, middle);
            if cover < 0.05 {
                continue;
            }
            let distance_mm = if layer == track.layer { 0.0 } else { self.stack.distance_mm(layer, track.layer) };
            if let Some(slot) = next.next() {
                *slot = Some(Sheet { distance_mm, copper_mm: foil(layer) * cover });
            }
        }
        let outer = self.stack.is_outer(track.layer);
        let run = self.run(track_index);
        Trace {
            width_mm: track.width,
            thickness_mm: foil(track.layer),
            length_mm: run,
            outer,
            board_mm: self.stack.thickness_mm().max(0.1),
            sheets,
        }
    }

    /// Length of the trace this track belongs to: with its neighbours of about the same width.
    fn run(&self, track: usize) -> f64 {
        let own = &self.layout.tracks[track];
        let Some(net) = own.net else { return own.length() };
        let mut ends = vec![own.start, own.end];
        let mut left: Vec<usize> = self.nets[net].tracks.iter().copied().filter(|other| *other != track).collect();
        let mut length = own.length();
        while let Some(end) = ends.pop() {
            let near = |p: Point| p.distance(end) < 1e-3;
            let next = left.iter().position(|other| {
                let other = &self.layout.tracks[*other];
                other.layer == own.layer && other.width < 1.2 * own.width && (near(other.start) || near(other.end))
            });
            if let Some(next) = next {
                let other = &self.layout.tracks[left.swap_remove(next)];
                length += other.length();
                ends.push(if near(other.start) { other.end } else { other.start });
            }
        }
        length
    }

    /// Part of the surroundings of a point that is covered with copper areas on a layer.
    fn cover(&self, layer: usize, at: Point) -> f64 {
        const STEPS: i32 = 6;
        let (mut found, mut all) = (0, 0);
        for x in -STEPS..=STEPS {
            for y in -STEPS..=STEPS {
                let step = AROUND_MM / f64::from(STEPS);
                all += 1;
                found += i32::from(
                    self.raster.net(layer, Point::new(at.x + f64::from(x) * step, at.y + f64::from(y) * step)).is_some(),
                );
            }
        }
        f64::from(found) / f64::from(all)
    }

    /// Temperature rise of a track or via by a current.
    pub fn rise(&self, conductor: Conductor, amps: f64) -> Value {
        match conductor {
            Conductor::Track(track) => self.warm(track).rise(amps),
            Conductor::Via(via) => self.via_rise(via, amps),
        }
    }

    /// Current for a temperature rise of a track or via.
    pub fn capacity(&self, conductor: Conductor, kelvin: f64) -> Value {
        match conductor {
            Conductor::Track(track) => self.warm(track).capacity(kelvin),
            Conductor::Via(via) => {
                let one = self.via_rise(via, 1.0);
                let amps = |rise: f64| (kelvin / rise).sqrt();
                Value::between(amps(one.value), amps(one.high), amps(one.low), Unit::Ampere, one.method)
            }
        }
    }

    /// The barrel against the board a few millimetres away. The heat goes sideways into the board; what leaves at both ends into
    /// pads and traces makes it cooler still.
    fn via_rise(&self, via: usize, amps: f64) -> Value {
        const FAR: f64 = 20.0;
        let radius = self.layout.vias[via].drill / 2.0 + PLATING_MM;
        let per_metre = COPPER * (1.0 + COPPER_PER_KELVIN * 25.0) / (PI * (2.0 * radius - PLATING_MM) * PLATING_MM * MM * MM);
        let cooling = 2.0 * PI * ALONG / FAR.ln();
        Value::new(amps * amps * per_metre / cooling, Unit::Kelvin, Method::ViaHeat)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trace(width: f64, thickness: f64, outer: bool) -> Trace {
        Trace { width_mm: width, thickness_mm: thickness, length_mm: 1000.0, outer, board_mm: 1.6, sheets: [None; 4] }
    }

    #[track_caller]
    fn near(found: f64, expected: f64, tolerance: f64) {
        assert!((found / expected - 1.0).abs() <= tolerance, "{found:.2} instead of {expected:.2}");
    }

    #[test]
    fn a_trace_alone_as_on_the_curves() {
        // the paper, section 5: a 5 mil trace of 1 oz has a rise of about 25 K at 1 A and of almost 100 K at 2 A
        let narrow = trace(0.127, 0.0343, true);
        near(narrow.rise(1.0).value, 25.0, 0.10);
        near(narrow.rise(2.0).value, 100.0, 0.10);
        assert_eq!(narrow.rise(1.0).method, Method::TraceHeat);
        // inner traces are a little cooler than outer ones, contrary to IPC-2221
        let (inner, outer) = (trace(1.27, 0.0343, false), trace(1.27, 0.0343, true));
        assert!(inner.rise(3.0).value < outer.rise(3.0).value);
    }

    /// Table 5-1 of the same paper: 200 mil of 1 oz with 15 A in a 3D simulation. 94.7 K alone.
    #[test]
    fn planes_cool_as_in_the_simulations_of_adam_and_brooks() {
        let alone = trace(5.08, 0.035, true);
        let with =
            |distance_mm: f64| Trace { sheets: [Some(Sheet { distance_mm, copper_mm: 0.035 }), None, None, None], ..alone };
        let base = alone.rise(15.0).value;
        near(with(1.6).rise(15.0).value / base, 47.9 / 94.7, 0.06);
        near(with(0.254).rise(15.0).value / base, 33.7 / 94.7, 0.06);
        // the range holds the published numbers themselves
        assert!(with(1.6).rise(15.0).holds(47.9) && with(0.254).rise(15.0).holds(33.7) && alone.rise(15.0).holds(94.7));
    }

    #[test]
    fn short_traces_stay_cooler() {
        let six_inches = trace(5.08, 0.035, true);
        let short = |length_mm: f64| Trace { length_mm, ..six_inches }.rise(15.0).value / six_inches.rise(15.0).value;
        near(short(50.8), 81.5 / 94.7, 0.08);
        near(short(25.4), 64.6 / 94.7, 0.08);
    }

    #[test]
    fn capacity_is_the_inverse_of_the_rise() {
        let line = trace(0.5, 0.035, true);
        let amps = line.capacity(10.0);
        near(line.rise(amps.value).value, 10.0, 1e-6);
        assert!(amps.low < amps.value && amps.value < amps.high);
        // well below what melts it
        assert!(line.fuse(1.0).value > 2.0 * amps.value);
    }

    #[test]
    fn melting_agrees_with_the_energy_it_takes() {
        // all heat stays in the copper, 3.45 MJ/(m³·K) (CRC Handbook), and its resistance grows with the temperature:
        // J² t = c / (ρ α) · ln(1 + α ΔT)
        let square = 3.45e6 / (COPPER * COPPER_PER_KELVIN) * (COPPER_PER_KELVIN * 1058.0).ln_1p();
        let area = 0.5e-3 * 0.035e-3;
        near(trace(0.5, 0.035, true).fuse(1.0).value, area * square.sqrt(), 0.03);
        near(trace(0.5, 0.035, true).fuse(0.01).value, area * (square / 0.01).sqrt(), 0.03);
    }
}
