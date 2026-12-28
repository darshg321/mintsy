//! A bad supply explains what is wrong with the chips behind it, and nothing else.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Branch, Ctx, Fabric, Kind, Part, PartSpec, PinSpec, Severity};
use serde_json::{Value, json};

struct Source;
impl Part for Source {
    fn start(&mut self, ctx: &mut Ctx) {
        ctx.drive(ctx.pin("POS").unwrap(), 5.0, 0.05);
    }
}

/// Passes its input on when it is `on`. Something about it is wrong in any case.
struct Charger(Option<Branch>);
impl Part for Charger {
    fn start(&mut self, ctx: &mut Ctx) {
        self.0 = Some(ctx.branch(ctx.pin("IN").unwrap(), ctx.pin("OUT").unwrap()));
        ctx.report(Severity::Error, Kind::Power, &["U1"], || "U1 never charges the battery");
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, on: &Value) -> Result<(), String> {
        let branch = self.0.unwrap();
        if on == true {
            ctx.close_branch(branch, 0.05, 0.0)
        } else {
            ctx.open_branch(branch)
        };
        Ok(())
    }
}

/// Says that one of its inputs floats, whenever it is asked to.
struct Chip;
impl Part for Chip {
    fn start(&mut self, ctx: &mut Ctx) {
        ctx.require_power(ctx.pin("VCC").unwrap(), ctx.pin("GND").unwrap(), 2.0, 6.0);
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, _value: &Value) -> Result<(), String> {
        ctx.report(Severity::Error, Kind::Level, &["U2"], || "an input of U2 floats");
        Ok(())
    }
}

fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        "Source" => Box::new(Source),
        "Charger" => Box::new(Charger(None)),
        "Chip" => Box::new(Chip),
        _ => return None,
    })
}

fn board() -> Fabric {
    let part = |reference: &str, model: &str, external: bool, pins: &[(&str, &str)]| PartSpec {
        reference: reference.into(),
        model: model.into(),
        external,
        pins: pins
            .iter()
            .map(|(name, net)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) })
            .collect(),
        ..PartSpec::default()
    };
    let spec = BoardSpec {
        name: "causes".into(),
        nets: ["GND", "IN", "OUT"].map(String::from).to_vec(),
        parts: vec![
            part("PS1", "Source", true, &[("POS", "IN"), ("NEG", "GND")]),
            part("U1", "Charger", false, &[("IN", "IN"), ("OUT", "OUT"), ("GND", "GND")]),
            part("U2", "Chip", false, &[("VCC", "OUT"), ("GND", "GND")]),
        ],
        ..BoardSpec::default()
    };
    Fabric::new(&spec, models).unwrap()
}

/// Runs for a second, with the looks at the supplies that go with it.
fn run(board: &mut Fabric) {
    for _ in 0..10 {
        board.advance_to(board.now() + 100_000_000);
        board.inspect();
    }
}
fn cause_of_the_input(board: &Fabric) -> Option<&str> {
    let input = board.findings().iter().find(|finding| finding.kind == Kind::Level).unwrap();
    input.cause.map(|cause| board.findings()[cause].message.as_str())
}

#[test]
fn a_fault_of_a_charger_does_not_explain_an_input_of_a_chip_that_has_its_supply() {
    let mut board = board();
    board.set("U1", "on", &json!(true)).unwrap();
    run(&mut board);
    board.set("U2", "floats", &json!(true)).unwrap();
    run(&mut board);
    assert_eq!(cause_of_the_input(&board), None);
}

#[test]
fn a_charger_that_gives_nothing_explains_the_chip_behind_it() {
    let mut board = board();
    board.set("U1", "on", &json!(false)).unwrap();
    board.set("U2", "floats", &json!(true)).unwrap();
    run(&mut board);
    assert!(cause_of_the_input(&board).is_some(), "{:#?}", board.findings());
}
