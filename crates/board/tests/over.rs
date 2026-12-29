//! Findings end when their cause is gone, and only then.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Branch, Ctx, Fabric, Finding, Kind, Ns, Part, PartSpec, PinSpec, Severity};
use serde_json::{Value, json};

const MS: Ns = 1_000_000;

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

struct Bench {
    board: Fabric,
    now: Ns,
}
impl Bench {
    /// A chip at 3.3 V that says something with the habits in `chip`, a supply for it, and a second plug beside them.
    fn new(chip: &Value, supply: bool) -> Self {
        let mut parts = vec![
            PartSpec { pulled_out: !supply, ..part("J1", "Supply", true, &json!({}), &["P=+3V3", "N=GND"]) },
            part("J2", "Other", true, &json!({}), &["P=/SDA", "N=GND"]),
            part("U1", "Mcu", false, &json!({}), &["VDD=+3V3", "GND=GND", "IO=/SDA"]),
            part("U2", "Chip", false, chip, &["VDD=+3V3", "GND=GND", "SDA=/SDA"]),
            part("U3", "Nobody", false, &json!({}), &["VDD=+3V3", "GND=GND"]),
        ];
        parts[4].value = "XY123".into();
        let nets = ["+3V3", "GND", "/SDA"].map(String::from).to_vec();
        let model = |spec: &PartSpec| -> Option<Box<dyn Part>> {
            match spec.model.as_str() {
                "Supply" => Some(Box::new(Supply(None))),
                "Chip" => Some(Box::new(Chip {
                    after: spec.param_f64("after", 0.0) as Ns * MS,
                    every: spec.param_f64("every", 0.0) as Ns * MS,
                    lives: spec.param_f64("lives", 1e6) as u32,
                    on: false,
                })),
                _ => None,
            }
        };
        let spec = BoardSpec { name: "test".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
        Self { board: Fabric::new(&spec, model).expect("board builds"), now: 0 }
    }
    /// As the machine does: a look at the whole board every 100 ms.
    fn run(&mut self, ms: Ns) {
        let end = self.now + ms * MS;
        while self.now < end {
            self.now += 100 * MS;
            self.board.advance_to(self.now);
            self.board.inspect();
        }
    }
    fn finding(&self, brief: &str) -> &Finding {
        let all = self.board.findings();
        let known = || all.iter().map(Finding::brief).collect::<Vec<_>>();
        all.iter().find(|finding| finding.brief() == brief).unwrap_or_else(|| panic!("no {brief} in {:?}", known()))
    }
    fn is_open(&self, brief: &str) -> bool {
        self.finding(brief).is_open()
    }
}

struct Supply(Option<Branch>);
impl Part for Supply {
    fn start(&mut self, ctx: &mut Ctx) {
        let branch = ctx.branch(ctx.pin("P").expect("P"), ctx.pin("N").expect("N"));
        ctx.close_branch(branch, 0.05, 3.3);
        self.0 = Some(branch);
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, value: &Value) -> Result<(), String> {
        ctx.close_branch(self.0.ok_or("not started")?, 0.05, value.as_f64().ok_or("volts")?);
        Ok(())
    }
}

/// Says that something is wrong some time after it got its supply, once or again and again, in its first lives.
struct Chip {
    after: Ns,
    every: Ns,
    lives: u32,
    on: bool,
}
impl Part for Chip {
    fn start(&mut self, ctx: &mut Ctx) {
        ctx.require_power(ctx.pin("VDD").expect("VDD"), ctx.pin("GND").expect("GND"), 2.7, 3.6);
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        ctx.cancel(0);
        self.on = on;
        if on && self.after > 0 && self.lives > 0 {
            self.lives -= 1;
            ctx.after(self.after, 0);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        if self.every > 0 && self.lives == 0 {
            return;
        }
        ctx.report(Severity::Error, Kind::Program, &["U2"], || "it crashed");
        if self.every > 0 && self.lives > 0 {
            ctx.after(self.every, 0);
        }
    }
    fn set(&mut self, _ctx: &mut Ctx, _key: &str, value: &Value) -> Result<(), String> {
        self.lives = value.as_u64().ok_or("a number")? as u32;
        Ok(())
    }
}

#[test]
fn a_supply_that_was_not_plugged_in_is_no_problem_once_it_is() {
    let mut bench = Bench::new(&json!({}), false);
    bench.run(1000);
    let missing = bench.finding("power U2 +3V3");
    assert!(missing.is_open() && missing.message.contains("J1"), "{missing:?}");
    bench.board.plug("J1", true).unwrap();
    bench.run(200);
    let missing = bench.finding("power U2 +3V3");
    assert_eq!(missing.over_ns, Some(1100 * MS), "at the next look");
    assert!(missing.message.contains("J1"), "what was said can still be read");
    // and once more
    bench.board.plug("J1", false).unwrap();
    bench.run(1000);
    assert!(bench.is_open("power U2 +3V3"));
}

/// Two troubles of the same part at the same net: a capacitor that its data sheet asks for, and a supply that is not there.
#[test]
fn a_missing_capacitor_hides_no_other_trouble_and_outlasts_a_plug() {
    let asks = json!({ "capacitors": [{ "at": "VDD", "uf": 1.0, "without": "fails" }] });
    let mut bench = Bench::new(&asks, false);
    let says = |bench: &Bench, words: &str| {
        let mut all = bench.board.findings().iter();
        all.any(|finding| finding.is_open() && finding.message.contains(words))
    };
    bench.run(1000);
    assert!(says(&bench, "U2 has no capacitor"), "{:?}", bench.board.findings());
    assert!(says(&bench, "J1"), "the supply that is missing is said too: {:?}", bench.board.findings());
    bench.board.plug("J1", true).unwrap();
    bench.run(5000);
    assert!(!says(&bench, "J1"), "{:?}", bench.board.findings());
    assert!(says(&bench, "U2 has no capacitor"), "nobody has fitted one: {:?}", bench.board.findings());
}

/// A crash does not go away by itself, however long the board runs on, and not because something else has been touched.
#[test]
fn what_happened_once_stays_until_the_chip_starts_anew() {
    let mut bench = Bench::new(&json!({ "after": 300, "lives": 1 }), true);
    bench.run(20_000);
    assert!(bench.is_open("program U2"));
    bench.board.plug("J2", false).unwrap();
    bench.run(20_000);
    assert!(bench.is_open("program U2"), "an unrelated plug");
    bench.board.plug("J1", false).unwrap();
    bench.run(5000);
    assert!(bench.is_open("program U2"), "without a supply nothing can be said");
    bench.board.plug("J1", true).unwrap();
    bench.run(900);
    assert!(bench.is_open("program U2"), "it may still come");
    bench.run(200);
    assert_eq!(bench.finding("program U2").over_ns, Some(45_000 * MS), "since the supply is back");
}
#[test]
fn what_comes_back_is_still_so() {
    // the second time takes as long as the first, more than the shortest wait
    let mut bench = Bench::new(&json!({ "after": 3000 }), true);
    bench.run(4000);
    bench.board.plug("J1", false).unwrap();
    bench.run(100);
    bench.board.plug("J1", true).unwrap();
    for _ in 0..100 {
        bench.run(100);
        assert!(bench.is_open("program U2"));
    }
    let crash = bench.finding("program U2");
    assert_eq!((crash.count, crash.first_ns, crash.last_ns), (2, 3000 * MS, 7100 * MS));
}

#[test]
fn a_voltage_is_measured_again_after_every_change() {
    let mut bench = Bench::new(&json!({}), true);
    bench.board.set("J1", "volts", &json!(6.0)).unwrap();
    bench.run(3000);
    assert!(bench.is_open("limits U2 +3V3"));
    bench.board.plug("J2", false).unwrap();
    bench.run(3000);
    assert!(bench.is_open("limits U2 +3V3"), "it is still too high");
    bench.board.set("J1", "volts", &json!(3.3)).unwrap();
    bench.run(1000);
    assert!(!bench.is_open("limits U2 +3V3"));
    bench.board.set("J1", "volts", &json!(6.0)).unwrap();
    bench.run(100);
    assert!(bench.is_open("limits U2 +3V3"));
}

/// Two outputs that hand a wire over to each other meet for a moment. Whoever moves a plug right then has done nothing wrong.
#[test]
fn a_moment_before_a_change_is_not_judged() {
    let mut bench = Bench::new(&json!({}), true);
    bench.run(1000);
    let [mcu, chip] = ["U1", "U2"].map(|part| bench.board.part(part).unwrap());
    let [a, b] = [(mcu, "IO"), (chip, "SDA")].map(|(part, pin)| bench.board.pin_of(part, pin).unwrap());
    bench.board.drive(a, 3.3, 10.0);
    bench.board.drive(b, 0.0, 10.0);
    bench.board.plug("J2", false).unwrap();
    bench.board.release(b);
    bench.run(1000);
    let open: Vec<String> = bench.board.findings().iter().filter(|f| f.kind == Kind::Conflict).map(Finding::brief).collect();
    assert_eq!(open, Vec::<String>::new());
}

/// What comes with every message on a bus ends when the plug at that bus is pulled and it does not come any more.
#[test]
fn trouble_that_repeats_ends_with_the_plug_on_its_wire() {
    let mut bench = Bench::new(&json!({ "after": 100, "every": 700 }), true);
    bench.run(5000);
    bench.board.plug("J2", false).unwrap();
    bench.run(5000);
    assert!(bench.is_open("program U2"), "it goes on");
    bench.board.plug("J2", true).unwrap();
    bench.board.set("U2", "lives", &json!(0)).unwrap();
    bench.run(2000);
    assert!(bench.is_open("program U2"));
    bench.run(3000);
    assert!(!bench.is_open("program U2"));
}

#[test]
fn a_new_program_ends_what_was_said_about_the_old_one() {
    for lives in [1, 2] {
        let mut bench = Bench::new(&json!({ "after": 100, "lives": lives }), true);
        let chip = bench.board.part("U2").unwrap();
        bench.run(2000);
        bench.board.loads(chip, true);
        bench.run(5000);
        assert!(bench.is_open("program U2"), "while it is written");
        bench.board.loads(chip, false);
        if lives == 2 {
            bench.board.report(Severity::Error, Kind::Program, &["U2"], || "it crashed again");
        }
        bench.run(2000);
        assert_eq!(bench.is_open("program U2"), lives == 2);
        assert_eq!(bench.board.loaded(chip), (false, 1));
    }
}

#[test]
fn how_a_board_is_built_does_not_change_with_its_plugs() {
    let mut bench = Bench::new(&json!({}), true);
    bench.run(1000);
    assert!(bench.is_open("library U3"));
    bench.board.plug("J1", false).unwrap();
    bench.run(1000);
    bench.board.plug("J1", true).unwrap();
    bench.run(9000);
    assert!(bench.is_open("library U3"));
}
