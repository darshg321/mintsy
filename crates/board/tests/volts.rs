//! Parts that need the voltage of a wire and not only its level.
use board::{BoardSpec, Ctx, Fabric, Part, PartSpec, PinId, PinSpec};
use serde_json::{Value, json};

/// Keeps what it is told: when, at which pin, and the voltages of both inputs at that moment.
#[derive(Default)]
struct Watcher {
    told: Vec<Value>,
}

impl Part for Watcher {
    fn start(&mut self, ctx: &mut Ctx) {
        if let (Some(vcc), Some(gnd)) = (ctx.pin("VCC"), ctx.pin("GND")) {
            ctx.require_power(vcc, gnd, 2.7, 3.6);
        }
        ["A", "B"].iter().filter_map(|name| ctx.pin(name)).collect::<Vec<_>>().into_iter().for_each(|pin| ctx.watch_volts(pin));
    }
    fn on_volts(&mut self, ctx: &mut Ctx, pin: PinId, volts: Option<f64>) {
        let millivolts = |volts: Option<f64>| volts.map(|volts| (volts * 1000.0).round());
        let both = ["A", "B"].map(|name| ctx.pin(name).and_then(|pin| millivolts(ctx.volts(pin))));
        let name = if ctx.pin("A") == Some(pin) { "A" } else { "B" };
        self.told.push(json!([ctx.at(), name, millivolts(volts), both]));
    }
    fn describe(&self) -> Value {
        json!(self.told)
    }
}

/// X reaches A through 1k with 1k to ground, and B through 3k with nothing else. C is on a wire of its own.
fn bench() -> Fabric {
    let part = |reference: &str, model: &str, ohms: f64, pins: &[(&str, &str)]| {
        let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
        let mut part = PartSpec { reference: reference.into(), model: model.into(), ..PartSpec::default() };
        part.pins = pins.iter().map(pin).collect();
        part.params.insert("ohms".into(), json!(ohms));
        part
    };
    let parts = vec![
        part("U1", "MCU", 0.0, &[("X", "X"), ("Y", "Y"), ("VCC", "VCC"), ("GND", "GND")]),
        part("U2", "Watcher", 0.0, &[("A", "A"), ("B", "B"), ("C", "Y"), ("VCC", "VCC"), ("GND", "GND")]),
        part("R1", "Resistor", 1000.0, &[("1", "X"), ("2", "A")]),
        part("R2", "Resistor", 1000.0, &[("1", "A"), ("2", "GND")]),
        part("R3", "Resistor", 3000.0, &[("1", "X"), ("2", "B")]),
    ];
    let nets = ["A", "B", "GND", "VCC", "X", "Y"].map(String::from).to_vec();
    let spec = BoardSpec { name: "test".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
    let models = |spec: &PartSpec| (spec.model == "Watcher").then(|| Box::<Watcher>::default() as Box<dyn Part>);
    let mut fabric = Fabric::new(&spec, models).expect("board builds");
    drive(&mut fabric, "GND", 0.0);
    fabric
}
fn drive(fabric: &mut Fabric, name: &str, volts: f64) {
    let pin = fabric.pin_of(fabric.processors()[0], name).expect("pin");
    fabric.drive(pin, volts, 0.05);
}
/// What it was told since the last look.
fn told(fabric: &Fabric, seen: &mut usize) -> Vec<Value> {
    let all = fabric.describe()["parts"]["U2"]["state"].as_array().cloned().unwrap_or_default();
    all[std::mem::replace(seen, all.len())..].to_vec()
}

#[test]
fn voltages_arrive_together_and_only_when_they_change() {
    let (mut fabric, mut seen) = (bench(), 0);
    drive(&mut fabric, "X", 1.0);
    assert_eq!(told(&fabric, &mut seen), [] as [Value; 0], "without power a chip hears nothing");
    drive(&mut fabric, "VCC", 3.3);
    told(&fabric, &mut seen);

    fabric.advance_to(500);
    drive(&mut fabric, "X", 0.4);
    // both are below any logic threshold, and each is told with the other already settled
    let mut news = told(&fabric, &mut seen);
    news.sort_by_key(|entry| entry[1].to_string());
    assert_eq!(news, [json!([500, "A", 200.0, [200.0, 400.0]]), json!([500, "B", 400.0, [200.0, 400.0]])]);

    drive(&mut fabric, "X", 0.4);
    drive(&mut fabric, "Y", 3.3);
    assert_eq!(told(&fabric, &mut seen), [] as [Value; 0], "nothing new on the watched wires");

    let pin = fabric.pin_of(fabric.processors()[0], "X").expect("pin");
    fabric.release(pin);
    let news = told(&fabric, &mut seen);
    assert!(news.iter().any(|entry| entry[1] == "B" && entry[2] == 0.0), "R1 to R3 pull it to ground: {news:?}");
}
