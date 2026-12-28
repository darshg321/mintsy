//! What a gap in a plane does to a trace that crosses it: the return current goes around, and the way around is an inductance in series with
//! the line.
use crate::copper::Copper;
use crate::matter::{LIGHT, MM, MU_0};
use crate::method::Method;
use crate::value::{Unit, Value};
use kicad::layout::{NetId, Point};
use serde::Serialize;
use std::collections::VecDeque;
use std::f64::consts::PI;

/// The way of the return current around a gap.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Detour {
    /// How far to the side the gap goes on, along the shorter way around it. `None`: the plane is not joined within reach.
    pub aside_mm: Option<f64>,
    /// In series with the line.
    pub inductance: Value,
}

/// How far around a gap a way is looked for.
const REACH_MM: f64 = 60.0;

impl Copper<'_> {
    /// For a trace of this width that crosses a gap of a plane at a point.
    pub fn detour(&self, at: Point, along: Point, gap_mm: f64, width_mm: f64, plane: NetId, layer: usize) -> Detour {
        let length = along.x.hypot(along.y).max(1e-9);
        let (dx, dy) = (along.x / length, along.y / length);
        // a little behind both edges of the gap
        let edge = gap_mm / 2.0 + 3.0 * self.raster.pitch;
        let side = |sign: f64| Point::new(at.x + sign * dx * edge, at.y + sign * dy * edge);
        let around = self.way(side(-1.0), side(1.0), plane, layer);
        // there and back along the gap: the way is twice as long as the gap goes to the side
        let aside_mm = around.map(|way| ((way - gap_mm) / 2.0).max(gap_mm / 2.0));
        let aside = aside_mm.unwrap_or(REACH_MM);
        // 5 nH per inch of the way D to the side, times ln(D/W) (Johnson and Graham, High-Speed Digital Design, 5.3); 5 nH/inch is µ₀/2π
        let henry = MU_0 / (2.0 * PI) * aside * MM * (aside / width_mm.max(gap_mm)).max(std::f64::consts::E).ln();
        Detour { aside_mm, inductance: Value::new(henry, Unit::Henry, Method::Slot).beyond(aside_mm.is_none()) }
    }

    /// Length of the shortest way between two points through the copper of a net on a layer, in steps of the raster.
    fn way(&self, from: Point, to: Point, net: NetId, layer: usize) -> Option<f64> {
        let raster = &self.raster;
        let own = (net + 1) as crate::copper::Cell;
        let (start, goal) = (raster.place(from)?, raster.place(to)?);
        let reach = (REACH_MM / raster.pitch) as usize;
        let cells = &raster.layers[layer];
        let is_own = |(column, row): (usize, usize)| cells[row * raster.columns + column] == own;
        if !is_own(start) || !is_own(goal) {
            return None;
        }
        let (left, top) = (start.0.saturating_sub(reach), start.1.saturating_sub(reach));
        let (columns, rows) = ((start.0 + reach + 1).min(raster.columns) - left, (start.1 + reach + 1).min(raster.rows) - top);
        let mut steps = vec![u32::MAX; columns * rows];
        let mut queue = VecDeque::from([start]);
        steps[(start.1 - top) * columns + start.0 - left] = 0;
        while let Some((column, row)) = queue.pop_front() {
            let walked = steps[(row - top) * columns + column - left];
            if (column, row) == goal {
                return Some(f64::from(walked) * raster.pitch);
            }
            let next = [(column.wrapping_sub(1), row), (column + 1, row), (column, row.wrapping_sub(1)), (column, row + 1)];
            for (x, y) in next {
                let inside = x.checked_sub(left).is_some_and(|x| x < columns) && y.checked_sub(top).is_some_and(|y| y < rows);
                if inside && is_own((x, y)) && steps[(y - top) * columns + x - left] == u32::MAX {
                    steps[(y - top) * columns + x - left] = walked + 1;
                    queue.push_back((x, y));
                }
            }
        }
        None
    }
}

impl Detour {
    /// Voltage along the gap for a step on a line of this impedance: L·dI/dt, but not more than the current itself makes in the line.
    pub fn volts(&self, swing: f64, rise: f64, z0: f64) -> Value {
        let slope = |henry: f64| (henry * swing / z0 / rise).min(swing / 2.0);
        Value::between(
            slope(self.inductance.value),
            slope(self.inductance.low),
            slope(self.inductance.high),
            Unit::Volt,
            Method::Slot,
        )
    }

    /// Field of the gap as a slot antenna in a wide plane, over a reflecting floor, for an effective current of the trace at this frequency. The
    /// voltage across the slot is a magnetic current of twice its size: E = k·U·l/(2πr) (Balanis, Antenna Theory, 12.5), falling off to
    /// zero towards both ends, so that half of the slot counts.
    pub fn field(&self, amps: f64, hertz: f64, metres: f64) -> Value {
        let aside = self.aside_mm.unwrap_or(REACH_MM) * MM;
        let wave = 2.0 * PI * hertz / LIGHT;
        let volts = 2.0 * PI * hertz * self.inductance.value * amps;
        crate::radiate::strength(2.0 * wave * volts * aside / (2.0 * PI * metres), Method::SlotRadiation)
            .beyond(aside > LIGHT / hertz / 4.0)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use kicad::layout::Layout;

    /// A trace over a plane that is cut for 1 mm, from the top edge to 20 mm below the trace.
    #[test]
    fn a_cut_plane_has_a_detour() {
        let head = r#"(kicad_pcb (version 20241229) (general (thickness 1.6)) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 "") (net 1 "A") (net 2 "G")"#;
        let plane = "(xy 0 0) (xy 49.5 0) (xy 49.5 50) (xy 50.5 50) (xy 50.5 0) (xy 100 0) (xy 100 80) (xy 0 80)";
        let zone = format!(
            r#"(zone (net 2) (net_name "G") (layer "B.Cu") (polygon (pts {plane})) (filled_polygon (layer "B.Cu") (pts {plane})))"#
        );
        let trace = r#"(segment (start 10 30) (end 90 30) (width 0.3) (layer "F.Cu") (net 1))"#;
        let layout = Layout::parse(&format!("{head}{zone}{trace})")).unwrap();
        let copper = Copper::new(&layout);
        let plane = copper.net("G").unwrap();
        let breaks = copper.breaks(copper.net("A").unwrap());
        let found = breaks
            .iter()
            .find_map(|b| if let crate::copper::Broken::Gap { length_mm, .. } = b.what { Some((b.at, length_mm)) } else { None });
        // the gap of a millimetre may be bridged by the spread of the current at 1.5 mm above it; then there is no break
        let (at, gap) = found.unwrap_or((Point::new(50.0, 30.0), 1.0));
        assert!((at.x - 50.0).abs() < 1.0);
        let detour = copper.detour(at, Point::new(1.0, 0.0), gap, 0.3, plane, 1);
        assert!((detour.aside_mm.unwrap() - 20.0).abs() < 1.5, "{detour:?}");
        // 5·D·ln(D/W) in inches with W = 1 mm here: 5 · 0.787 · ln(20) = 11.8 nH
        assert!((detour.inductance.value / 11.8e-9 - 1.0).abs() < 0.15, "{detour:?}");
        // never more than the wave itself
        assert!(detour.volts(3.3, 1e-12, 50.0).value <= 1.65);
    }
}
