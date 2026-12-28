//! Against exact solutions by conformal mapping and against the published formulas for microstrip.
use super::*;

/// Complete elliptic integral of the first kind by the arithmetic-geometric mean.
fn elliptic(k: f64) -> f64 {
    let (mut a, mut b) = (1.0, (1.0 - k * k).sqrt());
    while (a - b).abs() > 1e-15 {
        (a, b) = (f64::midpoint(a, b), (a * b).sqrt());
    }
    PI / (2.0 * a)
}

/// K(k')/K(k)
fn ratio(k: f64) -> f64 {
    elliptic((1.0 - k * k).sqrt()) / elliptic(k)
}

fn strip(left: f64, width: f64, bottom: f64, thickness: f64) -> Conductor {
    Conductor { left, right: left + width, bottom, thickness, slant: 0.0, ground: false }
}

fn layer(bottom: f64, top: f64, er: f64) -> Dielectric {
    Dielectric { bottom, top, er, loss: 0.0 }
}

#[track_caller]
fn near(found: f64, expected: f64, tolerance: f64) {
    let error = found / expected - 1.0;
    assert!(error.abs() <= tolerance, "{found:.4} instead of {expected:.4}: {:+.2} %", error * 100.0);
}

/// Hammerstad and Jensen, Accurate Models for Microstrip Computer-Aided Design, IEEE MTT-S 1980: 0.2 % and better for t = 0.
mod hammerstad {
    use std::f64::consts::{E, PI};

    fn air(u: f64) -> f64 {
        let f = 6.0 + (2.0 * PI - 6.0) * (-(30.666 / u).powf(0.7528)).exp();
        376.73 / (2.0 * PI) * (f / u + (1.0 + 4.0 / (u * u)).sqrt()).ln()
    }

    pub fn permittivity(u: f64, er: f64) -> f64 {
        let a =
            1.0 + ((u.powi(4) + (u / 52.0).powi(2)) / (u.powi(4) + 0.432)).ln() / 49.0 + (1.0 + (u / 18.1).powi(3)).ln() / 18.7;
        let b = 0.564 * ((er - 0.9) / (er + 3.0)).powf(0.053);
        (er + 1.0) / 2.0 + (er - 1.0) / 2.0 * (1.0 + 10.0 / u).powf(-a * b)
    }

    /// Impedance and effective permittivity for width and thickness over height.
    pub fn line(u: f64, t: f64, er: f64) -> (f64, f64) {
        if t == 0.0 {
            return (air(u) / permittivity(u, er).sqrt(), permittivity(u, er));
        }
        let coth = 1.0 / (6.517 * u).sqrt().tanh();
        let in_air = t / PI * (1.0 + 4.0 * E / (t * coth * coth)).ln();
        let in_layer = in_air * (1.0 + 1.0 / (er - 1.0).sqrt().cosh()) / 2.0;
        let (one, two) = (u + in_air, u + in_layer);
        let z0 = air(two) / permittivity(two, er).sqrt();
        (z0, permittivity(two, er) * (air(one) / air(two)).powi(2))
    }
}

/// Kirschning and Jansen, Accurate Wide-Range Design Equations for ... Coupled Microstrip Lines, IEEE Trans. MTT-32 (1984) 83: static
/// values, t = 0, within 0.7 % (permittivity) and 1 % (impedance) for 0.1 to 10.
fn kirschning(u: f64, g: f64, er: f64) -> (f64, f64) {
    let (z0, single) = hammerstad::line(u, 0.0, er);
    let v = u * (20.0 + g * g) / (10.0 + g * g) + g * (-g).exp();
    let even = hammerstad::permittivity(v, er);
    let ao = 0.7287 * (single - (er + 1.0) / 2.0) * (1.0 - (-0.179 * u).exp());
    let bo = 0.747 * er / (0.15 + er);
    let co = bo - (bo - 0.207) * (-0.414 * u).exp();
    let d_o = 0.593 + 0.694 * (-0.562 * u).exp();
    let odd = ((er + 1.0) / 2.0 + ao - single) * (-co * g.powf(d_o)).exp() + single;
    let q1 = 0.8695 * u.powf(0.194);
    let q2 = 1.0 + 0.7519 * g + 0.189 * g.powf(2.31);
    let q3 = 0.1975 + (16.6 + (8.4 / g).powi(6)).powf(-0.387) + (g.powi(10) / (1.0 + (g / 3.4).powi(10))).ln() / 241.0;
    let q4 = 2.0 * q1 / q2 / ((-g).exp() * u.powf(q3) + (2.0 - (-g).exp()) * u.powf(-q3));
    let q5 = 1.794 + 1.14 * (1.0 + 0.638 / (g + 0.517 * g.powf(2.43))).ln();
    let q6 = 0.2305 + (g.powi(10) / (1.0 + (g / 5.8).powi(10))).ln() / 281.3 + (1.0 + 0.598 * g.powf(1.154)).ln() / 5.1;
    let q7 = (10.0 + 190.0 * g * g) / (1.0 + 82.3 * g.powi(3));
    let q8 = (-6.5 - 0.95 * g.ln() - (g / 0.15).powi(5)).exp();
    let q9 = q7.ln() * (q8 + 1.0 / 16.5);
    let q10 = (q2 * q4 - q5 * (u.ln() * q6 * u.powf(-q9)).exp()) / q2;
    let mode = |eps: f64, q: f64| z0 * (single / eps).sqrt() / (1.0 - z0 / 377.0 * single.sqrt() * q);
    (mode(even, q4), mode(odd, q10))
}

