//! The same from a board file: found, cut up and solved.
use super::find::Kind;
use crate::copper::Copper;
use crate::line::Lines;
use crate::method::Method;
use crate::value::{Unit, Value};
use kicad::layout::Layout;

fn polygon(layer: &str, points: &[(f64, f64)]) -> String {
    let points: String = points.iter().map(|(x, y)| format!("(xy {x} {y})")).collect();
    format!(r#"(fp_poly (pts {points}) (stroke (width 0) (type solid)) (fill yes) (layer "{layer}"))"#)
}

fn head(thickness: f64, nets: &str) -> String {
    let core = thickness - 0.07;
    format!(
        r#"(kicad_pcb (version 20241229) (general (thickness {thickness})) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 "") {nets}
        (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035))
            (layer "dielectric 1" (type "core") (thickness {core}) (epsilon_r 4.4) (loss_tangent 0.02))
            (layer "B.Cu" (type "copper") (thickness 0.035))))"#
    )
}

fn edge(x: f64, y: f64, x1: f64, y1: f64) -> String {
    format!(r#"(gr_rect (start {x} {y}) (end {x1} {y1}) (stroke (width 0.1) (type solid)) (fill no) (layer "Edge.Cuts"))"#)
}

fn zone(net: u8, name: &str, layer: &str, x: f64, y: f64, x1: f64, y1: f64) -> String {
    let line = format!("(pts (xy {x} {y}) (xy {x1} {y}) (xy {x1} {y1}) (xy {x} {y1}))");
    format!(
        r#"(zone (net {net}) (net_name "{name}") (layer "{layer}") (polygon {line}) (filled_polygon (layer "{layer}") {line}))"#
    )
}

/// The meandered inverted F of Texas Instruments DN023 as a footprint, with the board turned as `degrees` say.
fn dn023(degrees: f64) -> String {
    // the outline of figure 2 with a tip of 9 mm, y down as in a board file, the edge of the ground at 0
    let mut outline = vec![(0.0, 0.2), (0.0, -20.0)];
    let mut under = vec![(1.0, 0.2), (1.0, -19.0), (6.0, -19.0), (6.0, -0.4), (8.0, -0.4), (8.0, -19.0)];
    for i in 0..3 {
        let x = 12.0 + 10.0 * f64::from(i);
        outline.extend([(x + 1.0, -20.0), (x + 1.0, -9.0), (x + 5.0, -9.0), (x + 5.0, -20.0)]);
        under.extend([(x, -19.0), (x, -8.0), (x + 6.0, -8.0), (x + 6.0, -19.0)]);
    }
    outline.extend([(43.0, -20.0), (43.0, -11.0), (42.0, -11.0), (42.0, -19.0)]);
    under.reverse();
    outline.extend(under);
    let nets = r#"(net 1 "GND") (net 2 "Net-(AE1-A)")"#;
    let (sin, cos) = f64::to_radians(-degrees).sin_cos();
    let turn = |x: f64, y: f64| (x * cos - y * sin, x * sin + y * cos);
    let corners = |x: f64, y: f64, x1: f64, y1: f64| [(x, y), (x1, y), (x1, y1), (x, y1)].map(|(x, y)| turn(x, y));
    let line = |points: &[(f64, f64)]| points.iter().map(|(x, y)| format!("(xy {x} {y})")).collect::<String>();
    let ground = line(&corners(-1.0, 0.0, 44.0, 31.0));
    let zones: String = ["F.Cu", "B.Cu"]
        .map(|layer| {
            // the feed comes through a gap in the ground on the front
            format!(r#"(zone (net 1) (net_name "GND") (layer "{layer}") (polygon (pts {ground})) (filled_polygon (layer "{layer}") (pts {ground})))"#)
        })
        .concat();
    let board = corners(-1.0, -20.5, 44.0, 31.0);
    let edges: String = (0..4)
        .map(|i| {
            let ((x, y), (x1, y1)) = (board[i], board[(i + 1) % 4]);
            format!(r#"(gr_line (start {x} {y}) (end {x1} {y1}) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts"))"#)
        })
        .collect();
    let vias: String = (0..30)
        .map(|i| turn(f64::from(i % 10) * 4.8, 1.0 + 9.0 * f64::from(i / 10)))
        .map(|(x, y)| format!(r#"(via (at {x} {y}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#))
        .collect();
    let antenna = format!(
        r#"(footprint "Mine:Antenna_868MHz" (layer "F.Cu") (at 0 0 {degrees}) (property "Reference" "AE1") (attr exclude_from_bom)
            (net_tie_pad_groups "1,2") {}
            (pad "1" smd rect (at 7 -0.8 {degrees}) (size 2 0.6) (layers "F.Cu") (net 2 "Net-(AE1-A)"))
            (pad "2" smd rect (at 0.5 0.1 {degrees}) (size 1 0.2) (layers "F.Cu") (net 1 "GND")))"#,
        polygon("F.Cu", &outline)
    );
    format!("{}{edges}{zones}{vias}{antenna})", head(0.8, nets))
}

#[test]
fn a_drawn_antenna_is_found_and_solved_at_any_angle() {
    let hertz: Vec<f64> = (0..25).map(|i| 700e6 + 12.5e6 * f64::from(i)).collect();
    for degrees in [0.0, 30.0] {
        let layout = Layout::parse(&dn023(degrees)).unwrap();
        let copper = Copper::new(&layout);
        let found = copper.antennas();
        assert_eq!(found.len(), 1, "{found:?}");
        let Kind::Printed(printed) = &found[0].kind else { panic!("{:?}", found[0].kind) };
        println!("{degrees}: port {:?} length {} grounded {}", printed.port, printed.length_mm, printed.is_grounded);
        // from the feed along the middle of the meanders to the tip
        assert!((95.0..125.0).contains(&printed.length_mm) && printed.is_grounded, "{}", printed.length_mm);
        let around = copper.surroundings(&found[0]);
        println!("{around:?}");
        let response = copper.response(&found[0], &hertz).expect("few enough plates");
        let best = response.resonance(50.0).unwrap();
        println!(
            "{} plates, best at {best} with {} dB, efficiency {}, gain {}",
            response.plates,
            response.return_loss(best.value, 50.0),
            response.efficiency(best.value),
            response.gain(best.value)
        );
        // figure 10 of the design note
        assert!(best.holds(862e6), "{best:?}");
    }
}

/// A round coil of arcs, drawn into a footprint that joins two nets, as many boards have it.
fn coil(turns: usize, inner: f64, pitch: f64, width: f64, more: &str) -> String {
    let nets = r#"(net 1 "GND") (net 2 "AC0") (net 3 "AC1")"#;
    let arc = |from: f64, middle: (f64, f64), to: f64| {
        format!(
            r#"(fp_arc (start {from} 0) (mid {} {}) (end {to} 0) (stroke (width {width}) (type solid)) (layer "F.Cu"))"#,
            middle.0, middle.1
        )
    };
    let mut arcs = String::new();
    for i in 0..turns {
        let radius = inner + pitch * i as f64;
        arcs += &arc(radius, (0.0, -radius), -radius);
        // the other half ends one pitch farther out
        let half = pitch / 2.0;
        arcs += &arc(-radius, (half, radius + half), radius + pitch);
    }
    let end = inner + pitch * turns as f64;
    let pad = |number: u8, x: f64, net: &str| {
        format!(r#"(pad "{number}" smd rect (at {x} 0) (size 0.2 0.2) (layers "F.Cu") (net {net}))"#)
    };
    format!(
        r#"{}(footprint "Mine:Coil" (layer "F.Cu") (at 0 0) (property "Reference" "L1") (net_tie_pad_groups "1,2") {arcs}{}{}){more})"#,
        head(1.6, nets),
        pad(1, inner, "2 \"AC0\""),
        pad(2, end, "3 \"AC1\"")
    )
}

#[test]
fn a_coil_has_the_inductance_of_the_formulas() {
    // Mohan, Hershenson, Boyd and Lee, IEEE JSSC 34 (1999) 1419, current sheet for circles, 3 % against field solvers:
    // µ0 n² d / 2 (ln(2.46 / ρ) + 0.2 ρ²)
    for (turns, inner, pitch, width) in [(8, 12.75, 0.3, 0.15), (4, 8.0, 1.0, 0.6)] {
        let layout = Layout::parse(&coil(turns, inner, pitch, width, "")).unwrap();
        let copper = Copper::new(&layout);
        let found = copper.antennas();
        let Some(Kind::Coil(winding)) = found.first().map(|antenna| &antenna.kind) else { panic!("{found:?}") };
        assert!((winding.turns - turns as f64).abs() < 0.1, "{}", winding.turns);
        let lines = Lines::new(&copper);
        let coil = lines.coil(winding, 13.56e6);
        // each turn is half a circle of this radius and half of one that is half a pitch larger
        let outer = 2.0 * (inner + pitch * (turns as f64 - 0.75)) + width;
        let inside = 2.0 * (inner + pitch / 4.0) - width;
        let (mean, fill) = (f64::midpoint(outer, inside) * 1e-3, (outer - inside) / (outer + inside));
        let known = 1.256_637e-6 * (turns * turns) as f64 * mean / 2.0 * ((2.46 / fill).ln() + 0.2 * fill * fill);
        println!(
            "{turns} turns: {} (formula {known:.3e}), {} mm, {}, own {}, Q {}, area {:.2e}",
            coil.inductance, coil.length_mm, coil.resistance, coil.capacitance, coil.quality, coil.area
        );
        assert!((coil.inductance.value / known - 1.0).abs() < 0.04, "{} {known}", coil.inductance);
        let chip = Value::between(28.5e-12, 26e-12, 31e-12, Unit::Farad, Method::Network);
        println!("tuned to {} ({:?})", coil.resonance(chip), coil.resonance(chip));
    }
}

#[test]
fn copper_under_a_coil_takes_inductance_away() {
    let alone = Layout::parse(&coil(8, 12.75, 0.3, 0.15, "")).unwrap();
    let above = Layout::parse(&coil(8, 12.75, 0.3, 0.15, &zone(1, "GND", "B.Cu", -30.0, -30.0, 30.0, 30.0))).unwrap();
    let solve = |layout: &Layout| {
        let copper = Copper::new(layout);
        let winding = copper.windings().remove(0);
        Lines::new(&copper).coil(&winding, 13.56e6)
    };
    let (alone, above) = (solve(&alone), solve(&above));
    println!("{} over a plane {} of {}, {}", alone.inductance, above.inductance, above.alone, above.resistance);
    // a wide plane is a mirror: a coil turned over at twice the distance
    let mirror = {
        let depth = 2.0 * 1.565e-3f64;
        let (n, a) = (8.0f64, 14.025e-3f64);
        // two rings (Smythe; Grover, eq. 81 for near ones): µ0 a (ln(8 a / d) - 2), and the band is as wide as the distance, so within 15 %
        1.256_637e-6 * a * n * n * ((8.0 * a / depth.hypot(1.0e-3)).ln() - 2.0)
    };
    let taken = above.alone.value - above.inductance.value;
    println!("taken {taken:.3e}, mirror {mirror:.3e}");
    assert!((taken / mirror - 1.0).abs() < 0.15, "{taken} {mirror}");
    assert!(above.resistance.value > alone.resistance.value);
}

#[test]
#[ignore = "reads the board file named by BOARD"]
fn a_real_board() {
    let layout = Layout::load(std::path::Path::new(&std::env::var("BOARD").unwrap())).unwrap();
    let start = std::time::Instant::now();
    let copper = Copper::new(&layout);
    println!("copper {:?}", start.elapsed());
    let found = copper.antennas();
    println!("antennas {:?}", start.elapsed());
    let lines = Lines::new(&copper);
    for antenna in &found {
        let name = antenna.part.map_or("-", |part| layout.parts[part].reference.as_str());
        println!(
            "{name}: {} {:?}",
            match &antenna.kind {
                Kind::Module => "module",
                Kind::Chip => "chip",
                Kind::Printed(_) => "printed",
                Kind::Connector => "connector",
                Kind::Coil(_) => "coil",
            },
            antenna.bounds
        );
        println!("  {:?}", copper.surroundings(antenna));
        if let Kind::Coil(winding) = &antenna.kind {
            let coil = lines.coil(winding, 13.56e6);
            println!(
                "  {} turns, L {} ({:?}) alone {}, R {}, C {}, Q {}, {} mm",
                coil.turns,
                coil.inductance,
                coil.inductance,
                coil.alone,
                coil.resistance,
                coil.capacitance,
                coil.quality,
                coil.length_mm
            );
            let chip = Value::between(28.5e-12, 26e-12, 31e-12, Unit::Farad, Method::Network);
            println!("  tuned to {:?}", coil.resonance(chip));
        }
        let air = lines.to_air(antenna, None, crate::complex::Complex::from(50.0), None, 2.44e9);
        println!("  to the air {:?} gain {:?}", air.loss, air.gain);
        println!("  standing {:?}", copper.standing(antenna, (2.40e9, 2.48e9)));
        println!("  after {:?}", start.elapsed());
    }
}
