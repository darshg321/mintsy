//! The layers of the board as they matter for electricity: what the file says, and what had to be assumed.
use kicad::layout::{Layout, Stack as Kind};
use serde::Serialize;

/// Something the board file does not say.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Assumption {
    pub what: String,
    pub taken: String,
    pub why: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Foil {
    pub thickness_mm: f64,
    /// From the outer face of the front copper to the outer (front) face of this one.
    pub depth_mm: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Sheet {
    /// Depths as in `Foil`.
    pub from_mm: f64,
    pub to_mm: f64,
    pub er: f64,
    pub loss: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Mask {
    pub on_board_mm: f64,
    pub on_copper_mm: f64,
    pub er: f64,
    pub loss: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stack {
    /// Front to back.
    pub foils: Vec<Foil>,
    /// Front to back, without the mask.
    pub sheets: Vec<Sheet>,
    pub mask: Option<Mask>,
    /// Relative uncertainty of the distance between neighbouring foils, and of the permittivity.
    pub height_error: f64,
    pub er_error: f64,
    pub assumed: Vec<Assumption>,
}

/// Copper of 1 oz per square foot.
const OUNCE_MM: f64 = 0.035;
/// FR-4 around 1 GHz; makers give 4.2 to 4.7 depending on the share of resin (IPC-4101).
const FR4: (f64, f64) = (4.4, 0.02);
/// Liquid solder mask: JLCPCB's impedance calculator takes 3.8 and 1.2 mil on the board, 0.6 mil on copper.
const MASK: Mask = Mask { on_board_mm: 0.030, on_copper_mm: 0.015, er: 3.8, loss: 0.025 };
/// Makers hold the distance of the layers within about 10 %, and permittivity is known to about 5 %.
const HEIGHT_ERROR: f64 = 0.10;
const ER_ERROR: f64 = 0.05;

impl Stack {
    pub fn new(layout: &Layout) -> Self {
        let mut assumed = Vec::new();
        let mut assume = |what: &str, taken: String, why: &str| {
            assumed.push(Assumption { what: what.to_owned(), taken, why: why.to_owned() });
        };
        let count = layout.layers.len().max(1);
        let outer = layout.copper_thickness(0).unwrap_or(OUNCE_MM);
        let mut foils: Vec<Foil> = Vec::new();
        let mut sheets: Vec<Sheet> = Vec::new();
        let (mut depth, mut given) = (0.0, true);
        for layer in &layout.stackup {
            match layer.kind {
                Kind::Copper(_) => {
                    let thickness_mm = layer.thickness.filter(|t| *t > 0.0).unwrap_or(OUNCE_MM);
                    foils.push(Foil { thickness_mm, depth_mm: depth });
                    depth += thickness_mm;
                }
                Kind::Core | Kind::Prepreg if !foils.is_empty() && foils.len() < count => {
                    let Some(thickness) = layer.thickness.filter(|t| *t > 0.0) else {
                        given = false;
                        continue;
                    };
                    let er = layer.epsilon_r.filter(|er| *er >= 1.0).unwrap_or(FR4.0);
                    sheets.push(Sheet {
                        from_mm: depth,
                        to_mm: depth + thickness,
                        er,
                        loss: layer.loss_tangent.unwrap_or(FR4.1),
                    });
                    depth += thickness;
                }
                _ => {}
            }
        }
        let mut height_error = HEIGHT_ERROR;
        if foils.len() != count || !given || (count > 1 && sheets.len() + 1 < count) {
            let thickness = layout.thickness.filter(|t| *t > 0.1).unwrap_or(1.6);
            (foils, sheets) = usual(count, thickness);
            let taken = format!("{count} layers in {thickness} mm: distances {}", distances(&foils));
            assume(
                "the layers of the board and their distances",
                taken,
                "the board file has no complete stackup; this is what makers commonly deliver",
            );
            height_error = if count > 2 { 0.4 } else { HEIGHT_ERROR };
        } else if count > 2 && is_untouched(&sheets) {
            let why = "these are the values KiCad writes by itself; the prepreg of common stackups is 0.1 to 0.21 mm thick";
            assume("that the stackup in the file is the one that is made", format!("distances {}", distances(&foils)), why);
            height_error = 0.6;
        }
        if layout.copper_thickness(0).is_none() {
            assume("thickness of the outer copper", format!("{outer} mm"), "not in the board file");
        }
        let has_mask = layout.stackup.is_empty() || layout.stackup.iter().any(|layer| layer.kind == Kind::Mask);
        let mask = has_mask.then(|| {
            // KiCad writes 0.01 mm for everybody, which nobody measures: the thickness is always the usual one
            let given = layout.stackup.iter().find(|layer| layer.kind == Kind::Mask);
            Mask { er: given.and_then(|m| m.epsilon_r).filter(|er| *er >= 1.0).unwrap_or(MASK.er), ..MASK }
        });
        if mask.is_some() {
            let taken = format!("{} mm on the board, {} mm on copper, εr {}", MASK.on_board_mm, MASK.on_copper_mm, MASK.er);
            assume("the solder mask", taken, "KiCad does not ask for it; it changes impedances by one to three ohms");
        }
        Self { foils, sheets, mask, height_error, er_error: ER_ERROR, assumed }
    }

    pub fn layers(&self) -> usize {
        self.foils.len()
    }

    /// Dielectric between two foils that face each other.
    pub fn distance_mm(&self, one: usize, other: usize) -> f64 {
        let (upper, lower) = (self.foils[one.min(other)], self.foils[one.max(other)]);
        (lower.depth_mm - upper.depth_mm - upper.thickness_mm).max(1e-3)
    }

    /// From the front face to the back face of the copper.
    pub fn thickness_mm(&self) -> f64 {
        self.foils.last().map_or(0.0, |foil| foil.depth_mm + foil.thickness_mm)
    }

    pub fn is_outer(&self, layer: usize) -> bool {
        layer == 0 || layer + 1 == self.foils.len()
    }

    /// Mean permittivity between two depths.
    pub fn permittivity(&self, from_mm: f64, to_mm: f64) -> f64 {
        let part = |sheet: &Sheet| (sheet.to_mm.min(to_mm) - sheet.from_mm.max(from_mm)).max(0.0);
        // capacitors in series
        let (length, sum) = self.sheets.iter().fold((0.0, 0.0), |(l, s), sheet| (l + part(sheet), s + part(sheet) / sheet.er));
        if sum > 0.0 { length / sum } else { FR4.0 }
    }
}

/// `KiCad` proposes 0.1 mm of prepreg, εr 4.5 and a loss of 0.02 for every board (`board_stackup.cpp`).
fn is_untouched(sheets: &[Sheet]) -> bool {
    let default = |sheet: &Sheet| (sheet.er - 4.5).abs() < 1e-9 && (sheet.loss - 0.02).abs() < 1e-9;
    let first = sheets.first().is_some_and(|sheet| (sheet.to_mm - sheet.from_mm - 0.1).abs() < 1e-6);
    first && sheets.iter().all(default)
}

fn distances(foils: &[Foil]) -> String {
    let gaps = foils.windows(2).map(|pair| format!("{:.3}", pair[1].depth_mm - pair[0].depth_mm - pair[0].thickness_mm));
    gaps.collect::<Vec<_>>().join(", ") + " mm"
}

/// What makers deliver when nobody asks for something else: outer prepreg of one sheet 7628 (0.21 mm), 1 oz outside and
/// 0.5 oz inside (JLCPCB, "Multi-layer PCB standard laminated structures", JLC04161H-7628), cores of equal thickness.
fn usual(count: usize, thickness: f64) -> (Vec<Foil>, Vec<Sheet>) {
    const INNER_MM: f64 = 0.0152;
    const PREPREG_MM: f64 = 0.2104;
    let copper = |layer: usize| if layer == 0 || layer + 1 == count { OUNCE_MM } else { INNER_MM };
    let all_copper: f64 = (0..count).map(copper).sum();
    let gaps = count.saturating_sub(1);
    let rest = (thickness - 2.0 * MASK.on_board_mm - all_copper).max(0.05 * gaps as f64);
    let prepregs = if gaps < 3 { 0 } else { gaps.div_ceil(2) };
    let prepreg = PREPREG_MM.min(rest / gaps.max(1) as f64);
    let gap = |index: usize| match prepregs {
        0 => rest / gaps.max(1) as f64,
        _ if index % 2 == 0 => prepreg,
        _ => (rest - prepreg * prepregs as f64) / (gaps - prepregs) as f64,
    };
    let (mut foils, mut sheets, mut depth) = (Vec::new(), Vec::new(), 0.0);
    for layer in 0..count {
        foils.push(Foil { thickness_mm: copper(layer), depth_mm: depth });
        depth += copper(layer);
        if layer < gaps {
            sheets.push(Sheet { from_mm: depth, to_mm: depth + gap(layer), er: FR4.0, loss: FR4.1 });
            depth += gap(layer);
        }
    }
    (foils, sheets)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_board_that_says_nothing_gets_a_common_stackup() {
        let (foils, sheets) = usual(4, 1.6);
        // JLC04161H-7628: 0.2104 of prepreg, a core of 1.065 mm
        assert!((sheets[0].to_mm - sheets[0].from_mm - 0.2104).abs() < 1e-9);
        assert!((sheets[1].to_mm - sheets[1].from_mm - 1.065).abs() < 0.08, "{sheets:?}");
        assert!((foils[3].depth_mm + foils[3].thickness_mm - 1.54).abs() < 1e-9);
        let (foils, _) = usual(2, 1.6);
        assert!((foils[1].depth_mm - 1.505).abs() < 1e-9);
        assert_eq!(usual(1, 1.6).0.len(), 1);
    }
}