#[test]
fn stripline_as_by_cohn() {
    // Cohn 1954, exact for thin copper: Z0 = 30π/√εr · K(k')/K(k), k = tanh(πw/2b)
    for (w, er) in [(0.2, 4.3), (0.5, 1.0), (1.0, 4.3), (2.0, 3.0)] {
        let section = Section {
            plane: true,
            roof: Some(1.0),
            dielectrics: vec![layer(0.0, 1.0, er)],
            conductors: vec![strip(0.0, w, 0.49995, 0.0001)],
            ..Section::default()
        };
        let line = section.solve().unwrap().line(0);
        near(line.z0, 30.0 * PI / f64::sqrt(er) * ratio((PI * w / 2.0).tanh()), 0.005);
        near(line.permittivity(), er, 0.005);
    }
}

#[test]
fn coupled_striplines_as_by_cohn() {
    // Cohn 1955, exact for thin copper
    for (w, s) in [(0.3_f64, 0.1), (0.5, 0.5), (1.0, 0.2)] {
        let section = Section {
            plane: true,
            roof: Some(1.0),
            dielectrics: vec![layer(0.0, 1.0, 4.0)],
            conductors: vec![strip(0.0, w, 0.49995, 0.0001), strip(w + s, w, 0.49995, 0.0001)],
            ..Section::default()
        };
        let solved = section.solve().unwrap();
        let (own, both) = ((PI * w / 2.0).tanh(), (PI * (w + s) / 2.0).tanh());
        near(solved.even().z0, 15.0 * PI * ratio(own * both), 0.007);
        near(solved.odd().z0, 15.0 * PI * ratio(own / both), 0.007);
    }
}

#[test]
fn coplanar_line_without_a_plane_below() {
    // Wen 1969 with grounds of finite width (Ghione and Naldi 1987), exact for thin copper on half a space of dielectric
    let (a, b, c) = (0.25_f64, 0.45_f64, 2.45_f64);
    let copper = |left: f64, right: f64, ground| Conductor { ground, ..strip(left, right - left, 0.0, 0.0002) };
    let section = Section {
        dielectrics: vec![layer(-200.0, 0.0, 4.4)],
        conductors: vec![copper(-a, a, false), copper(-c, -b, true), copper(b, c, true)],
        ..Section::default()
    };
    let line = section.solve().unwrap().line(0);
    let k = a / b * ((1.0 - (b / c).powi(2)) / (1.0 - (a / c).powi(2))).sqrt();
    near(line.permittivity(), 2.7, 0.006);
    near(line.z0, 30.0 * PI / 2.7_f64.sqrt() * ratio(k), 0.01);
}

#[test]
fn microstrip_as_by_hammerstad_and_jensen() {
    for (u, er) in [(0.3, 4.4), (1.0, 4.4), (1.9, 4.4), (1.0, 9.8), (5.0, 2.2), (10.0, 4.4)] {
        let section = Section {
            plane: true,
            dielectrics: vec![layer(0.0, 1.0, er)],
            conductors: vec![strip(0.0, u, 1.0, 0.0005)],
            ..Section::default()
        };
        let line = section.solve().unwrap().line(0);
        let (z0, permittivity) = hammerstad::line(u, 0.0, er);
        near(line.z0, z0, 0.005);
        near(line.permittivity(), permittivity, 0.008);
    }
    // with real copper their correction for the thickness is an approximation
    let section = Section {
        plane: true,
        dielectrics: vec![layer(0.0, 0.2, 4.4)],
        conductors: vec![strip(0.0, 0.35, 0.2, 0.035)],
        ..Section::default()
    };
    near(section.solve().unwrap().line(0).z0, hammerstad::line(1.75, 0.175, 4.4).0, 0.02);
}

