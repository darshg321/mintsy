//! The solver against textbook circuits and against solving everything at once.
use super::*;

fn resistor(a: u32, b: u32, ohms: f64) -> Edge {
    Edge::new(a, b, 1.0 / ohms, PartId(0))
}
fn drive(volts: f64, ohms: f64) -> Drive {
    Drive { volts, siemens: 1.0 / ohms, ..Drive::default() }
}
/// One pin on every net, net 0 is ground.
fn solver(nets: usize, edges: Vec<Edge>) -> Solver {
    let mut solver = Solver { edges, ..Solver::default() };
    solver.build(nets, (0..nets as u32).collect(), Some(0));
    solver.solve();
    solver
}

#[test]
fn a_ladder_matches_the_textbook() {
    // 10 V - 1k - [1] - 1k - [2] - 1k - ground, with 2k from [1] to ground
    let mut s = solver(4, vec![resistor(3, 1, 1e3), resistor(1, 2, 1e3), resistor(2, 0, 1e3), resistor(1, 0, 2e3)]);
    assert!(s.volts[1].is_nan() || s.volts[1] == 0.0);
    s.set_drive(3, drive(10.0, 1e-6));
    s.solve();
    assert!((s.volts[1] - 5.0).abs() < 1e-4, "{}", s.volts[1]);
    assert!((s.volts[2] - 2.5).abs() < 1e-4);
}

#[test]
fn a_rail_sags_when_signals_draw_current() {
    // 3.3 V behind 1 ohm feeding ten 100 ohm resistors that end in outputs
    let mut s = solver(12, (2..12).map(|n| resistor(1, n, 100.0)).collect());
    s.set_drive(1, drive(3.3, 1.0));
    s.solve();
    for pin in 2..12 {
        s.set_drive(pin, drive(0.0, 10.0));
        s.solve();
    }
    let exact = 3.3 / (1.0 + 11.0) * 11.0;
    assert!((s.volts[1] - exact).abs() < 3e-4, "{} vs {exact}", s.volts[1]);
    for pin in 2..12 {
        s.set_drive(pin, Drive::default());
        s.solve();
    }
    assert!((s.volts[1] - 3.3).abs() < 1e-3);
}

#[test]
fn islands_float_until_something_drives_them() {
    let mut s = solver(4, vec![resistor(1, 2, 10e3)]);
    assert!(s.volts[1].is_nan() && s.volts[2].is_nan() && s.volts[3].is_nan());
    s.set_drive(1, drive(3.3, 30.0));
    s.solve();
    assert!((s.volts[2] - 3.3).abs() < 1e-6);
    assert!(s.volts[3].is_nan());
    s.set_drive(1, Drive::default());
    s.solve();
    assert!(s.volts[1].is_nan() && s.volts[2].is_nan());
}

/// Every node at once, as a check on the incremental solution.
fn whole(s: &Solver) -> Vec<f64> {
    let nets = s.volts.len();
    let mut matrix = vec![0.0; nets * nets];
    let mut rhs = vec![0.0; nets];
    let gives = |net: usize| s.feeds.iter().any(|feed| feed.pin as usize == net && feed.siemens > 0.0);
    for net in 1..nets {
        let drive = &s.drives[net];
        if s.volts[net].is_nan() {
            let driven = drive.load > 0.0 || drive.siemens > 0.0 && !gives(net);
            assert!(!driven, "net {net} is driven and must not float");
            matrix[net * nets + net] = 1.0;
            continue;
        }
        let siemens = if gives(net) { 0.0 } else { drive.siemens * s.bends[net] };
        let amps = siemens * drive.volts + drive.amps;
        matrix[net * nets + net] = siemens + drive.load + if s.leaky[net] { LEAK } else { 0.0 };
        rhs[net] = amps;
    }
    for e in s.edges.iter().filter(|e| e.a != e.b && e.siemens > 0.0) {
        let floats = [e.a, e.b].map(|net| s.volts[net as usize].is_nan());
        assert_eq!(floats[0], floats[1], "connected nets float together");
        if floats[0] {
            continue;
        }
        for (net, other, emf) in [(e.a as usize, e.b as usize, e.emf), (e.b as usize, e.a as usize, -e.emf)] {
            if net != 0 {
                matrix[net * nets + net] += e.siemens;
                matrix[net * nets + other] -= e.siemens;
                rhs[net] += e.siemens * emf;
            }
        }
    }
    // an output takes from its supply what it gives to its wire
    for feed in s.feeds.iter().filter(|feed| feed.siemens > 0.0) {
        let (supply, wire) = (feed.supply as usize, feed.net as usize);
        let floats = [supply, wire].map(|net| s.volts[net].is_nan());
        assert_eq!(floats[0], floats[1], "an output floats with its supply");
        for (net, sign) in [(supply, 1.0), (wire, -1.0)].into_iter().filter(|(net, _)| *net != 0 && !floats[0]) {
            matrix[net * nets + supply] += sign * feed.siemens * feed.share;
            matrix[net * nets + wire] -= sign * feed.siemens;
        }
    }
    matrix[0] = 1.0;
    eliminate(&mut matrix, &mut rhs);
    rhs
}

