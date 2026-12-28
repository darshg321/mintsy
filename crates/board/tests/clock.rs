//! Clocks that run by themselves, through the public API.
use board::{BoardSpec, Clock, Ctx, Fabric, Level, Part, PartSpec, PinEvent, PinId, PinSpec};
use serde_json::{Value, json};

const MEGA: Clock = Clock { start: 0, rising: true, hertz: 1_000_000, divider: 1 };

/// Counts what arrives at `IN`; sends or stops a clock on `OUT` when told to.
#[derive(Default)]
struct Probe {
    out: Option<PinId>,
    levels: u32,
    clocks: Vec<f64>,
}
impl Part for Probe {
    fn start(&mut self, ctx: &mut Ctx) {
        self.out = ctx.pin("OUT");
        if let (Some(vcc), Some(gnd)) = (ctx.pin("VCC"), ctx.pin("GND")) {
            ctx.require_power(vcc, gnd, 2.7, 3.6);
        }
    }
    fn on_level(&mut self, _ctx: &mut Ctx, _pin: PinId, _level: Level) {
        self.levels += 1;
    }
    fn on_clock(&mut self, _ctx: &mut Ctx, _pin: PinId, clock: Option<&Clock>) {
        self.clocks.push(clock.map_or(0.0, Clock::hz));
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match (key, self.out, ctx.pin("IN")) {
            ("clock", Some(out), _) => ctx.send_clock(out, Clock { start: ctx.now(), ..MEGA }),
            ("edges", _, Some(input)) => ctx.want_edges(input, value == &json!(true)),
            _ => return Err(format!("no setting named {key}")),
        }
        Ok(())
    }
    fn describe(&self) -> Value {
        json!({ "levels": self.levels, "clocks": self.clocks })
    }
}

