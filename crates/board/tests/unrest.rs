//! Models and clocks that never stop: time goes on for everybody else.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Clock, Ctx, Fabric, Kind, Part, PartSpec, PinId, PinSpec, SerialByte};
use serde_json::{Value, json};

const MS: u64 = 1_000_000;

/// Its timer expires every so many nanoseconds, or at once.
struct Ticker {
    every: u64,
    ticks: u64,
}
impl Part for Ticker {
    fn start(&mut self, ctx: &mut Ctx) {
        ctx.after(self.every, 0);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.ticks += 1;
        ctx.after(self.every, 0);
    }
    fn describe(&self) -> Value {
        json!(self.ticks)
    }
}

/// Answers every character with another one, in no time.
struct Echo;
impl Part for Echo {
    fn start(&mut self, ctx: &mut Ctx) {
        ctx.listen(ctx.pin("RX").unwrap(), 9600, false);
        ctx.drive_logic(ctx.pin("TX").unwrap(), true);
    }
    fn on_serial(&mut self, ctx: &mut Ctx, _pin: PinId, byte: SerialByte) {
        ctx.send_serial(ctx.pin("TX").unwrap(), byte);
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, _value: &Value) -> Result<(), String> {
        ctx.send_serial(ctx.pin("TX").unwrap(), SerialByte::new(b'U', 9600));
        Ok(())
    }
}

/// Sends a clock that no crystal makes, or counts the edges that it hears.
struct Sender(u32);
impl Part for Sender {
    fn start(&mut self, ctx: &mut Ctx) {
        let pin = ctx.pin("CLK").unwrap();
        if self.0 > 0 {
            ctx.send_clock(pin, Clock { start: 0, rising: true, hertz: self.0, divider: 1 });
        } else {
            ctx.want_edges(pin, true);
        }
    }
}

fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let number = spec.param_f64("number", 0.0);
    Some(match spec.model.as_str() {
        "Ticker" => Box::new(Ticker { every: number as u64, ticks: 0 }),
        "Echo" => Box::new(Echo),
        "Sender" => Box::new(Sender(number as u32)),
        _ => return None,
    })
}

/// Reference, model, its number, pins with their nets.
type Line<'a> = (&'a str, &'a str, u32, &'a [(&'a str, &'a str)]);

fn board(parts: &[Line]) -> Fabric {
    let part = |(reference, model, number, pins): &Line| PartSpec {
        reference: (*reference).into(),
        model: (*model).into(),
        params: json!({ "number": number }).as_object().unwrap().clone(),
        pins: pins
            .iter()
            .map(|(name, net)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) })
            .collect(),
        ..PartSpec::default()
    };
    let spec = BoardSpec {
        name: "unrest".into(),
        nets: ["GND", "A", "B"].map(String::from).to_vec(),
        parts: parts.iter().map(part).collect(),
        ..BoardSpec::default()
    };
    Fabric::new(&spec, models).unwrap()
}

/// Runs for 200 ms next to a part that ticks every 10 us, and checks that this one is not held up.
fn run(mut board: Fabric, about: &str, kind: Kind) {
    board.advance_to(200 * MS);
    assert_eq!(board.now(), 200 * MS);
    let ticks = board.state("U9").as_u64().unwrap();
    assert!((19_990..=20_000).contains(&ticks), "the other part ticked {ticks} times");
    assert!(board.work() < 10_000_000, "{} rounds", board.work());
    let found: Vec<_> = board.findings().iter().filter(|finding| finding.kind == kind).collect();
    assert!(found.len() == 1 && found[0].is_about(about), "{:#?}", board.findings());
}

const OTHER: Line = ("U9", "Ticker", 10_000, &[]);

#[test]
fn a_timer_that_expires_at_once_again_and_again() {
    run(board(&[("U1", "Ticker", 0, &[]), OTHER]), "U1", Kind::Level);
}

#[test]
fn a_clock_of_four_gigahertz() {
    run(
        board(&[("U1", "Sender", 4_000_000_000, &[("CLK", "A")]), ("U2", "Sender", 0, &[("CLK", "A")]), OTHER]),
        "A",
        Kind::Level,
    );
}

#[test]
fn two_parts_that_answer_each_other() {
    let mut board =
        board(&[("U1", "Echo", 0, &[("TX", "A"), ("RX", "B")]), ("U2", "Echo", 0, &[("TX", "B"), ("RX", "A")]), OTHER]);
    board.set("U1", "send", &json!(1)).unwrap();
    let last = if board.findings()[0].is_about("U1") { "U1" } else { "U2" };
    run(board, last, Kind::Signal);
}

/// Fast, but real: 50 MHz, every edge heard, for 20 ms.
#[test]
fn an_honest_clock_is_left_alone() {
    let mut board = board(&[("U1", "Sender", 50_000_000, &[("CLK", "A")]), ("U2", "Sender", 0, &[("CLK", "A")]), OTHER]);
    board.advance_to(20 * MS);
    assert!(board.findings().is_empty() && board.work() > 2_000_000, "{:?}", board.findings());
}

/// An FPGA whose design joins two pins by an inverter, with a wire between them on the board: it answers every level at once.
#[test]
fn a_processor_that_answers_without_end() {
    let pin = |name: &str| PinSpec { number: name.into(), name: name.into(), net: Some("A".into()) };
    let chip =
        PartSpec { reference: "U1".into(), model: "FPGA".into(), pins: vec![pin("IN"), pin("OUT")], ..PartSpec::default() };
    let spec = BoardSpec {
        name: "ring".into(),
        nets: ["GND", "A"].map(String::from).to_vec(),
        parts: vec![chip],
        processors: vec!["U1".into()],
        ..BoardSpec::default()
    };
    let mut board = Fabric::new(&spec, models).unwrap();
    let chip = board.processors()[0];
    let [input, output] = ["IN", "OUT"].map(|name| board.pin_of(chip, name).unwrap());
    board.drive(output, 3.3, 30.0);
    let mut answers = 0;
    for microsecond in 0..100_000 {
        board.advance_to(microsecond * 1000);
        while board.has_events(chip) {
            board.take_events(chip);
            answers += 1;
            assert!(answers < 300_000, "no end after {microsecond} us");
            board.drive(output, if board.level(input) == board::Level::High { 0.0 } else { 3.3 }, 30.0);
        }
    }
    let found: Vec<_> = board.findings().iter().filter(|finding| finding.message.contains("without end")).collect();
    assert!(found.len() == 1 && found[0].is_about("A") && found[0].is_about("U1"), "{:#?}", board.findings());
}
