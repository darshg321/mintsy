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
        // from the feed along the middle of the meanders to the tip
        assert!((95.0..125.0).contains(&printed.length_mm) && printed.is_grounded, "{}", printed.length_mm);
        let around = copper.surroundings(&found[0]);
        let response = copper.response(&found[0], &hertz).expect("few enough plates");
        let best = response.resonance(50.0).unwrap();
        // figure 10 of the design note
        assert!(best.holds(862e6), "{best:?}");
        // the ground reaches 31 mm below, nothing else lies near; the boxes lie along the axes and say nothing for a board that is turned
        assert!(
            degrees > 0.0 || 
            around.beyond_edge < 0.05 && around.nearest.is_none() && (44.0..56.0).contains(&around.ground_mm[0]),
            "{around:?}"
        );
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
        assert!((coil.inductance.value / known - 1.0).abs() < 0.04, "{} {known}", coil.inductance);
        let chip = Value::between(28.5e-12, 26e-12, 31e-12, Unit::Farad, Method::Network);
        // 1 / (2π √(L C)) with the little that the turns add
        let tuned = coil.resonance(chip);
        let bare = 1.0 / (std::f64::consts::TAU * (coil.inductance.value * 28.5e-12).sqrt());
        assert!(tuned.value < bare && tuned.value > 0.97 * bare && tuned.holds(bare), "{tuned:?} {bare}");
        assert!((60.0..180.0).contains(&coil.quality.value), "{:?}", coil.quality);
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
    // a wide plane is a mirror: a coil turned over at twice the distance
    let mirror = {
        let depth = 2.0 * 1.565e-3f64;
        let (n, a) = (8.0f64, 14.025e-3f64);
        // two rings (Smythe; Grover, eq. 81 for near ones): µ0 a (ln(8 a / d) - 2), and the band is as wide as the distance, so within 15 %
        1.256_637e-6 * a * n * n * ((8.0 * a / depth.hypot(1.0e-3)).ln() - 2.0)
    };
    let taken = above.alone.value - above.inductance.value;
    assert!((taken / mirror - 1.0).abs() < 0.15, "{taken} {mirror}");
    assert!(above.resistance.value > alone.resistance.value);
}

