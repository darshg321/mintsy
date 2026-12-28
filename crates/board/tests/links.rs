//! Fast links, such as those to an HDMI monitor: clocks and bits that are not told edge by edge, through the public API.
use board::{BoardSpec, Clock, Ctx, Fabric, Part, PartSpec, PinId, PinSpec, Stream, TraceEvent};
use serde_json::{Value, json};
use std::rc::Rc;

/// Takes what comes as clocks and streams.
#[derive(Default)]
struct Ear {
    clocks: Vec<Option<f64>>,
    bits: Vec<u64>,
}
impl Part for Ear {
    fn start(&mut self, ctx: &mut Ctx) {
        if let Some(pin) = ctx.pin("IN") {
            ctx.take_stream(pin, true);
        }
    }
    fn on_clock(&mut self, _ctx: &mut Ctx, _pin: PinId, clock: Option<&Clock>) {
        self.clocks.push(clock.map(Clock::hz));
    }
    fn on_stream(&mut self, _ctx: &mut Ctx, _pin: PinId, bits: &Rc<Stream>) {
        self.bits.extend(&bits.words);
    }
    fn describe(&self) -> Value {
        json!({ "clocks": self.clocks, "bits": self.bits })
    }
}

/// A processor that sends to an ear behind a capacitor.
fn link(farads: f64) -> (Fabric, PinId) {
    let part = |reference: &str, model: &str, params: Value, pins: &[(&str, &str)]| PartSpec {
        reference: reference.into(),
        model: model.into(),
        params: params.as_object().cloned().unwrap_or_default(),
        pins: pins
            .iter()
            .map(|(name, net)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) })
            .collect(),
        ..PartSpec::default()
    };
    let parts = vec![
        part("U1", "MCU", json!({}), &[("A", "NEAR"), ("GND", "GND")]),
        part("C1", "Capacitor", json!({ "farads": farads }), &[("1", "NEAR"), ("2", "FAR")]),
        part("X1", "Ear", json!({}), &[("IN", "FAR")]),
    ];
    let nets = ["NEAR", "FAR", "GND"].map(String::from).to_vec();
    let spec = BoardSpec { name: "test".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
    let models = |spec: &PartSpec| (spec.model == "Ear").then(|| Box::<Ear>::default() as Box<dyn Part>);
    let mut fabric = Fabric::new(&spec, models).expect("board builds");
    let [ground, pin] = ["GND", "A"].map(|name| fabric.pin_of(fabric.processors()[0], name).expect("pin"));
    fabric.drive(ground, 0.0, 0.05);
    (fabric, pin)
}

#[test]
fn bits_and_clocks_pass_small_coupling_capacitors() {
    // 22 nF into 50 Ohm cuts at 145 kHz, 100 pF at 32 MHz
    for (farads, passes) in [(100e-9, true), (22e-9, true), (1e-10, false)] {
        let (mut fabric, pin) = link(farads);
        assert_eq!(fabric.takes_stream(pin), passes, "{farads}");
        let clock = Clock { start: 0, rising: true, hertz: 25_000_000, divider: 1 };
        fabric.send_clock(pin, 3.3, clock);
        fabric.send_stream(pin, Stream { clock, first: 0, count: 8, words: vec![0x5A] });
        let heard = fabric.describe()["parts"]["X1"]["state"].clone();
        let expected = if passes { json!({ "clocks": [25e6], "bits": [0x5A] }) } else { json!({ "clocks": [], "bits": [] }) };
        assert_eq!(heard, expected, "{farads}");
    }
}

#[test]
fn a_trace_begins_with_the_clocks_that_run() {
    let (mut fabric, pin) = link(22e-9);
    let clock = Clock { start: 0, rising: true, hertz: 25_000_000, divider: 1 };
    fabric.send_clock(pin, 3.3, clock);
    fabric.advance_to(1_000);
    fabric.set_trace(true);
    let seen = fabric.take_trace();
    let is_it = |event: &TraceEvent| matches!(event, TraceEvent::Clock { ns: 1_000, clock: Some(own), .. } if *own == clock);
    assert_eq!(seen.iter().filter(|event| is_it(event)).count(), 1, "{seen:?}");
}
