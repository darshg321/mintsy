//! A way as a feed line of a radio: how much of the power arrives. And the capacitance that the copper of a net adds, which pulls a crystal and
//! slows a bus.
use crate::copper::Kind;
use crate::line::Lines;
use crate::matter::{EPS_0, MM};
use crate::method::Method;
use crate::value::{Unit, Value};
use crate::way::Way;
use kicad::layout::{NetId, Shape};
use serde::Serialize;
use std::f64::consts::TAU;

/// Real and imaginary part.
#[derive(Debug, Clone, Copy)]
struct Complex(f64, f64);

impl Complex {
    fn plus(self, other: Self) -> Self {
        Self(self.0 + other.0, self.1 + other.1)
    }

    fn times(self, other: Self) -> Self {
        Self(self.0 * other.0 - self.1 * other.1, self.0 * other.1 + self.1 * other.0)
    }

    fn over(self, other: Self) -> Self {
        let square = other.0 * other.0 + other.1 * other.1;
        self.times(Self(other.0 / square, -other.1 / square))
    }

    fn scaled(self, factor: f64) -> Self {
        Self(self.0 * factor, self.1 * factor)
    }

    fn size(self) -> f64 {
        self.0.hypot(self.1)
    }
}

/// Lines one after the other as a chain matrix (Pozar, Microwave Engineering, table 4.1).
#[derive(Debug, Clone, Copy)]
struct Chain([Complex; 4]);

impl Chain {
    const NOTHING: Self = Self([Complex(1.0, 0.0), Complex(0.0, 0.0), Complex(0.0, 0.0), Complex(1.0, 0.0)]);

    /// A line with an impedance, a delay in seconds and a loss in nepers.
    fn line(self, z0: f64, delay: f64, loss: f64, hertz: f64) -> Self {
        let (sin, cos) = (TAU * hertz * delay).sin_cos();
        let cosh = Complex(loss.cosh() * cos, loss.sinh() * sin);
        let sinh = Complex(loss.sinh() * cos, loss.cosh() * sin);
        let [a, b, c, d] = self.0;
        let (over, under) = (sinh.scaled(z0), sinh.scaled(1.0 / z0));
        Self([
            a.times(cosh).plus(b.times(under)),
            a.times(over).plus(b.times(cosh)),
            c.times(cosh).plus(d.times(under)),
            c.times(over).plus(d.times(cosh)),
        ])
    }

    /// Reflection at the source and transmission to the load, as amplitudes.
    fn between(self, source: f64, load: f64) -> (f64, f64) {
        let [a, b, c, d] = self.0;
        let (over, under) = (a.scaled(load).plus(b), c.scaled(load).plus(d));
        let sum = over.plus(under.scaled(source));
        let reflected = over.plus(under.scaled(-source)).over(sum).size();
        (reflected, 2.0 * (source * load).sqrt() / sum.size())
    }
}

/// What a feed line does to the power that is sent into it.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Match {
    pub hertz: f64,
    /// How far below the sent wave the reflected one is, dB; large is good.
    pub return_loss: Value,
    /// What is lost on the way by reflection and by the line itself, dB.
    pub loss: Value,
}