#[test]
fn a_radio_reaches_its_socket_through_a_network() {
    use super::network::{Real, Step};
    use crate::capacitor::Case;
    // a chip, 8 mm of trace, a coil in the way, a capacitor to ground, 4 mm of trace, a socket
    let nets = r#"(net 1 "GND") (net 2 "RF_OUT") (net 3 "ANT")"#;
    let pad = |number: &str, x: f64, y: f64, net: &str| {
        format!(r#"(pad "{number}" smd rect (at {x} {y}) (size 0.5 0.5) (layers "F.Cu") (net {net}))"#)
    };
    let part = |name: &str, reference: &str, x: f64, pads: &str| {
        format!(r#"(footprint "{name}" (layer "F.Cu") (at {x} 0) (property "Reference" "{reference}") {pads})"#)
    };
    let (gnd, rf, ant) = ("1 \"GND\"", "2 \"RF_OUT\"", "3 \"ANT\"");
    let chip = (2..8).map(|i| pad(&i.to_string(), -2.0, f64::from(i), gnd)).collect::<String>() + &pad("1", 0.0, 0.0, rf);
    let track = |from: f64, to: f64, net: u8| {
        format!(r#"(segment (start {from} 0) (end {to} 0) (width 0.35) (layer "F.Cu") (net {net}))"#)
    };
    let board = [
        head(0.27, nets),
        zone(1, "GND", "B.Cu", -10.0, -10.0, 30.0, 10.0),
        part("Chip", "U1", 0.0, &chip),
        track(0.0, 8.0, 2),
        part("L_0402", "L1", 8.5, &(pad("1", -0.5, 0.0, rf) + &pad("2", 0.5, 0.0, ant))),
        part("C_0402", "C1", 10.0, &(pad("1", 0.0, 0.0, ant) + &pad("2", 0.0, 1.0, gnd))),
        track(9.0, 14.0, 3),
        part("Connector_Coaxial:U.FL", "J1", 14.0, &(pad("1", 0.0, 0.0, ant) + &pad("2", 0.0, 2.0, gnd))),
        ")".into(),
    ]
    .concat();
    let layout = Layout::parse(&board).unwrap();
    let copper = Copper::new(&layout);
    let lines = Lines::new(&copper);
    let real = |part: usize| match layout.parts[part].reference.as_str() {
        "L1" => Some(Real::inductor(1.0e-9, 0.05)),
        "C1" => Some(Real::capacitor(0.3e-12, 0.1, Case::imperial("0402")?)),
        _ => None,
    };
    let radios = lines.radios(2.44e9, &real);
    assert_eq!(radios.len(), 1, "{radios:?}");
    let radio = &radios[0];
    assert!(matches!(radio.antenna.kind, Kind::Connector));
    assert_eq!(layout.parts[layout.pads[radio.pin.unwrap()].part].reference, "U1");
    let path = radio.path.as_ref().unwrap();
    let kinds: Vec<char> = path
        .steps
        .iter()
        .map(|step| match step {
            Step::Line { .. } => '-',
            Step::Series(_) => 'L',
            Step::Shunt(_) => 'C',
        })
        .collect();
    let order: String = kinds.into_iter().collect::<String>().replace("--", "-").replace("--", "-");
    assert_eq!(order, "-L-C-", "{:?}", path.steps);
    // 13 mm from middle to middle, without what lies on the pads
    assert!((11.0..13.1).contains(&path.length_mm), "{}", path.length_mm);
    // 50 Ω lines and a network that does little: most of it arrives at the socket
    let arrival = radio.air.arrival.unwrap();
    assert!(arrival.loss.value < 1.0 && arrival.return_loss.value > 10.0, "{arrival:?}");
    assert!(radio.air.loss.value > arrival.loss.value && radio.air.loss.high < 6.0, "{:?}", radio.air);
}

/// A module of 18 mm by 25.5 mm whose antenna takes the upper 6 mm, on a board with ground on both sides that begins at this height.
fn with_module(top: f64) -> String {
    let nets = r#"(net 1 "GND")"#;
    let fab = r#"(fp_rect (start -9 -12.75) (end 9 12.75) (stroke (width 0.1) (type solid)) (fill no) (layer "F.Fab"))"#;
    let pads: String = (0..14)
        .flat_map(|i| [-8.75, 8.75].map(|x| (x, -5.26 + 1.27 * f64::from(i), i)))
        .map(|(x, y, i)| {
            format!(
                r#"(pad "{}" smd rect (at {x} {y}) (size 1.5 0.9) (layers "F.Cu") (net 1 "GND"))"#,
                2 * i + i32::from(x > 0.0)
            )
        })
        .collect();
    let free = r#"(zone (net 0) (net_name "") (layers "F.Cu" "B.Cu") (keepout (tracks not_allowed) (vias not_allowed) (pads not_allowed)
        (copperpour not_allowed) (footprints not_allowed)) (polygon (pts (xy -24 -6.75) (xy 24 -6.75) (xy 24 -27.75) (xy -24 -27.75))))"#;
    let module =
        format!(r#"(footprint "RF_Module:ESP32-WROOM" (layer "F.Cu") (at 0 0) (property "Reference" "U1") {fab}{pads}{free})"#);
    let grounds = [zone(1, "GND", "F.Cu", -20.0, top, 20.0, 50.0), zone(1, "GND", "B.Cu", -20.0, top, 20.0, 50.0)].concat();
    let vias: String = (0..40)
        .map(|i| {
            format!(
                r#"(via (at {} {}) (size 0.6) (drill 0.3) (layers "F.Cu" "B.Cu") (net 1))"#,
                -18 + 4 * (i % 10),
                f64::from(i / 10).mul_add(12.0, top + 1.0)
            )
        })
        .collect();
    format!("{}{}{grounds}{vias}{module})", head(1.6, nets), edge(-20.0, top - 0.3, 20.0, 50.3))
}

#[test]
fn ground_under_the_antenna_of_a_module_costs_power() {
    let standing = |top: f64| {
        let layout = Layout::parse(&with_module(top)).unwrap();
        let copper = Copper::new(&layout);
        let found = copper.antennas();
        assert!(matches!(found[0].kind, Kind::Module), "{found:?}");
        copper.standing(&found[0], (2.4e9, 2.48e9)).unwrap()
    };
    // over the edge of the board, as its maker wants it
    let free = standing(-6.7);
    assert!(free.loss.value.abs() < 0.01 && (free.height_mm - 6.0).abs() < 0.6, "{free:?}");
    // in the middle of the ground
    let covered = standing(-30.0);
    assert!(covered.loss.value > 3.0 && covered.shift.value.abs() > 0.02, "{covered:?}");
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
