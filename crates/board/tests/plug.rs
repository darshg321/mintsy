//! Plug-ins are pulled out and put in while the board runs.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Branch, Ctx, Fabric, I2cResult, I2cTarget, Level, Part, PartSpec, PinId, PinSpec};
use serde_json::{Value, json};

/// "VCC=+3V3"
fn part(reference: &str, model: &str, external: bool, params: &Value, pins: &[&str]) -> PartSpec {
    let pin = |(index, text): (usize, &&str)| {
        let (name, net) = text.split_once('=').expect("pin=net");
        PinSpec { number: (index + 1).to_string(), name: name.into(), net: Some(net.into()) }
    };
    PartSpec {
        reference: reference.into(),
        model: model.into(),
        external,
        params: params.as_object().cloned().unwrap_or_default(),
        pins: pins.iter().enumerate().map(pin).collect(),
        ..PartSpec::default()
    }
}
fn board(parts: Vec<PartSpec>) -> Fabric {
    let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
    nets.sort();
    nets.dedup();
    let model = |spec: &PartSpec| -> Option<Box<dyn Part>> {
        match spec.model.as_str() {
            "Cell" => Some(Box::new(Cell { volts: spec.param_f64("volts", 3.3), branch: None })),
            "Sensor" => Some(Box::new(Sensor::default())),
            _ => None,
        }
    };
    let spec = BoardSpec { name: "test".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
    Fabric::new(&spec, model).expect("board builds")
}
fn volts(fabric: &Fabric, pin: &str) -> Option<f64> {
    fabric.volts(fabric.pin_of(fabric.processors()[0], pin).expect("pin exists"))
}

/// A source between two contacts.
struct Cell {
    volts: f64,
    branch: Option<Branch>,
}
impl Part for Cell {
    fn start(&mut self, ctx: &mut Ctx) {
        let (plus, minus) = (ctx.pin("P").expect("P"), ctx.pin("N").expect("N"));
        let branch = ctx.branch(plus, minus);
        ctx.close_branch(branch, 0.05, self.volts);
        self.branch = Some(branch);
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, value: &Value) -> Result<(), String> {
        self.volts = value.as_f64().ok_or("volts")?;
        ctx.close_branch(self.branch.ok_or("not started")?, 0.05, self.volts);
        Ok(())
    }
}

/// An I2C chip at 0x42 with an output that is high while it has power.
#[derive(Default)]
struct Sensor {
    pins: Vec<PinId>,
    power: Vec<bool>,
}
impl Part for Sensor {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = ["SCL", "SDA", "READY"].iter().filter_map(|name| ctx.pin(name)).collect();
        ctx.require_power(ctx.pin("VCC").expect("VCC"), ctx.pin("GND").expect("GND"), 2.7, 3.6);
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.power.push(on);
        if on {
            ctx.drive_logic(self.pins[2], true);
        }
    }
    fn i2c(&mut self) -> Option<&mut dyn I2cTarget> {
        Some(self)
    }
    fn describe(&self) -> Value {
        json!(self.power)
    }
}
impl I2cTarget for Sensor {
    fn pins(&self) -> [PinId; 2] {
        [self.pins[0], self.pins[1]]
    }
    fn start(&mut self, _ctx: &mut Ctx, address: u8, _read: bool) -> bool {
        address == 0x42
    }
    fn write(&mut self, _ctx: &mut Ctx, _value: u8) -> bool {
        true
    }
    fn read(&mut self, _ctx: &mut Ctx) -> u8 {
        0
    }
    fn stop(&mut self, _ctx: &mut Ctx) {}
}

fn bench() -> Fabric {
    board(parts())
}
fn parts() -> Vec<PartSpec> {
    let none = json!({});
    vec![
        part("U1", "MCU", false, &none, &["VDD=+3V3", "GND=GND", "SCL=SCL", "SDA=SDA", "IN=READY"]),
        part("R1", "Resistor", false, &json!({ "ohms": 4700 }), &["1=+3V3", "2=SCL"]),
        part("R2", "Resistor", false, &json!({ "ohms": 4700 }), &["1=+3V3", "2=SDA"]),
        part("R3", "Resistor", false, &json!({ "ohms": 1000 }), &["1=+3V3", "2=GND"]),
        part("BAT1", "Cell", true, &none, &["P=+3V3", "N=GND"]),
        part("M1", "Sensor", true, &none, &["VCC=+3V3", "GND=GND", "SCL=SCL", "SDA=SDA", "READY=READY"]),
    ]
}

#[test]
fn a_battery_that_is_pulled_out_supplies_nothing() {
    let mut fabric = bench();
    let near = |volts: Option<f64>, wanted: f64| volts.is_some_and(|volts| (volts - wanted).abs() < 0.02);
    assert!(near(volts(&fabric, "VDD"), 3.3) && fabric.is_plugged("BAT1"));
    fabric.plug("BAT1", false).unwrap();
    assert!(near(volts(&fabric, "VDD"), 0.0) && !fabric.is_plugged("BAT1"), "{:?}", volts(&fabric, "VDD"));
    fabric.plug("BAT1", false).unwrap(); // twice changes nothing
    // what happens to it meanwhile shows when it is back
    fabric.set("BAT1", "volts", &json!(3.0)).unwrap();
    assert!(near(volts(&fabric, "VDD"), 0.0));
    fabric.plug("BAT1", true).unwrap();
    assert!(near(volts(&fabric, "VDD"), 3.0) && fabric.is_plugged("BAT1"), "{:?}", volts(&fabric, "VDD"));
}

