//! Boards written for the test: a trace over a plane, two beside each other.
use super::*;
use kicad::layout::Layout;

/// Two layers with 0.2 mm between them and ground on the back, no mask.
fn board(items: &str) -> Layout {
    let head = r#"(kicad_pcb (version 20241229) (general (thickness 0.27))
        (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 "") (net 1 "A") (net 2 "GND") (net 3 "B")
        (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035))
            (layer "dielectric 1" (type "core") (thickness 0.2) (epsilon_r 4.4) (loss_tangent 0.02))
            (layer "B.Cu" (type "copper") (thickness 0.035))))"#;
    let ground = r#"(zone (net 2) (net_name "GND") (layer "B.Cu") (polygon (pts (xy -10 -10) (xy 120 -10) (xy 120 10) (xy -10 10)))
        (filled_polygon (layer "B.Cu") (pts (xy -10 -10) (xy 120 -10) (xy 120 10) (xy -10 10))))"#;
    Layout::parse(&format!("{head}{ground}{items})")).unwrap()
}

fn pad(reference: &str, x: f64, y: f64, net: &str) -> String {
    format!(
        r#"(footprint "P" (layer "F.Cu") (at {x} {y}) (property "Reference" "{reference}")
            (pad "1" smd circle (at 0 0) (size 0.4 0.4) (layers "F.Cu") (net {net})))"#
    )
}

