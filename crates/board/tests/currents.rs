//! Kirchhoff's current law, as a meter sees it: what flows into any net flows out of it, on any board and after any change.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Ctx, Fabric, Part, PartSpec, PinId, PinSpec};
use serde_json::{Value, json};

/// Within this many amperes.
const CLOSE: f64 = 5e-6;
const MS: u64 = 1_000_000;

/// A supply with some resistance, set in volts. Zero is off.
struct Source(f64);
impl Part for Source {
    fn start(&mut self, ctx: &mut Ctx) {
        let pin = ctx.pin("POS").unwrap();
        ctx.limit_amps(pin, 1e3);
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, value: &Value) -> Result<(), String> {
        let (pin, volts) = (ctx.pin("POS").unwrap(), value.as_f64().unwrap());
        if volts > 0.0 {
            ctx.drive(pin, volts, self.0)
        } else {
            ctx.release(pin)
        }
        Ok(())
    }
}

/// Makes 60 percent of what it gets, and takes at its input what it gives at its output. If that is too much for whoever feeds
/// it, it stays off until it is told to try again.
struct Regulator {
    running: bool,
    waits: bool,
    input: PinId,
    output: PinId,
}
impl Part for Regulator {
    fn start(&mut self, ctx: &mut Ctx) {
        (self.input, self.output) = (ctx.pin("IN").unwrap(), ctx.pin("OUT").unwrap());
        ctx.limit_amps(self.output, 1e3);
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let supply = ctx.volts(self.input).filter(|volts| *volts > 1.0 && !self.waits);
        if self.running && supply.is_none() {
            self.waits = true;
        }
        self.running = supply.is_some();
        match supply {
            // the output does not feed back what others put into it
            Some(volts) if ctx.volts(self.output).is_none_or(|out| out <= 0.6 * volts + 0.01) => {
                ctx.drive(self.output, 0.6 * volts, 0.02);
            }
            _ => ctx.release(self.output),
        }
        let amps = ctx.amps(self.output).max(0.0);
        ctx.pass_on(self.input, amps);
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, _value: &Value) -> Result<(), String> {
        self.waits = false;
        self.settle(ctx);
        Ok(())
    }
}

/// A chip with outputs and a supply current.
struct Chip;
impl Part for Chip {
    fn start(&mut self, ctx: &mut Ctx) {
        ctx.require_power(ctx.pin("VCC").unwrap(), ctx.pin("GND").unwrap(), 1.0, 9.0);
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        let pin = ctx.pin(key).unwrap();
        match (key, value.as_f64()) {
            ("VCC", amps) => ctx.load(pin, amps.unwrap()),
            (_, Some(volts)) => ctx.drive(pin, volts, 30.0),
            (_, None) => ctx.release(pin),
        }
        Ok(())
    }
}

fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        "Source" => Box::new(Source(spec.param_f64("ohms", 0.1))),
        "Regulator" => Box::new(Regulator { running: false, waits: false, input: PinId(0), output: PinId(0) }),
        "Chip" => Box::new(Chip),
        _ => return None,
    })
}

fn part(reference: &str, model: &str, ohms: f64, pins: &[(&str, String)]) -> PartSpec {
    let pin = |(at, (name, net)): (usize, &(&str, String))| PinSpec {
        number: (at + 1).to_string(),
        name: (*name).into(),
        net: Some(net.clone()),
    };
    PartSpec {
        reference: reference.into(),
        model: model.into(),
        params: json!({ "ohms": ohms }).as_object().unwrap().clone(),
        pins: pins.iter().enumerate().map(pin).collect(),
        ..PartSpec::default()
    }
}

struct Random(u32);
impl Random {
    fn below(&mut self, limit: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 % limit
    }
    fn of<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len() as u32) as usize]
    }
}

