//! What every chip on a bus has from the shell.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Branch, Ctx, Fabric, Model, Part, PartSpec, PinSpec};
use kit::bus::shell::{Device, Io, part};
use kit::bus::{I2C, unknown};
use serde_json::{Value, json};

const CHIP: Model = Model { name: "Chip", roles: &["VDD", "GND", "SCL", "SDA"], ..I2C };

/// Measures again and again, and takes 1 mA for it.
struct Meter;
impl Device for Meter {
    fn reset(&mut self, io: &mut Io) {
        io.after(1_000_000, 0);
    }
    fn timer(&mut self, io: &mut Io, _token: u32) {
        io.after(1_000_000, 0);
    }
    fn drawing(&self) -> [(&'static str, f64); 2] {
        [("measuring", 1.0), ("", 0.0)]
    }
    fn describe(&self) -> Value {
        json!({})
    }
    fn set(&mut self, _io: &mut Io, key: &str, _value: &Value) -> Result<(), String> {
        unknown(key)
    }
}

struct Plug(Option<Branch>);
impl Part for Plug {
    fn start(&mut self, ctx: &mut Ctx) {
        self.0 = Some(ctx.branch(ctx.pin("P").unwrap(), ctx.pin("N").unwrap()));
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, volts: &Value) -> Result<(), String> {
        ctx.close_branch(self.0.unwrap(), 0.05, volts.as_f64().unwrap());
        Ok(())
    }
}

/// The supply goes in the middle of a measurement and comes back: the chip takes its current then, as before.
#[test]
fn a_chip_takes_its_current_again_when_its_supply_is_back() {
    let figures = json!({
        "supply": [2.7, 3.6], "supply_max": 4.0, "signal_headroom": 0.3, "input_levels": [0.3, 0.7], "i2c_addresses": [0x40],
        "start_up_us": 10, "measuring_ua": 1000,
    });
    let part_of = |reference: &str, model: &str, external: bool, params: &Value, pins: &[(&str, &str)]| PartSpec {
        reference: reference.into(),
        model: model.into(),
        external,
        params: params.as_object().cloned().unwrap(),
        pins: pins
            .iter()
            .map(|(name, net)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) })
            .collect(),
        ..PartSpec::default()
    };
    let spec = BoardSpec {
        name: "shell".into(),
        nets: ["+3V3", "GND", "SCL", "SDA"].map(String::from).to_vec(),
        parts: vec![
            part_of("J1", "Plug", true, &json!({}), &[("P", "+3V3"), ("N", "GND")]),
            part_of("U1", "Chip", false, &figures, &[("VDD", "+3V3"), ("GND", "GND"), ("SCL", "SCL"), ("SDA", "SDA")]),
        ],
        ..BoardSpec::default()
    };
    let models = |spec: &PartSpec| match spec.model.as_str() {
        "Plug" => Some(Box::new(Plug(None)) as Box<dyn Part>),
        _ => part(spec, &CHIP, Meter),
    };
    let mut fabric = Fabric::new(&spec, models).unwrap();
    let taken = |fabric: &mut Fabric, volts: f64| {
        fabric.set("J1", "volts", &json!(volts)).unwrap();
        fabric.advance_to(fabric.now() + 10_500_000);
        let vdd = fabric.measure("U1").unwrap().pins.into_iter().find(|pin| pin.name == "VDD").unwrap();
        (vdd.amps * 1e6).round()
    };
    assert_eq!([3.3, 1.0, 3.3].map(|volts| taken(&mut fabric, volts)), [1000.0, 0.0, 1000.0]);
}