impl Lines<'_> {
    /// The way between a source and a load with these impedances. Parts in the way (matching networks) are not in it.
    pub fn matching(&self, way: &Way, source: f64, load: f64, hertz: f64) -> Match {
        const NEPERS_PER_DECIBEL: f64 = 0.115_129_25;
        let at = |pick: fn(&Value) -> f64| {
            let chain = way.parts.iter().fold(Chain::NOTHING, |chain, part| {
                let line = match (part.kind, part.around) {
                    (Kind::Track(track), Some(around)) => self.of(track, &around),
                    _ => None,
                };
                let loss =
                    line.map_or(0.0, |line| line.loss(hertz).value * (part.to_mm - part.from_mm) * MM * NEPERS_PER_DECIBEL);
                chain.line(pick(&part.z0), part.delay.value, loss, hertz)
            });
            chain.between(source, load)
        };
        let results = [at(|z0| z0.value), at(|z0| z0.low), at(|z0| z0.high)];
        let decibels = |amplitude: f64| -20.0 * amplitude.max(1e-4).log10();
        let value = |pick: fn(&(f64, f64)) -> f64| {
            let [best, one, other] = results.map(|result| decibels(pick(&result)));
            Value::between(best, one.min(other), one.max(other), Unit::Decibel, Method::FieldSolver)
        };
        Match { hertz, return_loss: value(|result| result.0), loss: value(|result| result.1) }
    }

    /// Capacitance of the copper of a net against everything around it: traces, vias, pads and areas.
    pub fn farad(&self, net: NetId) -> Value {
        const ER: f64 = 4.4;
        let copper = self.copper;
        let nothing = Value::new(0.0, Unit::Farad, Method::FieldSolver);
        let mut sum = nothing;
        for track in &copper.nets[net].tracks {
            for stretch in copper.around(*track) {
                if let Some(line) = self.of(*track, &stretch) {
                    sum = sum.plus(line.capacitance.times(stretch.length_mm() * MM, Unit::Farad));
                }
            }
        }
        // plates over the nearest other copper, with the fringe of a strip of half their width on each side
        let plate = |layer: usize, shape: &Shape| {
            let at = shape.points().first()?;
            let layers = (0..copper.raster.layers.len()).filter(|other| *other != layer);
            let under = layers.filter(|other| copper.raster.net(*other, *at).is_some_and(|other| other != net));
            let distance = under.map(|other| copper.stack.distance_mm(layer, other)).min_by(f64::total_cmp)?;
            let side = shape.area().sqrt() + distance;
            Some(EPS_0 * ER * side * side / distance * MM)
        };
        let pads = copper.nets[net].pads.iter().map(|pad| &copper.layout.pads[*pad]);
        let on_pads = pads.flat_map(|pad| {
            let layers = (0..copper.raster.layers.len()).filter(|layer| pad.is_on(*layer));
            layers.flat_map(|layer| pad.shapes.iter().filter_map(move |shape| plate(layer, shape))).collect::<Vec<_>>()
        });
        let areas =
            copper.nets[net].areas.iter().map(|area| &copper.areas[*area]).filter_map(|area| plate(area.layer, &area.shape));
        let plates: f64 = on_pads.chain(areas).sum();
        let vias = copper.nets[net].vias.iter().map(|via| &copper.layout.vias[*via]);
        // see `wiring::barrel`
        let barrels: f64 = vias.map(|via| 55.5e-12 * ER * copper.barrel_mm(via.from, via.to) * MM * via.size / 0.4).sum();
        sum.plus(Value::new(plates + barrels, Unit::Farad, Method::ViaLine))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quarter_wave_joins_two_impedances() {
        // 70.7 Ω for a quarter of a wave between 50 and 100 Ω (Pozar, 2.5)
        let hertz = 2.45e9;
        let quarter = Chain::NOTHING.line(f64::sqrt(5000.0), 0.25 / hertz, 0.0, hertz);
        let (reflected, sent) = quarter.between(50.0, 100.0);
        assert!(reflected < 1e-9 && (sent - 1.0).abs() < 1e-9);
        // without it a third is reflected, 9.54 dB down
        let (reflected, sent) = Chain::NOTHING.between(50.0, 100.0);
        assert!((reflected - 1.0 / 3.0).abs() < 1e-12 && (sent * sent - 8.0 / 9.0).abs() < 1e-12);
        // two halves are a whole, and a loss is a loss
        let halves = Chain::NOTHING.line(75.0, 0.1e-9, 0.05, hertz).line(75.0, 0.1e-9, 0.05, hertz).between(50.0, 50.0);
        let whole = Chain::NOTHING.line(75.0, 0.2e-9, 0.1, hertz).between(50.0, 50.0);
        assert!((halves.0 - whole.0).abs() < 1e-12 && (halves.1 - whole.1).abs() < 1e-12 && whole.1 < 0.92);
    }
}