#[test]
fn coupled_microstrip_as_by_kirschning_and_jansen() {
    for (u, g, er) in [(1.0, 0.5, 4.4), (2.0, 1.0, 4.4), (0.5, 0.2, 9.8), (1.0, 2.0, 2.5)] {
        let section = Section {
            plane: true,
            dielectrics: vec![layer(0.0, 1.0, er)],
            conductors: vec![strip(0.0, u, 1.0, 0.0005), strip(u + g, u, 1.0, 0.0005)],
            ..Section::default()
        };
        let solved = section.solve().unwrap();
        let (even, odd) = kirschning(u, g, er);
        near(solved.even().z0, even, 0.015);
        near(solved.odd().z0, odd, 0.02);
    }
}

#[test]
fn loss_of_a_wide_strip_is_that_of_two_sheets() {
    // far wider than high, the current spreads evenly over both faces: R = 2 Rs / w, and all of the field is in the dielectric
    let section = Section {
        plane: true,
        dielectrics: vec![Dielectric { bottom: 0.0, top: 0.1, er: 4.0, loss: 0.02 }],
        conductors: vec![strip(0.0, 10.0, 0.1, 0.01)],
        ..Section::default()
    };
    let line = section.solve().unwrap().line(0);
    near(line.crowding, 2.0 / 0.010, 0.08);
    near(line.lossy / line.capacitance, 0.02, 0.05);
}

#[test]
fn the_mask_lowers_the_impedance_a_little() {
    let bare = Section {
        plane: true,
        dielectrics: vec![layer(0.0, 0.2104, 4.4)],
        conductors: vec![strip(0.0, 0.35, 0.2104, 0.035)],
        ..Section::default()
    };
    let covered = Section { mask: Some(Mask { on_board: 0.03, on_copper: 0.015, er: 3.8, loss: 0.0 }), ..bare.clone() };
    let (bare, covered) = (bare.solve().unwrap().line(0).z0, covered.solve().unwrap().line(0).z0);
    // Wadell, Transmission Line Design Handbook, 3.5.3 and all calculators: one to three ohms
    assert!(bare - covered > 0.5 && bare - covered < 4.0, "{bare:.2} and {covered:.2}");
}

#[test]
fn twice_as_fine_changes_little() {
    let section = Section {
        plane: true,
        dielectrics: vec![layer(0.0, 0.2, 4.4)],
        mask: Some(Mask { on_board: 0.03, on_copper: 0.015, er: 3.8, loss: 0.02 }),
        conductors: vec![strip(0.0, 0.2, 0.2, 0.035), strip(0.35, 0.2, 0.2, 0.035)],
        ..Section::default()
    };
    let fine = Section { fineness: 1, ..section.clone() }.solve().unwrap();
    let rough = section.solve().unwrap();
    near(rough.odd().z0, fine.odd().z0, 0.005);
    near(rough.even().z0, fine.even().z0, 0.005);
}

#[test]
fn the_quick_way_is_good_enough_for_a_whole_board() {
    // a pair with ground beside it, as on boards
    let ground = |left: f64, right: f64| Conductor { ground: true, ..strip(left, right - left, 0.2, 0.035) };
    let section = Section {
        plane: true,
        dielectrics: vec![Dielectric { bottom: 0.0, top: 0.2, er: 4.4, loss: 0.02 }],
        mask: Some(Mask { on_board: 0.03, on_copper: 0.015, er: 3.8, loss: 0.02 }),
        conductors: vec![strip(0.0, 0.2, 0.2, 0.035), strip(0.35, 0.2, 0.2, 0.035), ground(-1.2, -0.2), ground(0.75, 1.75)],
        fineness: 1,
        ..Section::default()
    };
    let (good, quick) = (section.solve().unwrap(), Section { fineness: -1, ..section.clone() }.solve().unwrap());
    // for crosstalk between many traces
    let rough = Section { fineness: -2, ..section }.solve().unwrap();
    near(rough.capacitance[0][1], good.capacitance[0][1], 0.06);
    near(rough.inductance[0][1], good.inductance[0][1], 0.06);
    near(quick.odd().z0, good.odd().z0, 0.02);
    near(quick.even().z0, good.even().z0, 0.02);
    near(quick.odd().delay, good.odd().delay, 0.015);
    near(quick.line(0).lossy, good.line(0).lossy, 0.15);
    near(quick.line(0).crowding, good.line(0).crowding, 0.10);
}

#[test]
fn nonsense_is_refused() {
    assert!(Section::default().solve().is_none());
    let floating = Section { conductors: vec![strip(0.0, 1.0, 0.0, 0.1)], ..Section::default() };
    assert!(floating.solve().is_none(), "one conductor without a return");
    let overlapping =
        Section { plane: true, conductors: vec![strip(0.0, 1.0, 0.5, 0.1), strip(0.5, 1.0, 0.5, 0.1)], ..Section::default() };
    assert!(overlapping.solve().is_none());
}