fn track(from: (f64, f64), to: (f64, f64), net: u8) -> String {
    let ((a, b), (c, d)) = (from, to);
    format!(r#"(segment (start {a} {b}) (end {c} {d}) (width 0.35) (layer "F.Cu") (net {net}))"#)
}

/// 100 mm of net A, and net B beside it with this gap.
fn two(gap: f64) -> String {
    let y = 0.35 + gap;
    let pads = [
        pad("A1", 0.0, 0.0, "1 \"A\""),
        pad("A2", 100.0, 0.0, "1 \"A\""),
        pad("B1", 0.0, y, "3 \"B\""),
        pad("B2", 100.0, y, "3 \"B\""),
    ];
    [pads.concat(), track((0.0, 0.0), (100.0, 0.0), 1), track((0.0, y), (100.0, y), 3)].concat()
}

fn highest(volts: &[f32]) -> f64 {
    f64::from(volts.iter().copied().fold(f32::NEG_INFINITY, f32::max))
}

#[test]
fn a_trace_delays_and_rings() {
    let layout =
        board(&[pad("A1", 0.0, 0.0, "1 \"A\""), pad("A2", 100.0, 0.0, "1 \"A\""), track((0.0, 0.0), (100.0, 0.0), 1)].concat());
    let copper = Copper::new(&layout);
    let lines = Lines::new(&copper);
    let [one, two] = ["A1", "A2"].map(|name| copper.pad(name, "1").unwrap());
    let wiring = Wiring::new(&lines, &[copper.net("A").unwrap()], &[], &[]);
    let stretch = copper.around(0)[0];
    let line = lines.of(0, &stretch).unwrap().wave;
    // about 50 Ω and 6 ns/m; the pads are part of the line's ends
    assert!((line.z0 - 50.0).abs() < 3.0, "{}", line.z0);
    let answer = wiring.answer(one, 10.0, 0.5e-9, &[]).unwrap();
    let seen = answer.crossings(two, 0.0, 3.3, 0.8, 2.0).unwrap();
    // the first wave is 2·3.3·50/60 = 5.5 V high: it reaches 2 V after 36 % of the edge
    let delay = 0.0996 * line.delay + 0.5e-9 * 2.0 / (2.0 * 3.3 * line.z0 / (line.z0 + 10.0));
    assert!((seen.first.unwrap() - delay).abs() < 30e-12, "{:?} {delay}", seen.first);
    assert!((seen.highest - 5.5).abs() < 0.1, "{}", seen.highest);
    // the first way back ends at 5.5·(1 - 2/3) = 1.83 V, above the lower threshold: one edge
    assert_eq!(seen.count, 1);
    // with a receiver that takes everything below 2 V as low, it is seen as three
    assert_eq!(answer.crossings(two, 0.0, 3.3, 1.95, 2.0).unwrap().count, 3);
    // a source as strong as the line rings no more
    let calm = wiring.answer(one, line.z0, 0.5e-9, &[]).unwrap();
    assert!((highest(&calm.pads[1].volts) - 1.0).abs() < 0.02);
}

#[test]
fn a_series_resistor_joins_two_nets() {
    let items = [pad("A1", 0.0, 0.0, "1 \"A\""), pad("A2", 2.0, 0.0, "1 \"A\""), track((0.0, 0.0), (2.0, 0.0), 1)].concat();
    let more = [pad("B1", 3.0, 0.0, "3 \"B\""), pad("B2", 90.0, 0.0, "3 \"B\""), track((3.0, 0.0), (90.0, 0.0), 3)].concat();
    let layout = board(&[items, more].concat());
    let copper = Copper::new(&layout);
    let lines = Lines::new(&copper);
    let pads = ["A1", "A2", "B1", "B2"].map(|name| copper.pad(name, "1").unwrap());
    let series = [Series { a: pads[1], b: pads[2], element: Element::Resistor(40.0) }];
    let pins = [Pin { pad: pads[3], farad: 5e-12, ohms: None }];
    let nets = [copper.net("A").unwrap(), copper.net("B").unwrap()];
    let answer = Wiring::new(&lines, &nets, &pins, &series).answer(pads[0], 10.0, 0.5e-9, &[]).unwrap();
    let end = answer.pads.iter().find(|arrival| arrival.pad == pads[3]).unwrap();
    // 10 + 40 Ω match the line: hardly any overshoot, and the full volt at the end
    assert!(highest(&end.volts) < 1.06, "{}", highest(&end.volts));
    assert!((end.volts.last().unwrap() - 1.0).abs() < 0.01);
}

#[test]
fn neighbours_get_their_share() {
    let layout = board(&two(0.2));
    let copper = Copper::new(&layout);
    let lines = Lines::new(&copper);
    let pads = ["A1", "A2", "B1", "B2"].map(|name| copper.pad(name, "1").unwrap());
    let nets = [copper.net("A").unwrap(), copper.net("B").unwrap()];
    let pair = lines.pair(0, &copper.around(0)[0], nets[1]).unwrap();
    // everything matched, so that the textbook case is there: the near end has a flat top of Kb for twice the delay, the far end a spike
    let ends = |pad: usize| Pin { pad, farad: 0.0, ohms: Some(50.0) };
    let wiring = Wiring::new(&lines, &nets, &[ends(pads[1]), ends(pads[2]), ends(pads[3])], &[]);
    let rise = 0.2e-9;
    let answer = wiring.answer(pads[0], 50.0, rise, &[]).unwrap();
    let [near, far] = [pads[2], pads[3]].map(|pad| answer.victims.iter().find(|arrival| arrival.pad == pad).unwrap());
    let (backward, forward) = (0.5 * pair.backward(), 0.5 * pair.forward() * 0.0996 / rise);
    assert!(backward > 0.01 && backward < 0.05, "{backward}");
    let middle = f64::from(near.volts[(0.6e-9 / answer.step) as usize]);
    assert!((middle / backward - 1.0).abs() < 0.05, "{middle} instead of {backward}");
    let lowest = f64::from(far.volts.iter().copied().fold(0.0, f32::min));
    assert!(forward < 0.0 && (lowest / forward - 1.0).abs() < 0.15, "{lowest} instead of {forward}");
    // farther away there is less
    let apart = board(&two(1.0));
    let copper = Copper::new(&apart);
    let lines = Lines::new(&copper);
    let wiring = Wiring::new(&lines, &nets, &[ends(pads[1]), ends(pads[2]), ends(pads[3])], &[]);
    let less = wiring.answer(pads[0], 50.0, rise, &[]).unwrap();
    assert!(highest(&less.victims[0].volts) < 0.3 * highest(&near.volts));
}

#[test]
fn both_ways_of_holding_a_neighbour_at_once_are_those_one_by_one() {
    let layout = board(&two(0.2));
    let copper = Copper::new(&layout);
    let lines = Lines::new(&copper);
    let pads = ["A1", "A2", "B1", "B2"].map(|name| copper.pad(name, "1").unwrap());
    let pins = pads.map(|pad| Pin { pad, farad: 5e-12, ohms: None });
    let wiring = Wiring::new(&lines, &[copper.net("A").unwrap(), copper.net("B").unwrap()], &pins, &[]);
    let (held, loose) = ([(pads[2], 30.0)], [(pads[3], 10e3)]);
    let (firm, free) = wiring.answer_with(pads[0], 30.0, 1e-9, &held, &loose).unwrap();
    let [one, other] = [&held, &loose].map(|held| wiring.answer(pads[0], 30.0, 1e-9, held).unwrap());
    assert!(firm.pads == one.pads && firm.victims == one.victims && free == other.victims);
    assert!(!free.is_empty() && free != firm.victims);
}

#[test]
fn crosstalk_as_in_ngspice() {
    // 100 mm of 300 nH/m, 120 pF/m, coupled by 45 nH/m and 12 pF/m, 50 Ω at all ends, an edge of 200 ps; ngspice 42 with 200 cells gives a flat
    // 31.4 mV at the near end and 41 mV downwards at the far end, which the cells of the ladder make some percent sharper than a line would
    let wire = Wire { a: 0, b: 1, z0: 50.0, delay: 0.6e-9, ohms: 0.0, area: [0.0; 2] };
    let group = |first: usize| Group {
        circuit: Circuit { nodes: 2, wires: vec![wire], lumps: Vec::new() },
        pads: vec![(first, 0), (first + 1, 1)],
        holds: vec![(0, 50.0, first), (1, 50.0, first + 1)],
    };
    let wiring = Wiring {
        groups: vec![group(0), group(2)],
        pads: (0..4).map(|pad| (pad, (pad / 2, pad % 2))).collect(),
        nets: (0..4).map(|pad| (pad, pad / 2)).collect(),
        couplings: vec![Coupling { one: (0, 0), other: (1, 0), turned: false, farad: 1.2e-12, henry: 4.5e-9, delay: 0.6e-9 }],
    };
    let answer = wiring.answer(0, 50.0, 200e-12, &[]).unwrap();
    let [near, far] = [2, 3].map(|pad| answer.victims.iter().find(|arrival| arrival.pad == pad).unwrap());
    let at = |time: f64| f64::from(near.volts[(time / answer.step) as usize]);
    for time in [0.3e-9, 0.6e-9, 0.9e-9, 1.1e-9] {
        assert!((at(time) / 0.0314 - 1.0).abs() < 0.02, "{}", at(time));
    }
    assert!(at(1.5e-9).abs() < 1e-3);
    let lowest = f64::from(far.volts.iter().copied().fold(0.0, f32::min));
    assert!((lowest / -0.041 - 1.0).abs() < 0.12, "{lowest}");
    // drawn the other way round, the ends change places
    let turned = Wiring { couplings: vec![Coupling { turned: true, ..wiring.couplings[0] }], ..wiring };
    let answer = turned.answer(0, 50.0, 200e-12, &[]).unwrap();
    let other = answer.victims.iter().find(|arrival| arrival.pad == 3).unwrap();
    assert!((f64::from(other.volts[(0.6e-9 / answer.step) as usize]) / 0.0314 - 1.0).abs() < 0.02);
}

#[test]
fn a_line_that_is_let_go_rises_by_its_resistor() {
    let layout = board(&two(0.2));
    let copper = Copper::new(&layout);
    let lines = Lines::new(&copper);
    let pads = ["A1", "A2", "B1"].map(|name| copper.pad(name, "1").unwrap());
    let nets = [copper.net("A").unwrap(), copper.net("B").unwrap()];
    let pins = [Pin { pad: pads[1], farad: 20e-12, ohms: None }];
    let wiring = Wiring::new(&lines, &nets, &pins, &[]);
    let answer = wiring.answer(pads[0], 10e3, 0.0, &[]).unwrap();
    // R·C with the capacitance of the trace: from 10 to 90 % it takes 2.2 of that
    let line = lines.of(0, &copper.around(0)[0]).unwrap().wave;
    let charge = 10e3 * (20e-12 + line.capacitance * 0.0996);
    let seen = answer.crossings(pads[1], 0.0, 1.0, 0.05, 1.0 - (-1.0_f64).exp()).unwrap();
    assert!((seen.first.unwrap() / charge - 1.0).abs() < 0.02, "{:?} {charge}", seen.first);
    assert!(answer.pads[1].volts.last().unwrap() > &0.999);
    // a neighbour that somebody holds hears less than one that floats
    let loud = |held: &[(usize, f64)]| highest(&wiring.answer(pads[0], 30.0, 1e-9, held).unwrap().victims[0].volts);
    assert!(loud(&[(pads[2], 30.0)]) < 0.7 * loud(&[]));
}

#[test]
fn a_pair_with_its_termination_has_an_open_eye() {
    // two traces of 100 mm side by side; 100 ps edges and bits of 2 ns, first with 50 Ω at the ends and then without anything
    let layout = board(&two(0.2));
    let copper = Copper::new(&layout);
    let lines = Lines::new(&copper);
    let nets = [copper.net("A").unwrap(), copper.net("B").unwrap()];
    let pad = |reference: &str| copper.pad(reference, "1").unwrap();
    let pins: Vec<Pin> = ["A1", "A2", "B1", "B2"].map(|name| Pin { pad: pad(name), farad: 0.5e-12, ohms: None }).to_vec();
    let wiring = Wiring::new(&lines, &nets, &pins, &[]);
    let look = |held: &[(usize, f64)]| {
        wiring.pair_eye((pad("A1"), pad("B1")), (pad("A2"), pad("B2")), 50.0, 100e-12, held, 2e-9).unwrap()
    };
    let ended = look(&[(pad("A2"), 50.0), (pad("B2"), 50.0)]);
    assert!(ended.height > 0.9 && ended.width > 0.85, "{ended:?}");
    // drivers of 10 Ω into an open end: the echoes stand against the bits
    let bare = wiring.pair_eye((pad("A1"), pad("B1")), (pad("A2"), pad("B2")), 10.0, 100e-12, &[], 0.7e-9).unwrap();
    assert!(bare.height < 0.5, "{bare:?}");
}

#[test]
fn a_trace_on_the_next_layer_is_disturbed() {
    // three layers with 0.2 mm between them, ground at the back: 60 mm of A at the front, and of B behind it, drawn the other way around
    let head = r#"(kicad_pcb (version 20241229) (general (thickness 0.5))
        (layers (0 "F.Cu" signal) (4 "In1.Cu" signal) (2 "B.Cu" signal)) (net 0 "") (net 1 "A") (net 2 "GND") (net 3 "B")
        (setup (stackup (layer "F.Cu" (type "copper") (thickness 0.035)) (layer "dielectric 1" (type "core") (thickness 0.2) (epsilon_r 4.4) (loss_tangent 0.02))
            (layer "In1.Cu" (type "copper") (thickness 0.035)) (layer "dielectric 2" (type "prepreg") (thickness 0.2) (epsilon_r 4.4) (loss_tangent 0.02))
            (layer "B.Cu" (type "copper") (thickness 0.035))))
        (zone (net 2) (net_name "GND") (layer "B.Cu") (polygon (pts (xy -10 -10) (xy 70 -10) (xy 70 10) (xy -10 10)))
        (filled_polygon (layer "B.Cu") (pts (xy -10 -10) (xy 70 -10) (xy 70 10) (xy -10 10))))"#;
    let through = |reference: &str, x: f64, y: f64, net: &str| {
        format!(
            r#"(footprint "P" (layer "F.Cu") (at {x} {y}) (property "Reference" "{reference}") (pad "1" thru_hole circle (at 0 0) (size 0.4 0.4) (drill 0.2) (layers "*.Cu") (net {net})))"#
        )
    };
    let behind = |y: f64| format!(r#"(segment (start 61 {y}) (end -1 {y}) (width 0.2) (layer "In1.Cu") (net 3))"#);
    let disturbance = |y: f64| {
        let parts = [
            pad("A1", 0.0, 0.0, "1 \"A\""),
            pad("A2", 60.0, 0.0, "1 \"A\""),
            through("B1", 61.0, y, "3 \"B\""),
            through("B2", -1.0, y, "3 \"B\""),
        ];
        let layout =
            Layout::parse(&format!("{head}{}{}{})", parts.concat(), track((0.0, 0.0), (60.0, 0.0), 1), behind(y))).unwrap();
        let copper = Copper::new(&layout);
        let lines = Lines::new(&copper);
        let nets = [copper.net("A").unwrap(), copper.net("B").unwrap()];
        let pads = ["A1", "A2", "B1", "B2"].map(|name| copper.pad(name, "1").unwrap());
        let pins = pads.map(|pad| Pin { pad, farad: 1e-12, ohms: None });
        let wiring = Wiring::new(&lines, &nets, &pins, &[]);
        let answer = wiring.answer(pads[0], 30.0, 0.5e-9, &[(pads[2], 50.0)]).unwrap();
        let most = |victim: &Arrival| victim.volts.iter().fold(0.0f32, |most, volts| most.max(volts.abs()));
        answer.victims.iter().map(most).fold(0.0, f32::max)
    };
    // right behind it a good part of the edge, some millimetres aside next to nothing
    let (behind, aside) = (disturbance(0.0), disturbance(3.0));
    assert!(behind > 0.08 && behind < 0.8 && aside < 0.02, "{behind} {aside}");
}

#[test]
#[ignore = "times the board file named by BOARD"]
fn how_long_a_board_takes() {
    let start = std::time::Instant::now();
    let layout = Layout::load(std::path::Path::new(&std::env::var("BOARD").unwrap())).unwrap();
    println!("read {:?}", start.elapsed());
    let copper = Copper::new(&layout);
    println!("copper {:?}", start.elapsed());
    let lines = Lines::new(&copper);
    // all nets without areas
    let nets: Vec<usize> =
        (1..layout.nets.len()).filter(|net| copper.nets[*net].areas.is_empty() && !copper.nets[*net].tracks.is_empty()).collect();
    for net in &nets {
        for track in &copper.nets[*net].tracks {
            lines.around(*track);
        }
    }
    println!("around, on one processor {:?}", start.elapsed());
    lines.prepare(&nets);
    println!("{} sections {:?}", lines.sections(), start.elapsed());
    let wiring = Wiring::new(&lines, &nets, &[], &[]);
    println!("{} nets, {} couplings {:?}", nets.len(), wiring.couplings.len(), start.elapsed());
}