fn part(reference: &str, model: &str, params: &Value, pins: &[(&str, &str)]) -> PartSpec {
    let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
    PartSpec {
        reference: reference.into(),
        model: model.into(),
        params: params.as_object().cloned().unwrap_or_default(),
        pins: pins.iter().map(pin).collect(),
        ..PartSpec::default()
    }
}
/// U1 (the MCU) - R1 100R - U2; U3 can send on the same wire.
fn bench() -> Fabric {
    let parts = vec![
        part("U1", "MCU", &json!({}), &[("CK", "A"), ("VCC", "VCC"), ("GND", "GND"), ("X", "RAIL")]),
        part("R1", "Resistor", &json!({ "ohms": 100.0 }), &[("1", "A"), ("2", "B")]),
        part("U2", "Probe", &json!({}), &[("IN", "B"), ("VCC", "VCC"), ("GND", "GND")]),
        part("U3", "Probe", &json!({}), &[("OUT", "B"), ("VCC", "VCC"), ("GND", "GND")]),
    ];
    let nets = ["A", "B", "GND", "RAIL", "VCC"].map(String::from).to_vec();
    let spec = BoardSpec { name: "test".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
    let models = |spec: &PartSpec| (spec.model == "Probe").then(|| Box::<Probe>::default() as Box<dyn Part>);
    let mut fabric = Fabric::new(&spec, models).expect("board builds");
    let pins = ["GND", "VCC"].map(|name| pin(&fabric, name));
    fabric.drive(pins[0], 0.0, 0.05);
    fabric.drive(pins[1], 3.3, 0.05);
    fabric
}
fn pin(fabric: &Fabric, name: &str) -> PinId {
    fabric.pin_of(fabric.processors()[0], name).expect("pin")
}
fn events(fabric: &mut Fabric) -> Vec<PinEvent> {
    fabric.take_events(fabric.processors()[0])
}
fn state(fabric: &Fabric, part: &str) -> Value {
    fabric.describe()["parts"][part]["state"].clone()
}

#[test]
fn edges_do_not_drift() {
    // 30 MHz: 33.3 ns per period, and still on time after a minute
    let clock = Clock { start: 1000, rising: true, hertz: 60_000_000, divider: 2 };
    assert_eq!(clock.hz(), 30e6);
    assert_eq!([0, 1, 2, 3, 6].map(|n| clock.edge(n)), [1000, 1016, 1033, 1050, 1100]);
    assert_eq!(clock.edge(60 * 60_000_000), 60_000_001_000);
    // counting agrees with walking from edge to edge, for a divider that never comes out even
    let clock = Clock { start: 5, rising: false, hertz: 60_000_000, divider: 14 };
    let (mut time, mut count, mut high) = (0, 0, true);
    for now in 0..20_000 {
        while clock.edge(count) <= now {
            (count, high) = (count + 1, !high);
        }
        assert_eq!((clock.edges_until(now), clock.level_at(now)), (count, high), "at {now}");
    }
    for _ in 0..1000 {
        let (next, level) = clock.next_edge(time);
        assert!(next > time && clock.level_at(next) == level && clock.level_at(next - 1) != level, "after {time}");
        time = next;
    }
    let still = Clock { hertz: 0, ..clock };
    assert_eq!((still.edges_until(1 << 40), still.next_edge(9)), (0, (u64::MAX, false)));
}

#[test]
fn a_clock_is_announced_once_and_ends_when_the_pin_is_driven() {
    let mut fabric = bench();
    let pin = pin(&fabric, "CK");
    fabric.drive(pin, 0.0, 30.0);
    let before = state(&fabric, "U2")["levels"].clone();
    fabric.send_clock(pin, 3.3, MEGA);
    fabric.advance_to(1_000_000);
    assert_eq!(state(&fabric, "U2"), json!({ "levels": before, "clocks": [1e6] }), "through the resistor, without edges");
    fabric.send_clock(pin, 3.3, Clock { divider: 4, ..MEGA });
    fabric.drive(pin, 0.0, 30.0);
    assert_eq!(state(&fabric, "U2")["clocks"], json!([1e6, 250e3, 0.0]));
    fabric.drive(pin, 3.3, 30.0);
    assert_eq!(state(&fabric, "U2")["clocks"].as_array().map(Vec::len), Some(3), "it ends once");
}

#[test]
fn a_part_that_counts_gets_every_edge() {
    let mut fabric = bench();
    let pin = pin(&fabric, "CK");
    fabric.drive(pin, 0.0, 30.0);
    fabric.send_clock(pin, 3.3, Clock { start: 500, ..MEGA });
    fabric.advance_to(10_000);
    let count = |fabric: &Fabric| state(fabric, "U2")["levels"].as_u64().unwrap_or(0);
    let before = count(&fabric);
    fabric.set("U2", "edges", &json!(true)).expect("setting");
    let joined = count(&fabric) - before;
    fabric.advance_to(110_000);
    // edges at 500 + n * 500 ns, so 20 of them at 10 us: the wire is low, as it was at rest
    assert_eq!((joined, count(&fabric) - before - joined), (0, 200));
    fabric.set("U2", "edges", &json!(false)).expect("setting");
    fabric.advance_to(200_000);
    assert_eq!(count(&fabric) - before, 200);
    // once more, then the end of the clock leaves nothing behind
    fabric.set("U2", "edges", &json!(true)).expect("setting");
    fabric.drive(pin, 0.0, 30.0);
    let end = count(&fabric);
    fabric.advance_to(300_000);
    assert_eq!((count(&fabric), fabric.next_event()), (end, None));
}

#[test]
fn a_part_clocks_the_processor() {
    let mut fabric = bench();
    let pin = pin(&fabric, "CK");
    events(&mut fabric);
    fabric.advance_to(700);
    fabric.set("U3", "clock", &Value::Null).expect("setting");
    let clock = Clock { start: 700, ..MEGA };
    assert_eq!(fabric.clock(pin), Some(clock));
    assert!(events(&mut fabric).iter().any(|e| matches!(e, PinEvent::Clock { clock: Some(c), .. } if *c == clock)));
    assert_eq!([699, 700, 1199, 1200, 1700].map(|at| fabric.sample(pin, at)), {
        use Level::{High, Low};
        [Low, High, High, Low, High]
    });
    // its supply goes away
    let vcc = self::pin(&fabric, "VCC");
    fabric.drive(vcc, 0.0, 0.05);
    assert_eq!(fabric.clock(pin), None);
    assert!(events(&mut fabric).iter().any(|e| matches!(e, PinEvent::Clock { clock: None, .. })));
}

#[test]
fn a_shorted_wire_carries_no_clock() {
    let mut fabric = bench();
    let vcc = self::pin(&fabric, "VCC");
    fabric.send_clock(vcc, 3.3, MEGA);
    assert!(fabric.findings().iter().any(|f| f.brief() == "conflict U1 VCC") && fabric.clock(vcc).is_none());
}
