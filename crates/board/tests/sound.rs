//! Sound between a processor and chips, and along wires, through the public API.
use board::{BoardSpec, Ctx, Fabric, I2sFrame, I2sPins, I2sTarget, Part, PartSpec, PdmTarget, PinId, PinSpec, Sound};
use serde_json::{Value, json};

/// Every kind of chip at once, by its `params`: keeps the frames it gets, or sends `value` in its `half`.
struct Chip {
    pins: Option<[PinId; 3]>,
    sends: bool,
    half: usize,
    value: i32,
    heard: Vec<i32>,
    runs: u8,
    sounds: Vec<(f32, f64)>,
}
impl Part for Chip {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = match (ctx.pin("CK"), ctx.pin("WS").or(ctx.pin("CK")), ctx.pin("SD")) {
            (Some(clock), Some(select), Some(data)) => Some([clock, select, data]),
            _ => None,
        };
        if let (Some(vcc), Some(gnd)) = (ctx.pin("VCC"), ctx.pin("GND")) {
            ctx.require_power(vcc, gnd, 2.7, 3.6);
        }
    }
    fn i2s(&mut self) -> Option<&mut dyn I2sTarget> {
        self.pins.filter(|[clock, select, _]| clock != select)?;
        Some(self)
    }
    fn pdm(&mut self) -> Option<&mut dyn PdmTarget> {
        self.pins.filter(|[clock, select, _]| clock == select)?;
        Some(self)
    }
    fn on_sound(&mut self, _ctx: &mut Ctx, _pin: PinId, sound: &Sound) {
        self.sounds.push((sound.volts[0], sound.ohms));
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, value: &Value) -> Result<(), String> {
        let (pin, volts) = (ctx.pin("OUT").ok_or("no output")?, value.as_f64().ok_or("no number")?);
        ctx.send_sound(pin, Sound { start: ctx.now(), rate: 8_000, volts: [volts as f32; 2].into(), ohms: 5.0 });
        Ok(())
    }
    fn describe(&self) -> Value {
        json!({ "heard": self.heard, "sounds": self.sounds })
    }
}
impl I2sTarget for Chip {
    fn pins(&self) -> I2sPins {
        let [clock, select, data] = self.pins.expect("pins");
        I2sPins { clock, select, data, sends: self.sends }
    }
    fn frames(&mut self, _ctx: &mut Ctx, frames: &[I2sFrame], answers: &mut [[Option<i32>; 2]]) {
        self.heard.extend(frames.iter().map(|frame| frame.left));
        for (at, answer) in answers.iter_mut().enumerate() {
            answer[self.half] = Some(self.value + at as i32);
        }
    }
}
impl PdmTarget for Chip {
    fn pins(&self) -> [PinId; 2] {
        let [clock, _, data] = self.pins.expect("pins");
        [clock, data]
    }
    fn rising(&self) -> bool {
        self.half == 0
    }
    fn bits(&mut self, _ctx: &mut Ctx, _clock_hz: u32, out: &mut [u8]) {
        self.runs += 1;
        out.fill(self.value as u8 + self.runs);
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
/// U1 is the processor and has the supply; `VCC` is on, `OFF` is not.
fn bench(parts: Vec<PartSpec>) -> Fabric {
    let processor = [("BCK", "BCK"), ("LRCK", "LRCK"), ("DOUT", "DOUT"), ("DIN", "DIN"), ("VCC", "VCC"), ("GND", "GND")];
    let parts = [vec![part("U1", "MCU", &json!({}), &processor)], parts].concat();
    let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
    nets.sort();
    nets.dedup();
    let spec = BoardSpec { name: "test".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
    let models = |spec: &PartSpec| -> Option<Box<dyn Part>> {
        let number = |key: &str| spec.param_f64(key, 0.0);
        let chip = Chip {
            pins: None,
            sends: number("sends") > 0.0,
            half: number("half") as usize,
            value: number("value") as i32,
            heard: Vec::new(),
            runs: 0,
            sounds: Vec::new(),
        };
        (spec.model == "Chip").then(|| Box::new(chip) as Box<dyn Part>)
    };
    let mut fabric = Fabric::new(&spec, models).expect("board builds");
    let [ground, supply] = ["GND", "VCC"].map(|name| pin(&fabric, name).expect("supply"));
    fabric.drive(ground, 0.0, 0.05);
    fabric.drive(supply, 3.3, 0.05);
    fabric
}
fn pin(fabric: &Fabric, name: &str) -> Option<PinId> {
    fabric.pin_of(fabric.processors()[0], name)
}
fn chip(reference: &str, params: &Value, wires: [&str; 3], supply: &str) -> PartSpec {
    let [clock, select, data] = wires;
    let mut pins = vec![("CK", clock), ("SD", data), ("VCC", supply), ("GND", "GND")];
    if !select.is_empty() {
        pins.push(("WS", select));
    }
    part(reference, "Chip", params, &pins)
}
fn state(fabric: &Fabric, part: &str, key: &str) -> Value {
    fabric.describe()["parts"][part]["state"][key].clone()
}
/// Four frames, both ways. Returns what came in.
fn exchange(fabric: &mut Fabric) -> [[i32; 2]; 4] {
    let blank = I2sFrame { left: 0, right: 0, rate: 48_000, bits: 16, slot: 32, delayed: true };
    let frames: Vec<I2sFrame> = (1..=4).map(|left| I2sFrame { left, ..blank }).collect();
    let mut answers = [[7; 2]; 4];
    let pins = ["BCK", "LRCK", "DOUT"].map(|name| pin(fabric, name));
    fabric.i2s_frames(pins, pin(fabric, "DIN"), &frames, &mut answers);
    answers
}
fn message(fabric: &Fabric, code: &str) -> Option<String> {
    fabric.findings().iter().find(|f| f.code == code).map(|f| f.message.clone())
}

#[test]
fn frames_go_out_and_two_microphones_share_the_way_back() {
    let bus = |data| ["BCK", "LRCK", data];
    let mut fabric = bench(vec![
        chip("U2", &json!({}), bus("DOUT"), "VCC"),
        chip("U3", &json!({ "sends": 1, "half": 0, "value": 100 }), bus("DIN"), "VCC"),
        chip("U4", &json!({ "sends": 1, "half": 1, "value": 200 }), bus("DIN"), "VCC"),
    ]);
    assert_eq!(exchange(&mut fabric), [[100, 200], [101, 201], [102, 202], [103, 203]]);
    assert_eq!(state(&fabric, "U2", "heard"), json!([1, 2, 3, 4]));
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
}

#[test]
fn wiring_mistakes_are_named() {
    let sends = json!({ "sends": 1, "value": 100 });
    for (part, code, words) in [
        (chip("U2", &json!({}), ["LRCK", "BCK", "DOUT"], "VCC"), "i2s-miswired", "swapped"),
        (chip("U2", &json!({}), ["BCK", "X", "DOUT"], "VCC"), "i2s-miswired", "word select"),
        (chip("U2", &json!({}), ["X", "LRCK", "DOUT"], "VCC"), "i2s-miswired", "bit clock"),
        (chip("U2", &json!({}), ["BCK", "LRCK", "DIN"], "VCC"), "i2s-miswired", "other direction"),
        (chip("U2", &sends, ["BCK", "LRCK", "X"], "VCC"), "i2s-miswired", "not connected"),
        (chip("U2", &sends, ["BCK", "LRCK", "DIN"], "OFF"), "chip-unpowered", "U2"),
    ] {
        let mut fabric = bench(vec![part]);
        assert_eq!(exchange(&mut fabric), [[0; 2]; 4]);
        exchange(&mut fabric);
        assert_eq!(state(&fabric, "U2", "heard"), json!([]));
        let message = message(&fabric, code).expect(words);
        assert!(message.contains(words), "{message}");
    }
    // the same half of the frame twice, and a bus that has nothing to do with the chip
    let both = ["U2", "U3"].map(|name| chip(name, &sends, ["BCK", "LRCK", "DIN"], "VCC"));
    let mut fabric = bench(both.to_vec());
    exchange(&mut fabric);
    assert!(message(&fabric, "sound-contention").is_some());
    let mut fabric = bench(vec![chip("U2", &json!({}), ["X", "Y", "Z"], "VCC")]);
    exchange(&mut fabric);
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
}

#[test]
fn a_microphone_alone_is_read_at_both_clock_edges() {
    let microphone = |name, half, value| chip(name, &json!({ "half": half, "value": value }), ["BCK", "", "DIN"], "VCC");
    let bits = |fabric: &mut Fabric, rising| {
        let mut bits = [0; 3];
        fabric.pdm_bits(pin(fabric, "BCK"), pin(fabric, "DIN"), 2_048_000, rising, &mut bits);
        bits
    };
    let mut fabric = bench(vec![microphone("U2", 1, 10)]);
    for run in 1..=2 {
        fabric.advance_to(run * 1_000);
        assert_eq!([bits(&mut fabric, true), bits(&mut fabric, false)], [[10 + run as u8; 3]; 2]);
    }
    let mut fabric = bench(vec![microphone("U2", 1, 10), microphone("U3", 0, 20)]);
    assert_eq!([bits(&mut fabric, true), bits(&mut fabric, false)], [[21; 3], [11; 3]]);
    assert!(fabric.findings().is_empty(), "{:#?}", fabric.findings());
    let mut fabric = bench(vec![microphone("U2", 0, 10), microphone("U3", 0, 20)]);
    bits(&mut fabric, true);
    assert!(message(&fabric, "sound-contention").is_some());
    let mut fabric = bench(vec![chip("U2", &json!({}), ["DIN", "", "BCK"], "VCC")]);
    assert_eq!(bits(&mut fabric, true), [0xFF; 3]);
    assert!(message(&fabric, "pdm-miswired").is_some_and(|text| text.contains("swapped")));
}

#[test]
fn analog_sound_passes_resistors_and_coupling_capacitors_but_no_supply() {
    let two = |name, model, params: Value, a, b| part(name, model, &params, &[("1", a), ("2", b)]);
    let ear = |name, net| part(name, "Chip", &json!({}), &[("IN", net)]);
    let mut fabric = bench(vec![
        part("U2", "Chip", &json!({}), &[("OUT", "A")]),
        two("R1", "Resistor", json!({ "ohms": 470.0 }), "A", "B"),
        two("C1", "Capacitor", json!({ "farads": 0.47e-6 }), "B", "C"),
        two("R2", "Resistor", json!({ "ohms": 20e3 }), "C", "D"),
        two("C2", "Capacitor", json!({ "farads": 1e-9 }), "D", "E"), // lets only hiss through
        two("R3", "Resistor", json!({ "ohms": 100.0 }), "A", "VCC"),
        two("R4", "Resistor", json!({ "ohms": 100.0 }), "VCC", "F"),
        ear("U3", "B"),
        ear("U4", "D"),
        ear("U5", "E"),
        ear("U6", "F"),
    ]);
    for volts in [0.5, -0.25] {
        fabric.set("U2", "sound", &json!(volts)).expect("setting");
    }
    assert_eq!(state(&fabric, "U3", "sounds"), json!([[0.5, 475.0], [-0.25, 475.0]]));
    assert_eq!(state(&fabric, "U4", "sounds"), json!([[0.5, 20_475.0], [-0.25, 20_475.0]]));
    for deaf in ["U2", "U5", "U6"] {
        assert_eq!(state(&fabric, deaf, "sounds"), json!([]), "{deaf}");
    }
}
