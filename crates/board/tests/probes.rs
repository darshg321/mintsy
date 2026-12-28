//! The probe of an oscilloscope on a net.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Fabric, PartSpec, PinSpec};

#[test]
fn a_probe_sees_every_voltage_with_its_time() {
    let pin = |name: &str, net: &str| PinSpec { number: name.into(), name: name.into(), net: Some(net.into()) };
    let part = |reference: &str, model: &str, pins: Vec<PinSpec>| PartSpec {
        reference: reference.into(),
        model: model.into(),
        params: serde_json::json!({ "ohms": 1000 }).as_object().unwrap().clone(),
        pins,
        ..PartSpec::default()
    };
    let spec = BoardSpec {
        name: "probes".into(),
        nets: ["GND", "IN", "MID"].map(String::from).to_vec(),
        parts: vec![
            part("U1", "MCU", vec![pin("OUT", "IN")]),
            part("R1", "Resistor", vec![pin("1", "IN"), pin("2", "MID")]),
            part("R2", "Resistor", vec![pin("1", "MID"), pin("2", "GND")]),
        ],
        processors: vec!["U1".into()],
        ..BoardSpec::default()
    };
    let mut board = Fabric::new(&spec, |_| None).unwrap();
    let out = board.pin_of(board.processors()[0], "OUT").unwrap();
    let middle = board.net_of(board.pin_of(board.part("R1").unwrap(), "2").unwrap()).unwrap();
    board.probe(middle, true);
    for (at, volts) in [(1000, 3.0), (2000, 3.0), (3000, 1.0)] {
        board.advance_to(at);
        board.drive(out, volts, 1e-3);
    }
    let seen: Vec<_> = board.take_samples().iter().map(|sample| (sample.ns, sample.volts.map(|v| (v * 1e3).round()))).collect();
    assert_eq!(seen, [(0, Some(0.0)), (1000, Some(1500.0)), (3000, Some(500.0))]);
    board.probe(middle, false);
    board.drive(out, 2.0, 1e-3);
    assert!(board.take_samples().is_empty() && board.samples_dropped() == 0);
}
