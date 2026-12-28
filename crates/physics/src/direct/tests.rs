//! Boards written for the test, against the resistance of simple shapes.
use super::*;
use kicad::layout::Layout;

/// A board with these items; 35 µm of copper outside, 1.51 mm of FR-4 between.
fn board(items: &str) -> Layout {
    let head = r#"(kicad_pcb (version 20241229) (general (thickness 1.6))
        (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 "") (net 1 "A") (net 2 "GND")
        (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035))
            (layer "dielectric 1" (type "core") (thickness 1.51) (epsilon_r 4.5) (loss_tangent 0.02))
            (layer "B.Cu" (type "copper") (thickness 0.035))))"#;
    Layout::parse(&format!("{head}{items})")).unwrap()
}

fn pad(reference: &str, x: f64, y: f64, size: f64) -> String {
    format!(
        r#"(footprint "P" (layer "F.Cu") (at {x} {y}) (property "Reference" "{reference}")
            (pad "1" smd circle (at 0 0) (size {size} {size}) (layers "F.Cu") (net 1 "A")))"#
    )
}

fn ohms(items: &str) -> f64 {
    let layout = board(items);
    let copper = Copper::new(&layout);
    let network = Network::new(&copper, copper.net("A").unwrap());
    network.resistance(copper.pad("A1", "1").unwrap(), copper.pad("A2", "1").unwrap()).unwrap().value
}

#[track_caller]
fn near(found: f64, expected: f64, tolerance: f64) {
    assert!((found / expected - 1.0).abs() <= tolerance, "{found:.4e} instead of {expected:.4e}");
}

/// Ohms per square of 1 oz copper: 0.4926 mΩ.
const SQUARE: f64 = COPPER / 35e-6;