/// Two sources, two regulators behind them, chips on any of the rails, and resistors between everything.
fn circuit(random: &mut Random) -> BoardSpec {
    let gnd = || "GND".to_string();
    let wires: Vec<String> = (0..6 + random.below(8)).map(|n| format!("W{n}")).collect();
    let rails = ["A", "B", "LOW_A", "LOW_B"].map(String::from);
    let mut parts = vec![
        part("PS1", "Source", 0.05, &[("POS", rails[0].clone()), ("GND", gnd())]),
        part("PS2", "Source", 0.5, &[("POS", rails[1].clone()), ("GND", gnd())]),
        part("U1", "Regulator", 0.0, &[("IN", rails[0].clone()), ("OUT", rails[2].clone()), ("GND", gnd())]),
        part("U2", "Regulator", 0.0, &[("IN", rails[1].clone()), ("OUT", rails[3].clone()), ("GND", gnd())]),
    ];
    for (n, rail) in rails.iter().enumerate() {
        let mut pins = vec![("VCC", rail.clone()), ("GND", gnd())];
        for name in ["O1", "O2", "O3"] {
            pins.push((name, wires[random.below(wires.len() as u32) as usize].clone()));
        }
        parts.push(part(&format!("IC{n}"), "Chip", 0.0, &pins));
    }
    let nets: Vec<String> = [gnd()].into_iter().chain(rails).chain(wires).collect();
    for n in 0..8 + random.below(16) {
        let ends = [0, 1].map(|_| nets[random.below(nets.len() as u32) as usize].clone());
        let ohms = random.of(&[100.0, 330.0, 1e3, 4.7e3, 1e4, 1e5]);
        let [a, b] = ends;
        parts.push(part(&format!("R{n}"), "Resistor", ohms, &[("1", a), ("2", b)]));
    }
    BoardSpec { name: "random".into(), nets, parts, ..BoardSpec::default() }
}

fn check(board: &Fabric, spec: &BoardSpec, what: &str) {
    let mut sums = vec![0.0; spec.nets.len()];
    for part in &spec.parts {
        let reading = board.measure(&part.reference).unwrap();
        let through: f64 = reading.pins.iter().map(|pin| pin.amps).sum();
        assert!(through.abs() < CLOSE, "{what}: {} keeps {through} A", part.reference);
        for pin in &reading.pins {
            let net = spec.nets.iter().position(|net| Some(net) == pin.net.as_ref()).unwrap();
            sums[net] += pin.amps;
        }
    }
    let wrong: Vec<_> = spec.nets.iter().zip(sums).filter(|(_, sum)| sum.abs() > CLOSE).collect();
    assert!(wrong.is_empty(), "{what}: more flows into these nets than out of them: {wrong:?}");
}

fn is_restless(board: &Fabric) -> bool {
    board.findings().iter().any(|finding| finding.message.contains("not settle"))
}

#[test]
fn what_flows_into_a_net_flows_out_of_it() {
    let mut random = Random(0x9E37_79B9);
    let (mut checked, mut lagging) = (0, Vec::new());
    for circuit_number in 0..60 {
        let spec = circuit(&mut random);
        let mut board = Fabric::new(&spec, models).unwrap();
        board.set("PS1", "volts", &json!(5.0)).unwrap();
        let mut now = 0;
        for step in 0..40 {
            let chip = format!("IC{}", random.below(4));
            let (part, key, value) = match random.below(8) {
                0 => ("PS1".to_string(), "volts", json!(random.of(&[0.0, 4.2, 5.0]))),
                1 => ("PS2".to_string(), "volts", json!(random.of(&[0.0, 3.0, 3.3]))),
                2 => (chip, "VCC", json!(random.of(&[0.0, 1e-5, 3e-4, 0.02, 0.15]))),
                _ => (chip, random.of(&["O1", "O2", "O3"]), random.of(&[Some(0.0), Some(3.3), Some(1.1), None]).into()),
            };
            board.set(&part, key, &value).unwrap();
            for regulator in ["U1", "U2"] {
                board.set(regulator, "again", &json!(true)).unwrap();
            }
            let what = format!("circuit {circuit_number}, step {step}, {part} {key} {value}");
            // two of these simple regulators can keep each other busy forever; nothing is known about such a board
            if is_restless(&board) {
                break;
            }
            checked += 1;
            check(&board, &spec, &what);
            // Small changes at the output of a regulator reach its input after 10 ms. That may never come to rest where only
            // resistors feed it, but that is no finding.
            now += 11 * MS;
            board.advance_to(now);
            check(&board, &spec, &what);
            assert!(!is_restless(&board), "{what}: found while it looked at small changes only");
            let is_on = |source: &str| board.measure(source).unwrap().pins[0].amps < -CLOSE;
            for (regulator, _) in [("U1", "PS1"), ("U2", "PS2")].into_iter().filter(|(_, source)| is_on(source)) {
                let [input, output] = [0, 1].map(|pin| board.measure(regulator).unwrap().pins[pin].amps);
                if output < 0.0 && (input + output).abs() > CLOSE {
                    lagging.push(format!("{what}: {regulator} takes {input} A and gives {} A", -output));
                }
            }
        }
    }
    assert!(checked > 1500, "only {checked} of 2400");
    // the two regulators can also flip each other on and off within these small changes, and are then left as they are
    assert!(lagging.len() * 200 < checked, "{lagging:#?}");
}
