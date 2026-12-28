//! A bug in the model of a processor costs that processor and nothing else.
use board::{
    BoardSpec, Control, Ctx, Fabric, Kind, Line, Ns, Part, PartId, PartSpec, PinSpec, Processor, SerialPort, UsbFunction,
    guarded_processor, lend,
};
use serde_json::{Value, json};
use std::path::Path;

/// Something else on the board, which counts milliseconds.
#[derive(Default)]
struct Ticker {
    ticks: u32,
}
impl Part for Ticker {
    fn start(&mut self, ctx: &mut Ctx) {
        ctx.after(1_000_000, 0);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.ticks += 1;
        ctx.after(1_000_000, 0);
    }
    fn describe(&self) -> Value {
        json!({ "ticks": self.ticks })
    }
}

fn board() -> Box<Fabric> {
    let part = |reference: &str, model: &str| PartSpec {
        reference: reference.into(),
        model: model.into(),
        pins: vec![PinSpec { number: "1".into(), name: "OUT".into(), net: Some(format!("/{reference}")) }],
        ..PartSpec::default()
    };
    let spec = BoardSpec {
        name: "test".into(),
        processors: vec!["U1".into()],
        nets: vec!["/U1".into(), "/T1".into()],
        parts: vec![part("U1", "Chip"), part("T1", "Ticker")],
        faults: Vec::new(),
    };
    let models =
        |spec: &PartSpec| -> Option<Box<dyn Part>> { (spec.model == "Ticker").then(|| Box::new(Ticker::default()) as _) };
    Box::new(Fabric::new(&spec, models).expect("board builds"))
}

/// A chip that keeps the board inside while it works, holds its pin at 3.3 V, and breaks down where its program says so.
struct Chip {
    board: Box<Fabric>,
    part: PartId,
    fails: String,
    runs: u32,
}
impl Chip {
    fn break_down(&self, place: &str) {
        assert!(self.fails != place, "wrong in {place}");
    }
}
impl Processor for Chip {
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String> {
        lend(
            self,
            board,
            |chip| &mut chip.board,
            |chip| {
                chip.runs += 1;
                let pin = chip.board.pin_of(chip.part, "OUT").expect("the real board");
                chip.board.drive(pin, 3.3, 10.0);
                chip.board.advance_to(until - 500_000);
                chip.break_down("run");
                chip.board.advance_to(until);
                Ok(())
            },
        )
    }
    fn flash(&mut self) -> Option<&[u8]> {
        self.break_down("flash");
        Some(self.fails.as_bytes())
    }
    fn status(&self) -> Value {
        self.break_down("status");
        json!({ "state": "running", "runs": self.runs })
    }
    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        Some(self)
    }
    fn serial(&mut self, index: usize) -> Option<&mut dyn SerialPort> {
        (index == 0).then_some(self as &mut dyn SerialPort)
    }
}
impl UsbFunction for Chip {
    fn attached(&self) -> bool {
        true
    }
    fn control(&mut self, _setup: [u8; 8], _data: &[u8]) -> Control {
        self.break_down("control");
        Control::Done(vec![1])
    }
    fn bulk_out(&mut self, _endpoint: u8, data: &[u8]) -> usize {
        data.len()
    }
    fn bulk_in(&mut self, _endpoint: u8, _limit: usize) -> Option<Vec<u8>> {
        Some(vec![2])
    }
}
impl SerialPort for Chip {
    fn name(&self) -> String {
        "console".into()
    }
    fn ready(&self) -> bool {
        true
    }
    fn send(&mut self, _data: &[u8]) {
        self.break_down("send");
    }
    fn take(&mut self) -> Vec<u8> {
        vec![3]
    }
    fn configure(&mut self, _line: Line) {}
}

fn new(_: &PartSpec, board: &mut Box<Fabric>, part: PartId, program: Option<&Path>) -> Result<Box<dyn Processor>, String> {
    let fails = program.and_then(Path::to_str).unwrap_or_default().to_owned();
    if fails == "refused" {
        return Err("no program".into());
    }
    let mut chip = Chip { board: Box::default(), part, fails, runs: 0 };
    lend(&mut chip, board, |chip| &mut chip.board, |chip| chip.break_down("new"));
    Ok(Box::new(chip))
}

fn chip(board: &mut Box<Fabric>, fails: &str) -> Result<Box<dyn Processor>, String> {
    let spec = PartSpec { reference: "U1".into(), model: "Chip".into(), ..PartSpec::default() };
    let part = board.processors()[0];
    guarded_processor(&spec, board, part, Some(Path::new(fails)), new)
}

