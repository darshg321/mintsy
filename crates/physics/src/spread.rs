//! From the thermal pad of a part through the board into the air: the heat equation around the pad, with the copper that is there.
use crate::copper::Copper;
use crate::dense::Matrix;
use crate::direct::PLATING_MM;
use crate::heat::{ACROSS, AIR, ALONG};
use crate::matter::{COPPER_HEAT, MM};
use crate::method::Method;
use crate::value::{Unit, Value};
use kicad::layout::{Bounds, Point, Shape};
use std::f64::consts::{PI, TAU};

/// Two layers of rings around a source: the one it sits on, and the rest of the board below it.
struct Rings {
    /// Radii between the rings, metres; the first one is the edge of the source.
    edges: Vec<f64>,
    /// Watts per kelvin of a square of each layer, for each ring.
    top: Vec<f64>,
    rest: Vec<f64>,
    /// Part of each ring that is board.
    inside: Vec<f64>,
    /// W/(m²·K) between both layers, and under the source.
    between: f64,
    under: f64,
}

impl Rings {
    /// Kelvin at the source for one watt.
    fn solve(&self) -> Option<f64> {
        let rings = self.edges.len() - 1;
        // node 0 and 1: under the source, top and rest; then two for each ring
        let size = 2 * (rings + 1);
        let mut matrix = Matrix::new(size);
        let mut link = |a: usize, b: Option<usize>, conductance: f64| {
            matrix.row_mut(a)[a] += conductance;
            if let Some(b) = b {
                matrix.row_mut(b)[b] += conductance;
                matrix.row_mut(a)[b] -= conductance;
                matrix.row_mut(b)[a] -= conductance;
            }
        };
        let disc = PI * self.edges[0].powi(2);
        // the part itself covers the source: only the other side of the board gives heat to the air there
        link(1, None, AIR * disc);
        link(0, Some(1), self.under * disc);
        let middle = |ring: usize| (self.edges[ring] * self.edges[ring + 1]).sqrt();
        for ring in 0..rings {
            let (top, rest) = (2 * ring + 2, 2 * ring + 3);
            let area = PI * (self.edges[ring + 1].powi(2) - self.edges[ring].powi(2)) * self.inside[ring];
            link(top, None, AIR * area);
            link(rest, None, AIR * area);
            link(top, Some(rest), self.between * area);
            for (own, layer) in [(top, &self.top), (rest, &self.rest)] {
                // through a ring: 2πK/ln(r2/r1), half of it on each side of a border
                let half = |ring: usize, from: f64, to: f64| (to / from).ln() / (TAU * layer[ring] * self.inside[ring].max(1e-3));
                let ohms = if ring == 0 {
                    half(0, self.edges[0], middle(0))
                } else {
                    half(ring - 1, middle(ring - 1), self.edges[ring]) + half(ring, self.edges[ring], middle(ring))
                };
                link(own, Some(own - 2), 1.0 / ohms.max(1e-9));
            }
        }
        let mut side = vec![vec![0.0; size]];
        side[0][0] = 1.0;
        matrix.solve(&mut side)?;
        Some(side[0][0])
    }
}