#[test]
fn a_module_that_is_pulled_out_is_gone_from_its_bus() {
    let mut fabric = bench();
    let processor = fabric.processors()[0];
    let [scl, sda, input] = ["SCL", "SDA", "IN"].map(|name| fabric.pin_of(processor, name));
    let ask = |fabric: &mut Fabric| {
        let answer = fabric.i2c_start(scl, sda, 0x42, false);
        fabric.i2c_stop(scl);
        answer
    };
    assert_eq!((ask(&mut fabric), fabric.level(input.unwrap())), (I2cResult::Ack, Level::High));
    fabric.plug("M1", false).unwrap();
    assert_eq!((ask(&mut fabric), fabric.level(input.unwrap())), (I2cResult::Nack, Level::Floating));
    assert!(volts(&fabric, "SCL").unwrap() > 3.2, "the bus itself is as before");
    fabric.plug("M1", true).unwrap();
    assert_eq!((ask(&mut fabric), fabric.level(input.unwrap())), (I2cResult::Ack, Level::High));
    assert_eq!(fabric.describe()["parts"]["M1"]["state"], json!([true, false, true]), "it lost its supply once");
}

#[test]
fn what_is_soldered_on_stays() {
    let mut fabric = bench();
    assert!(fabric.plug("R1", false).unwrap_err().contains("soldered"));
    assert!(fabric.plug("X9", false).unwrap_err().contains("no part"));
}

#[test]
fn a_plug_can_be_out_from_the_start() {
    let parts = parts().into_iter().map(|part| PartSpec { pulled_out: part.reference == "M1", ..part }).collect();
    let mut fabric = board(parts);
    assert!(!fabric.is_plugged("M1") && fabric.is_plugged("BAT1"));
    let told = ["M1", "BAT1", "R1"].map(|part| fabric.describe()["parts"][part]["plugged"].take());
    assert_eq!(told, [json!(false), json!(true), Value::Null]);
    assert_eq!(fabric.describe()["parts"]["M1"]["state"], json!([]), "it never had a supply");
    fabric.plug("M1", true).unwrap();
    assert_eq!(fabric.describe()["parts"]["M1"]["state"], json!([true]));
}

/// Makes 3.3 V of 5 V, as soon as it gets its turn.
struct Regulator;
impl Part for Regulator {
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let (input, output) = (ctx.pin("IN").expect("IN"), ctx.pin("OUT").expect("OUT"));
        if ctx.volts(input).is_some_and(|volts| volts > 4.0) {
            ctx.drive(output, 3.3, 0.05);
        }
    }
}
/// Remembers every voltage that it was switched on with.
#[derive(Default)]
struct Witness {
    supply: Option<PinId>,
    seen: Vec<f64>,
}
impl Part for Witness {
    fn start(&mut self, ctx: &mut Ctx) {
        let (supply, ground) = (ctx.pin("VCC").expect("VCC"), ctx.pin("GND").expect("GND"));
        self.supply = Some(supply);
        ctx.require_power(supply, ground, 2.0, 6.0);
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.seen.extend(self.supply.filter(|_| on).and_then(|pin| ctx.volts(pin)));
    }
    fn describe(&self) -> Value {
        json!({ "seen": self.seen })
    }
}

/// A leak pulls the 3.3 V to 5 V before the regulator is up. A card that is not in its socket made the board work out its voltages
/// too early, and chips set their levels by what they saw then.
#[test]
fn chips_see_a_supply_only_when_its_regulator_is_up() {
    let part = |reference: &str, model: &str, external: bool, pins: &[(&str, &str)]| PartSpec {
        reference: reference.into(),
        model: model.into(),
        external,
        pulled_out: reference == "CARD",
        pins: pins
            .iter()
            .map(|(name, net)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) })
            .collect(),
        ..PartSpec::default()
    };
    let mut leak = part("R1", "Resistor", false, &[("1", "+5V"), ("2", "+3V3")]);
    leak.params.insert("ohms".into(), json!(1000));
    let mut source = part("BAT", "Source", true, &[("OUT", "+5V"), ("GND", "GND")]);
    source.params.insert("volts".into(), json!(5.0));
    let parts = vec![
        source,
        leak,
        part("U1", "Witness", false, &[("VCC", "+3V3"), ("GND", "GND")]),
        part("U2", "Regulator", false, &[("IN", "+5V"), ("OUT", "+3V3")]),
        part("CARD", "Witness", true, &[("VCC", "+3V3"), ("GND", "GND")]),
    ];
    let nets = ["+3V3", "+5V", "GND"].map(String::from).to_vec();
    let spec = BoardSpec { name: "test".into(), nets, parts, ..BoardSpec::default() };
    let fabric = Fabric::new(&spec, |part| match part.model.as_str() {
        "Source" => Some(Box::new(Source(part.param_f64("volts", 0.0)))),
        "Regulator" => Some(Box::new(Regulator)),
        "Witness" => Some(Box::new(Witness::default())),
        _ => None,
    })
    .expect("board builds");
    let seen = fabric.describe()["parts"]["U1"]["state"]["seen"].clone();
    let seen: Vec<f64> = seen.as_array().expect("list").iter().filter_map(Value::as_f64).collect();
    assert!(seen.len() == 1 && (seen[0] - 3.3).abs() < 0.05, "{seen:?}");
}

struct Source(f64);
impl Part for Source {
    fn start(&mut self, ctx: &mut Ctx) {
        let out = ctx.pin("OUT").expect("OUT");
        ctx.drive(out, self.0, 0.05);
    }
}
