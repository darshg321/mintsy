//! Plug-ins are pulled out and put in while the board runs.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Branch, Ctx, Fabric, I2cResult, I2cTarget, Level, Part, PartSpec, PinId, PinSpec, SerialByte};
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
            "Lamp" => Some(Box::new(Lamp::default())),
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

/// Something without a supply pin that hears characters.
#[derive(Default)]
struct Lamp(Vec<u8>);
impl Part for Lamp {
    fn on_serial(&mut self, _ctx: &mut Ctx, _pin: PinId, byte: SerialByte) {
        self.0.push(byte.value);
    }
    fn describe(&self) -> Value {
        json!(self.0)
    }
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
fn a_plug_that_is_out_hears_nothing_and_breaks_nothing() {
    let more = [part("X1", "Lamp", true, &json!({}), &["IN=TX"]), part("U2", "MCU", false, &json!({}), &["TX=TX"])];
    let mut fabric = board([parts(), more.to_vec()].concat());
    let tx = fabric.pin_of(fabric.part("U2").unwrap(), "TX").unwrap();
    fabric.drive(tx, 3.3, 30.0);
    fabric.send_serial(tx, SerialByte::new(1, 9600));
    fabric.plug("X1", false).unwrap();
    fabric.plug("M1", false).unwrap();
    fabric.send_serial(tx, SerialByte::new(2, 9600));
    // more than the module takes, but it is not there
    fabric.set("BAT1", "volts", &json!(5.0)).unwrap();
    fabric.advance_to(100_000_000);
    assert!(!fabric.findings().iter().any(|finding| finding.is_about("M1")), "{:?}", fabric.findings());
    fabric.plug("X1", true).unwrap();
    fabric.send_serial(tx, SerialByte::new(3, 9600));
    assert_eq!(fabric.state("X1"), json!([1, 3]));
}

/// A chip whose supply was gone for a moment has forgotten that it was addressed.
#[test]
fn a_transfer_does_not_outlive_the_supply() {
    let mut fabric = bench();
    let [scl, sda] = ["SCL", "SDA"].map(|name| fabric.pin_of(fabric.processors()[0], name));
    assert_eq!(fabric.i2c_start(scl, sda, 0x42, false), I2cResult::Ack);
    assert!(fabric.i2c_write(scl, 1));
    fabric.set("BAT1", "volts", &json!(0.0)).unwrap();
    fabric.set("BAT1", "volts", &json!(3.3)).unwrap();
    assert!(!fabric.i2c_write(scl, 2));
}

/// Resistors inside a chip are all that pulls the bus up. It is told once, and still so when the board is switched
/// on again.
#[test]
fn what_is_told_once_is_told_again_in_the_next_life() {
    let mut fabric = board(parts().into_iter().filter(|part| !["R1", "R2"].contains(&part.reference.as_str())).collect());
    let [scl, sda] = ["SCL", "SDA"].map(|name| fabric.pin_of(fabric.processors()[0], name).unwrap());
    fabric.drive(scl, 3.3, 50e3);
    fabric.drive(sda, 3.3, 50e3);
    fabric.advance_to(1_000);
    let run = |fabric: &mut Fabric| {
        for _ in 0..50 {
            fabric.i2c_start(Some(scl), Some(sda), 0x42, false);
            fabric.i2c_stop(Some(scl));
            fabric.advance_to(fabric.now() + 100_000_000);
            fabric.inspect();
        }
        let pulls = fabric.findings().iter().find(|finding| finding.message.contains("no pull-up")).expect("told");
        pulls.is_open()
    };
    assert!(run(&mut fabric));
    fabric.set("BAT1", "volts", &json!(0.0)).unwrap();
    fabric.set("BAT1", "volts", &json!(3.3)).unwrap();
    assert!(run(&mut fabric));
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