/// The board is still the real one, runs on, and knows what happened. The chip is dead for good.
fn is_dead(board: &mut Box<Fabric>, chip: &mut Box<dyn Processor>, why: &str) {
    let now = board.now();
    for step in 1..=3 {
        let until = now + step * 10_000_000;
        assert_eq!(chip.run_until(board, until), Err(format!("the model of U1 has a bug: {why}")));
        board.advance_to(until);
    }
    let ticker = board.part("T1").expect("the real board");
    assert_eq!(board.part_name(ticker), "T1");
    let state = board.describe();
    assert!(state.to_string().contains(&format!("\"ticks\":{}", (now + 30_000_000) / 1_000_000)), "{state}");
    let pin = board.pin_of(board.processors()[0], "OUT").expect("pin");
    assert_eq!(board.volts(pin), None, "a dead chip holds no pin");
    let found: Vec<_> = board.findings().iter().map(|finding| (finding.kind, finding.text())).collect();
    assert_eq!(found.len(), 1, "said once: {found:?}");
    assert!(found[0].0 == Kind::Program && found[0].1.contains(why) && found[0].1.contains("U1"), "{found:?}");
    let status = chip.status();
    assert_eq!(status["state"], "broken");
    assert!(status["lockup"].as_str().is_some_and(|text| text.contains(why)), "{status}");
    // what a computer sees: a device that is gone
    assert!(chip.usb().is_none_or(|usb| !usb.attached() && usb.control([0; 8], &[]) == Control::Stall));
    assert!(chip.serial(0).is_none_or(|port| !port.ready() && port.take().is_empty()));
}

#[test]
fn a_chip_without_bugs_is_as_it_would_be_without_the_guard() {
    let mut board = board();
    let mut chip = chip(&mut board, "").expect("chip");
    for step in 1..=5 {
        chip.run_until(&mut board, step * 1_000_000).expect("runs");
    }
    assert_eq!(chip.status(), json!({ "state": "running", "runs": 5 }));
    let pin = board.pin_of(board.processors()[0], "OUT").expect("pin");
    assert_eq!(board.volts(pin), Some(3.3));
    assert!(chip.usb().is_some_and(|usb| usb.attached() && usb.control([0; 8], &[]) == Control::Done(vec![1])));
    assert!(chip.serial(0).is_some_and(|port| port.ready() && port.name() == "console" && port.take() == [3]));
    assert!(chip.serial(1).is_none());
    assert_eq!(chip.flash(), Some(&b""[..]));
    assert_eq!(board.findings().len(), 0);
}

#[test]
fn a_bug_while_running_costs_only_the_chip() {
    let mut board = board();
    let mut chip = chip(&mut board, "run").expect("chip");
    assert!(chip.run_until(&mut board, 5_000_000).is_err());
    assert_eq!(board.now(), 4_500_000, "the board that the chip worked on, at the time when it broke down");
    is_dead(&mut board, &mut chip, "wrong in run");
}

#[test]
fn a_bug_before_the_start_costs_only_the_chip() {
    let mut board = board();
    let mut chip = chip(&mut board, "new").expect("the board goes on");
    is_dead(&mut board, &mut chip, "wrong in new");
}

#[test]
fn a_bug_while_somebody_asks_costs_only_the_chip() {
    type Ask = fn(&mut dyn Processor);
    let status: Ask = |chip| assert_eq!(chip.status()["state"], "broken");
    let control: Ask = |chip| assert_eq!(chip.usb().expect("usb").control([0; 8], &[]), Control::Stall);
    let send: Ask = |chip| chip.serial(0).expect("port").send(b"x");
    let flash: Ask = |chip| assert_eq!(chip.flash(), None);
    for (place, ask) in [("status", status), ("control", control), ("send", send), ("flash", flash)] {
        let mut board = board();
        let mut chip = chip(&mut board, place).expect("chip");
        chip.run_until(&mut board, 5_000_000).expect("runs");
        ask(chip.as_mut());
        is_dead(&mut board, &mut chip, &format!("wrong in {place}"));
    }
}

#[test]
fn a_program_that_cannot_be_used_is_an_error_and_no_bug() {
    let mut board = board();
    assert_eq!(chip(&mut board, "refused").err().as_deref(), Some("no program"));
    assert_eq!(board.findings().len(), 0);
}