impl Copper<'_> {
    /// Kelvin per watt from a pad (or several, the thermal pad in parts) to still air, through the board alone. The part's own resistance from
    /// the die to the pad comes on top of it. `None` for pads without copper.
    pub fn pad_to_air(&self, pads: &[usize]) -> Option<Value> {
        const RINGS: usize = 40;
        const AROUND: usize = 32;
        let layout = self.layout;
        let first = layout.pads.get(*pads.first()?)?;
        let area: f64 = pads.iter().filter_map(|pad| layout.pads.get(*pad)).flat_map(|pad| &pad.shapes).map(Shape::area).sum();
        let layers = self.raster.layers.len();
        let own = (0..layers).find(|layer| first.is_on(*layer)).filter(|_| area > 0.0)?;
        let bounds = pads.iter().filter_map(|pad| layout.pads.get(*pad)?.bounds()).reduce(Bounds::joined)?;
        let at = Point::new(f64::midpoint(bounds.min.x, bounds.max.x), f64::midpoint(bounds.min.y, bounds.max.y));
        let edge = layout.outline.first().map(|points| Shape::polygon(points.clone(), 0.0));
        let radius = (area / PI).sqrt();
        // as far as the farthest corner of the board
        let far = edge
            .as_ref()
            .map_or(50.0, |edge| edge.points().iter().map(|corner| corner.distance(at)).fold(radius * 2.0, f64::max));
        let growth = (far / radius).powf(1.0 / RINGS as f64);
        let edges: Vec<f64> = (0..=RINGS).map(|ring| radius * growth.powi(ring as i32)).collect();
        let foil = |layer: usize| self.stack.foils.get(layer).map_or(0.035, |foil| foil.thickness_mm) * MM;
        let board = self.stack.thickness_mm().max(0.1);
        let (mut top, mut rest, mut inside) = (Vec::new(), Vec::new(), Vec::new());
        for ring in 0..RINGS {
            let distance = f64::midpoint(edges[ring], edges[ring + 1]);
            let points = (0..AROUND).map(|step| {
                let (sin, cos) = (TAU * step as f64 / AROUND as f64).sin_cos();
                Point::new(at.x + distance * cos, at.y + distance * sin)
            });
            let on_board: Vec<Point> = points.filter(|p| edge.as_ref().is_none_or(|edge| edge.covers(*p))).collect();
            let count = on_board.len().max(1) as f64;
            let copper = |layer: usize| {
                // on its own layer only copper of the same net is joined to the pad; elsewhere any copper spreads heat
                let is_there = |p: &&Point| self.raster.net(layer, **p).is_some_and(|net| layer != own || first.net == Some(net));
                on_board.iter().filter(is_there).count() as f64 / count * COPPER_HEAT * foil(layer)
            };
            let half = ALONG * board * MM / 2.0;
            top.push(half + copper(own));
            rest.push(half + (0..layers).filter(|layer| *layer != own).map(copper).sum::<f64>());
            inside.push(on_board.len() as f64 / AROUND as f64);
        }
        let next =
            (0..layers).filter(|layer| *layer != own).map(|layer| self.stack.distance_mm(own, layer)).fold(board, f64::min);
        let between = ACROSS / (next.max(0.02) * MM);
        // vias in the pad: tubes of copper through the board
        let vias = first.net.map_or(0.0, |net| {
            let in_pad = self.nets[net].vias.iter().map(|via| &layout.vias[*via]);
            let holes =
                in_pad.filter(|via| pads.iter().any(|pad| layout.pads[*pad].shapes.iter().any(|shape| shape.covers(via.at))));
            holes.map(|via| COPPER_HEAT * PI * (via.drill + PLATING_MM) * PLATING_MM * MM * MM / (next.max(0.02) * MM)).sum()
        });
        let under = between + vias / (area * MM * MM);
        let kelvin = Rings { edges: edges.iter().map(|mm| mm * MM).collect(), top, rest, inside, between, under }.solve()?;
        Some(Value::new(kelvin, Unit::KelvinPerWatt, Method::PadHeat))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn rings(outer: f64, sheet: f64, under: f64) -> Rings {
        const COUNT: usize = 60;
        let inner = 3e-3_f64;
        let edges = (0..=COUNT).map(|ring| inner * (outer / inner).powf(ring as f64 / COUNT as f64)).collect();
        Rings {
            edges,
            top: vec![sheet / 2.0; COUNT],
            rest: vec![sheet / 2.0; COUNT],
            inside: vec![1.0; COUNT],
            between: 1e6,
            under,
        }
    }

    #[test]
    fn a_disc_on_an_endless_sheet() {
        // two foils of 1 oz with 1.6 mm of FR-4, both layers as one: K₀(x)/(2πK·x·K₁(x)) with x = r√(2h/K) is 14.82 K/W for a source of 3 mm radius
        // (Incropera and DeWitt, 3.6.4, an annular fin without an end)
        let sheet = 2.0 * COPPER_HEAT * 35e-6 + ALONG * 1.6e-3;
        let found = rings(0.4, sheet, 1e6).solve().unwrap();
        assert!((found / 14.82 - 1.0).abs() < 0.02, "{found}");
    }

    #[test]
    fn a_small_board_full_of_copper_is_one_temperature() {
        // 1/(h·A) of both sides: about 1000 °C·cm²/W for a side, the rule of thumb of TI's AN-2020 (SNVA419)
        let found = rings(0.02, 10.0, 1e6).solve().unwrap();
        let area = 2.0 * PI * 0.02_f64.powi(2) - PI * 3e-3_f64.powi(2);
        assert!((found * AIR * area - 1.0).abs() < 0.03, "{found}");
    }
}