#[test]
fn many_small_changes_agree_with_solving_everything_at_once() {
    // the method is exact; the tolerance that keeps signals from waking the rails costs a few of its own size in
    // these circuits, whose rails are fed through many ohms
    check_random_circuits(1e-9, 1e-5);
    check_random_circuits(TOLERANCE, 10.0 * TOLERANCE + 2.0 * FED_TOLERANCE);
}

fn check_random_circuits(tolerance: f64, error_max: f64) {
    let mut seed = 0x1234_5678_u32;
    let mut random = |below: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % below
    };
    for _ in 0..200 {
        let nets = 3 + random(20);
        let mut edges = Vec::new();
        for n in 0..nets + random(20) {
            let ohms = [0.01, 0.5, 5.0, 33.0, 1e3, 1e4, 1e5][random(7) as usize];
            let mut edge = resistor(random(nets), random(nets), ohms);
            edge.switched = n % 4 == 0;
            edges.push(edge);
        }
        let mut s = Solver { edges, ..Solver::default() };
        // some of the pins are outputs of a chip that runs from net 1
        for net in (2..nets).filter(|net| net % 3 == 0) {
            s.feed(net, 1, net, PartId(0));
        }
        s.build(nets as usize, (0..nets).collect(), Some(0));
        s.solve();
        s.tolerance = tolerance;
        for _ in 0..60 {
            let net = random(nets) as usize;
            match random(6) {
                0 => _ = s.set_drive(net, Drive::default()),
                1 => {
                    let ohms = if s.feed_of[net] != NONE { 15.0 } else { 0.05 };
                    s.set_drive(net, drive(f64::from(random(50)) / 10.0, ohms));
                }
                2 => _ = s.set_drive(net, Drive { load: f64::from(random(100)) / 50.0, ..s.asked(net) }),
                3 => {
                    let index = random(s.edges.len() as u32) as usize;
                    let siemens = [0.0, 0.02, 20.0][random(3) as usize];
                    s.set_edge(index, siemens, f64::from(random(10)) / 10.0);
                }
                _ => _ = s.set_drive(net, drive(f64::from(random(2)) * 3.3, 30.0)),
            }
            assert!(s.solve());
            for (net, (got, exact)) in s.volts.iter().zip(whole(&s)).enumerate() {
                assert!(got.is_nan() || (got - exact).abs() < error_max, "net {net}: {got} but {exact}");
            }
        }
    }
}

/// Two outputs of 3.3 V on one wire, 80 ohm up and 30 ohm down, as at 0.4 V in their data sheets. As resistors they would
/// meet at 0.90 V, between the levels of LVCMOS33 (0.8 V and 2.0 V). The transistor of the weaker one saturates at about
/// 19 mA, which the other sinks at 0.56 V.
#[test]
fn the_stronger_of_two_outputs_wins() {
    for by_edge in [false, true] {
        let edges = if by_edge { vec![resistor(1, 2, 0.001)] } else { vec![resistor(2, 0, 1e9)] };
        let mut s = Solver { edges, ..Solver::default() };
        s.build(3, if by_edge { vec![1, 2] } else { vec![1, 1] }, Some(0));
        s.set_drive(0, drive(3.3, 80.0));
        s.solve();
        assert!((s.volts[1] - 3.3).abs() < 1e-6);
        s.set_drive(1, drive(0.0, 30.0));
        s.solve();
        assert!((0.5..0.6).contains(&s.volts[1]), "{}", s.volts[1]);
        assert!((s.pin_amps(0) - 0.0187).abs() < 0.001 && (s.pin_amps(0) + s.pin_amps(1)).abs() < 2e-4, "{}", s.pin_amps(0));
        // nothing stays behind
        s.set_drive(0, Drive::default());
        s.solve();
        assert!(s.volts[1].abs() < 1e-6);
        s.set_drive(1, Drive::default());
        s.set_drive(0, drive(3.3, 80.0));
        s.solve();
        assert!((s.volts[1] - 3.3).abs() < 1e-6 && s.bends.iter().all(|bend| (bend - 1.0).abs() < 2.0 * FIGHT_CLOSE));
    }
}