fn segment(from: (f64, f64), to: (f64, f64), width: f64) -> String {
    let ((a, b), (c, d)) = (from, to);
    format!(r#"(segment (start {a} {b}) (end {c} {d}) (width {width}) (layer "F.Cu") (net 1))"#)
}

#[test]
fn a_trace_is_its_length_over_its_width() {
    // between the edges of the pads: 20 mm less two radii, by 0.25 mm
    let items = [pad("A1", 0.0, 0.0, 1.0), pad("A2", 20.0, 0.0, 1.0), segment((0.0, 0.0), (20.0, 0.0), 0.25)].concat();
    near(ohms(&items), SQUARE * 19.0 / 0.25, 1e-3);
    // the same in two pieces of which the second begins on the first, with a stub that carries nothing
    let pieces =
        [segment((0.0, 0.0), (12.0, 0.0), 0.25), segment((11.0, 0.0), (20.0, 0.0), 0.25), segment((5.0, 0.0), (5.0, 9.0), 0.25)];
    let items = [pad("A1", 0.0, 0.0, 1.0), pad("A2", 20.0, 0.0, 1.0), pieces.concat()].concat();
    near(ohms(&items), SQUARE * 19.0 / 0.25, 0.06);
    // a second trace beside it halves the resistance between the branches
    let around =
        [segment((2.0, 0.0), (2.0, 1.0), 0.25), segment((2.0, 1.0), (18.0, 1.0), 0.25), segment((18.0, 1.0), (18.0, 0.0), 0.25)];
    let one = segment((0.0, 0.0), (20.0, 0.0), 0.25);
    let items = [pad("A1", 0.0, 0.0, 1.0), pad("A2", 20.0, 0.0, 1.0), one, around.concat()].concat();
    near(ohms(&items), SQUARE / 0.25 * (3.0 + 16.0 * 18.0 / 34.0), 1e-3);
}

#[test]
fn a_via_is_a_tube() {
    let via = |x: f64| format!(r#"(via (at {x} 0) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#);
    let back = r#"(segment (start 5 0) (end 15 0) (width 0.5) (layer "B.Cu") (net 1))"#;
    let front = [segment((0.0, 0.0), (5.0, 0.0), 0.5), segment((15.0, 0.0), (20.0, 0.0), 0.5)].concat();
    let items = [pad("A1", 0.0, 0.0, 1.0), pad("A2", 20.0, 0.0, 1.0), via(5.0), via(15.0), back.to_owned(), front].concat();
    // 1.545 mm from the middle of one foil to the other; a tube of 20 µm around a hole of 0.3 mm: 1.33 mΩ
    let barrel = COPPER * 1.545e-3 / (PI * 0.32e-3 * 0.02e-3);
    near(barrel, 1.325e-3, 1e-3);
    let traces = SQUARE / 0.5 * (4.5 - 0.3 + 4.5 - 0.3 + 10.0 - 0.6);
    near(ohms(&items), traces + 2.0 * barrel, 1e-3);
}

fn zone(corners: &[(f64, f64)]) -> String {
    let points: String = corners.iter().map(|(x, y)| format!("(xy {x} {y})")).collect();
    format!(
        r#"(zone (net 1) (net_name "A") (layer "F.Cu") (polygon (pts {points})) (filled_polygon (layer "F.Cu") (pts {points})))"#
    )
}

#[test]
fn a_strip_of_area_between_two_bars() {
    // 40 mm by 5 mm with a bar of pad at each end: 7.6 squares between the bars
    let bar = |name: &str, x: f64| pad(name, x, 2.5, 1.0).replace("circle", "rect").replace("(size 1 1)", "(size 1 5)");
    let items = [zone(&[(0.0, 0.0), (40.0, 0.0), (40.0, 5.0), (0.0, 5.0)]), bar("A1", 0.5), bar("A2", 39.5)].concat();
    near(ohms(&items), SQUARE * 38.0 / 5.0, 0.01);
}

#[test]
fn two_pads_on_a_wide_area() {
    // discs of radius a at the distance d on an endless sheet: R = Rs/π · arcosh(d/2a) (Smythe, Static and Dynamic Electricity, 4.14 for the
    // capacitance of two cylinders)
    // on so large a board the cells have 0.23 mm, so the smaller pad is only four of them wide
    let half = 100.0;
    let corners = [(-half, -half), (half, -half), (half, half), (-half, half)];
    for (size, distance) in [(2.0_f64, 10.0_f64), (1.0, 20.0)] {
        let items = [zone(&corners), pad("A1", -distance / 2.0, 0.0, size), pad("A2", distance / 2.0, 0.0, size)].concat();
        near(ohms(&items), SQUARE / PI * (distance / size).acosh(), 0.06);
    }
}

#[test]
fn an_area_smaller_than_the_largest_square() {
    let items =
        [zone(&[(0.0, 0.0), (2.0, 0.0), (2.0, 0.5), (0.0, 0.5)]), pad("A1", 0.0, 0.25, 0.5), pad("A2", 2.0, 0.25, 0.5)].concat();
    // 1.5 mm between the edges of the pads, a little more because they are round: 3 to 4 squares
    let squares = ohms(&items) / SQUARE;
    assert!(squares > 2.9 && squares < 3.8, "{squares}");
}

#[test]
fn a_pad_on_thin_spokes_in_a_large_area() {
    // the area leaves 0.3 mm free around the pad, but for a spoke of 0.2 mm; its outline is drawn coarsely elsewhere, not here
    let corners = [
        (0.0, 0.0),
        (120.0, 0.0),
        (120.0, 40.0),
        (0.0, 40.0),
        (0.0, 20.3),
        (20.0, 20.3),
        (20.0, 20.1),
        (19.4, 20.1),
        (19.4, 19.9),
        (20.0, 19.9),
    ];
    let more = [(20.0, 19.0), (18.0, 19.0), (18.0, 20.2), (0.0, 20.2)];
    let area: Vec<_> = corners.into_iter().chain(more).collect();
    let pads = [pad("A1", 19.2, 20.0, 0.5), pad("A2", 100.0, 20.0, 3.0)].concat();
    let found = ohms(&[zone(&area), pads].concat()) / SQUARE;
    // the spoke has about three squares, the 80 mm of the area behind it two, the spreading at both ends one or two
    assert!(found > 4.0 && found < 8.0, "{found}");
}

#[test]
fn a_large_area_in_coarse_cells() {
    // 100 mm by 40 mm are 400 000 cells of 0.1 mm, so the outline is drawn in steps of 0.2 mm
    let bar = |name: &str, x: f64| pad(name, x, 20.0, 1.0).replace("circle", "rect").replace("(size 1 1)", "(size 1 40)");
    let items = [zone(&[(0.0, 0.0), (100.0, 0.0), (100.0, 40.0), (0.0, 40.0)]), bar("A1", 0.5), bar("A2", 99.5)].concat();
    near(ohms(&items), SQUARE * 98.0 / 40.0, 0.01);
}

#[test]
fn a_trace_that_ends_in_an_area() {
    let corners = [(10.0, -10.0), (50.0, -10.0), (50.0, 10.0), (10.0, 10.0)];
    let bar = pad("A2", 49.5, 0.0, 1.0).replace("circle", "rect").replace("(size 1 1)", "(size 1 20)");
    let items = [zone(&corners), pad("A1", 0.0, 0.0, 1.0), segment((0.0, 0.0), (15.0, 0.0), 0.5), bar].concat();
    // 9.5 mm of trace; then the current spreads out from 0.5 to 20 mm, and flows on
    let trace = SQUARE * 9.5 / 0.5;
    // half a disc feeding a strip of the width b from its edge: Rs/π · ln(2 b / (π a sin..)) ~ within 10 % of the area's share
    let spread = SQUARE / PI * (2.0 * 20.0 / (PI * 0.25_f64)).ln() + SQUARE * 39.0 / 20.0;
    near(ohms(&items), trace + spread, 0.03);
}

#[test]
fn currents_add_up() {
    let middle = pad("A3", 10.0, 0.0, 1.0);
    let items = [pad("A1", 0.0, 0.0, 1.0), pad("A2", 20.0, 0.0, 1.0), middle, segment((0.0, 0.0), (20.0, 0.0), 1.0)].concat();
    let layout = board(&items);
    let copper = Copper::new(&layout);
    let network = Network::new(&copper, copper.net("A").unwrap());
    let [one, two, three] = ["A1", "A2", "A3"].map(|name| copper.pad(name, "1").unwrap());
    let flow = network.from_pad(one).unwrap().flow(&[(two, -1.0), (three, -2.0)]);
    let volts = |pad: usize| flow.pads.iter().find(|(other, _)| *other == pad).unwrap().1.value;
    near(-volts(three), 3.0 * SQUARE * 9.0, 1e-3);
    near(-volts(two), 3.0 * SQUARE * 9.0 + SQUARE * 9.0, 1e-3);
    near(flow.power.value, 9.0 * 9.0 * SQUARE + 9.0 * SQUARE, 1e-3);
    assert_eq!(flow.tracks.len(), 2);
    near(flow.tracks[0].amps, 3.0, 1e-6);
}
