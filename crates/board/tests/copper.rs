//! Edges that go through copper, with answers that are written down here: what arrives late, twice or at the neighbour has to act on
//! chips and processors like real edges. Whether the answers are right is tested where they are made.
use board::{
    Arrival, BoardSpec, Copper, Ctx, Fabric, Kind, Level, Ns, Part, PartSpec, PinEvent, PinId, PinSpec, Reply, SerialByte,
    Source, SpiTarget,
};
use serde_json::{Value, json};

const NETS: [&str; 6] = ["SCK", "MOSI", "MISO", "CS", "TX", "GND"];
const STEP: f64 = 0.1e-9;

/// Notes the bytes it gets and answers with a fixed one.
struct Memory {
    pins: Option<[PinId; 4]>,
    got: Vec<u8>,
}
impl Part for Memory {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = Some(["CS", "SCK", "MOSI", "MISO"].map(|name| ctx.pin(name).unwrap()));
    }
    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        Some(self)
    }
    fn describe(&self) -> Value {
        json!(self.got)
    }
}
impl SpiTarget for Memory {
    fn pins(&self) -> [PinId; 4] {
        self.pins.unwrap()
    }
    fn max_hz(&self) -> u32 {
        50_000_000
    }
    fn supports_mode(&self, mode: u8) -> bool {
        mode == 0
    }
    fn select(&mut self, _: &mut Ctx, _: bool) {}
    fn exchange(&mut self, _: &mut Ctx, mosi: u8) -> u8 {
        self.got.push(mosi);
        0x96
    }
    fn next_out(&self, _: &Ctx) -> u8 {
        0x96
    }
}

/// Volts over time at every other pin of the net, and at pins of a neighbour.
struct Drawn {
    sender: &'static str,
    course: fn(f64) -> f64,
    nanoseconds: f64,
    on: Vec<PinId>,
    beside: Vec<PinId>,
    beside_course: fn(f64) -> f64,
    from: PinId,
}
impl Copper for Drawn {
    fn answer(&self, source: &Source) -> Option<Reply> {
        let count = (self.nanoseconds * 1e-9 / STEP) as usize;
        let draw = |course: fn(f64) -> f64| (0..count).map(|n| course(n as f64 * STEP * 1e9) as f32).collect::<Vec<_>>();
        let _ = self.sender;
        (source.pin == self.from).then(|| Reply {
            step: STEP,
            rise: 0.0,
            pins: self.on.iter().map(|pin| Arrival { pin: *pin, volts: draw(self.course) }).collect(),
            neighbours: self.beside.iter().map(|pin| Arrival { pin: *pin, volts: draw(self.beside_course) }).collect(),
            loose: self.beside.iter().map(|pin| Arrival { pin: *pin, volts: draw(self.beside_course) }).collect(),
        })
    }
}

fn part(reference: &str, model: &str) -> PartSpec {
    let pins = NETS.iter().map(|net| PinSpec { number: (*net).into(), name: (*net).into(), net: Some((*net).into()) }).collect();
    PartSpec { reference: reference.into(), model: model.into(), pins, ..PartSpec::default() }
}
/// A plug that gives the board its supply.
struct Plug;
impl Part for Plug {
    fn start(&mut self, ctx: &mut Ctx) {
        ctx.drive(ctx.pin("+5V").unwrap(), 5.0, 0.05);
    }
}
/// U1 sends, U2 is a processor that listens, U3 a memory chip.
fn board() -> Fabric {
    let contact = PinSpec { number: "1".into(), name: "+5V".into(), net: Some("+5V".into()) };
    let plug = PartSpec { external: true, pins: vec![contact], ..part("J1", "Plug") };
    let spec = BoardSpec {
        name: "test".into(),
        processors: vec!["U1".into(), "U2".into()],
        nets: NETS.iter().chain(&["+5V"]).map(ToString::to_string).collect(),
        parts: vec![part("U1", "MCU"), part("U2", "MCU"), part("U3", "Memory"), plug],
        faults: Vec::new(),
    };
    let models: board::ModelFactory = |spec| match spec.model.as_str() {
        "Memory" => Some(Box::new(Memory { pins: None, got: Vec::new() })),
        "Plug" => Some(Box::new(Plug)),
        _ => None,
    };
    let mut fabric = Fabric::new(&spec, models).unwrap();
    for (net, volts) in [("GND", 0.0), ("SCK", 0.0), ("MOSI", 0.0), ("CS", 0.0), ("TX", 3.3)] {
        let pin = at(&fabric, "U1", net);
        fabric.drive(pin, volts, if net == "GND" { 0.05 } else { 30.0 });
    }
    let miso = at(&fabric, "U3", "MISO");
    fabric.drive(miso, 0.0, 30.0);
    fabric
}
fn at(fabric: &Fabric, part: &str, net: &str) -> PinId {
    fabric.pin_of(fabric.part(part).unwrap(), net).unwrap()
}
/// The wire `net` from U1 behaves like this.
fn drawn(fabric: &Fabric, net: &'static str, course: fn(f64) -> f64, nanoseconds: f64) -> Drawn {
    let on = ["U2", "U3"].map(|part| at(fabric, part, net)).to_vec();
    Drawn { sender: net, course, nanoseconds, on, beside: Vec::new(), beside_course: |_| 0.0, from: at(fabric, "U1", net) }
}
fn events(fabric: &mut Fabric, net: &str) -> Vec<(Ns, Level)> {
    let own = at(fabric, "U2", net);
    let events = fabric.take_events(fabric.part("U2").unwrap());
    let level = |event: &PinEvent| match event {
        PinEvent::Level { at, pin, level } if *pin == own => Some((*at, *level)),
        _ => None,
    };
    events.iter().filter_map(level).collect()
}
fn send(fabric: &mut Fabric, bytes: &[u8]) -> Vec<u8> {
    let [sck, mosi] = ["SCK", "MOSI"].map(|net| at(fabric, "U1", net));
    let miso = at(fabric, "U1", "MISO");
    bytes.iter().map(|byte| fabric.spi_transfer(Some(sck), Some(mosi), Some(miso), *byte, 10_000_000, 0)).collect()
}

/// Up at 1 ns, down between 3 and 6 ns, up again: two edges for one.
fn rings(ns: f64) -> f64 {
    if ns < 1.0 || (3.0..6.0).contains(&ns) { 0.0 } else { 1.0 }
}
/// Charges with 1 µs.
fn slow(ns: f64) -> f64 {
    1.0 - (-ns / 1000.0).exp()
}

#[test]
fn a_clock_that_rings_makes_two_bits_of_each() {
    let mut fabric = board();
    assert_eq!(send(&mut fabric, &[0xA5]), [0x96]);
    assert_eq!(fabric.state("U3"), json!([0xA5]));
    let copper = drawn(&fabric, "SCK", rings, 20.0);
    fabric.lay(Some(Box::new(copper)));
    // both edges ring, so the chip takes a bit three times... no: once more when it goes up, once more when it goes down
    let heard = send(&mut fabric, &[0xA5]);
    // A5 = 1010 0101, every bit three times
    assert_eq!(fabric.state("U3"), json!([0xA5, 0b1110_0011, 0b1000_0001, 0b1100_0111]));
    // the master takes a bit at each of its own clocks, when the chip has put out 0, 3, 6, 9... bits of 96 96 96
    let stream = [0x96_u8; 3].iter().flat_map(|byte| (0..8).map(move |n| byte << n & 0x80 != 0)).collect::<Vec<_>>();
    let expected = (0..8).fold(0_u8, |sum, bit| sum << 1 | u8::from(stream[bit * 3]));
    assert_eq!(heard, [expected]);
    let finding = fabric.findings().iter().find(|finding| finding.kind == Kind::Signal).expect("a finding");
    assert!(finding.is_about("U3") && finding.is_about("SCK"), "{}", finding.text());
    assert!(finding.evidence.iter().any(|evidence| evidence.curve.is_some()));
    assert_eq!(finding.count, 1);
    // back to ideal wires
    fabric.lay(None);
    assert_eq!(send(&mut fabric, &[0x3C]), [0x96]);
}

/// How characters arrive is worked out once, but what is wrong with it stays wrong when a computer has written another program.
#[test]
fn characters_that_come_too_slowly_do_so_with_the_next_program_too() {
    let mut fabric = board();
    let copper = drawn(&fabric, "TX", slow, 8000.0);
    fabric.lay(Some(Box::new(copper)));
    let (tx, listener) = (at(&fabric, "U1", "TX"), fabric.part("U2").unwrap());
    fabric.advance_to(1_000);
    let mut run = || {
        for _ in 0..50 {
            // half a microsecond for a bit, and the way down takes a third longer than the way up
            fabric.send_serial(tx, SerialByte::new(0x55, 2_000_000));
            fabric.advance_to(fabric.now() + 100_000_000);
            fabric.inspect();
        }
        fabric.loads(listener, true);
        fabric.loads(listener, false);
        let is_it = |finding: &&board::Finding| finding.kind == Kind::Signal && finding.is_about("U2");
        fabric.findings().iter().find(is_it).unwrap().is_open()
    };
    assert!(run());
    assert!(run());
}

#[test]
fn a_processor_hears_the_ringing_too() {
    let mut fabric = board();
    let copper = drawn(&fabric, "SCK", rings, 20.0);
    fabric.lay(Some(Box::new(copper)));
    fabric.advance_to(1_000);
    fabric.take_events(fabric.part("U2").unwrap());
    let sck = at(&fabric, "U1", "SCK");
    fabric.drive(sck, 3.3, 30.0);
    use Level::{High, Low};
    assert_eq!(events(&mut fabric, "SCK"), [(1_001, High), (1_003, Low), (1_006, High)]);
}

#[test]
fn slow_edges_arrive_later_and_short_pulses_not_at_all() {
    let mut fabric = board();
    let copper = drawn(&fabric, "SCK", slow, 8000.0);
    fabric.lay(Some(Box::new(copper)));
    let (sck, listener) = (at(&fabric, "U1", "SCK"), at(&fabric, "U2", "SCK"));
    fabric.advance_to(10_000);
    fabric.take_events(fabric.part("U2").unwrap());
    fabric.drive(sck, 3.3, 30.0);
    assert_eq!(fabric.level(listener), Level::Low);
    fabric.advance_to(20_000);
    // 0.8 and 2.0 V: it switches at 1.5 V, after ln(3.3/1.8) = 0.606 µs
    assert_eq!(events(&mut fabric, "SCK"), [(10_606, Level::High)]);
    assert_eq!(fabric.level(listener), Level::High);
    fabric.drive(sck, 0.0, 30.0);
    fabric.advance_to(20_300);
    fabric.drive(sck, 3.3, 30.0);
    fabric.advance_to(40_000);
    assert_eq!(events(&mut fabric, "SCK"), []);
}

#[test]
fn characters_need_edges_that_are_fast_enough() {
    let heard = |baud: u32| {
        let mut fabric = board();
        let mut copper = drawn(&fabric, "TX", slow, 8000.0);
        // nobody pulls the wire up but a resistor: only the way up is slow
        copper.course = slow;
        fabric.lay(Some(Box::new(copper)));
        let tx = at(&fabric, "U1", "TX");
        fabric.send_serial(tx, SerialByte::new(0x55, baud));
        let events = fabric.take_events(fabric.part("U2").unwrap());
        let byte = |event: &PinEvent| if let PinEvent::Serial { byte, .. } = event { Some(byte.value) } else { None };
        (events.iter().find_map(byte), fabric.findings().iter().any(|f| f.kind == Kind::Signal))
    };
    // up and down are equally slow here, so nothing is shifted
    assert_eq!(heard(115_200), (Some(0x55), false));
    assert_eq!(heard(1_000_000), (Some(0x55), false));
}

#[test]
fn a_neighbour_sees_a_pulse_that_nobody_sent() {
    let mut fabric = board();
    let mut copper = drawn(&fabric, "SCK", |_| 1.0, 20.0);
    copper.beside = vec![at(&fabric, "U2", "TX"), at(&fabric, "U2", "MOSI")];
    // three quarters of the swing for 4 ns
    copper.beside_course = |ns| if (2.0..6.0).contains(&ns) { 0.75 } else { 0.0 };
    fabric.lay(Some(Box::new(copper)));
    fabric.advance_to(1_000);
    fabric.take_events(fabric.part("U2").unwrap());
    let sck = at(&fabric, "U1", "SCK");
    fabric.drive(sck, 3.3, 30.0);
    // MOSI rests low and TX high: only one of them minds a positive pulse
    use Level::{High, Low};
    let mut both = events(&mut fabric, "MOSI");
    assert_eq!(both, [(1_002, High), (1_006, Low)]);
    fabric.advance_to(2_000);
    fabric.drive(sck, 0.0, 30.0);
    both = events(&mut fabric, "TX");
    assert_eq!(both, [(2_002, Low), (2_006, High)]);
    assert!(fabric.findings().iter().any(|finding| finding.kind == Kind::Signal && finding.is_about("MOSI")));
}

#[test]
fn a_probe_shows_the_shape_of_an_edge() {
    let mut fabric = board();
    let copper = drawn(&fabric, "SCK", rings, 20.0);
    fabric.lay(Some(Box::new(copper)));
    fabric.advance_to(1_000);
    let sck = at(&fabric, "U1", "SCK");
    let net = fabric.net_of(sck).unwrap();
    fabric.probe(net, true);
    fabric.take_samples();
    fabric.drive(sck, 3.3, 30.0);
    fabric.advance_to(1_004);
    let seen = |fabric: &mut Fabric| -> Vec<(Ns, i32)> {
        fabric.take_samples().iter().map(|sample| (sample.ns, (sample.volts.unwrap() * 10.0).round() as i32)).collect()
    };
    // up at 1 ns, down at 3, and the rest is still to come
    assert_eq!(seen(&mut fabric), [(1_000, 0), (1_001, 33), (1_003, 0)]);
    // the next edge comes before the wire has gone up again at 6
    fabric.advance_to(1_005);
    fabric.drive(sck, 0.0, 30.0);
    fabric.advance_to(1_100);
    let rest = seen(&mut fabric);
    assert!(rest.iter().all(|(ns, volts)| *ns >= 1_005 && *volts == 0), "{rest:?}");
}

#[test]
fn a_run_is_summed_up_for_the_review() {
    let mut fabric = board();
    let mut copper = drawn(
        &fabric,
        "SCK",
        |ns| {
            if ns < 1.0 {
                0.0
            } else if ns < 3.0 {
                1.4
            } else {
                1.0
            }
        },
        20.0,
    );
    copper.beside = vec![at(&fabric, "U2", "TX"), at(&fabric, "U2", "MOSI")];
    copper.beside_course = |ns| if (2.0..6.0).contains(&ns) { 0.1 } else { 0.0 };
    fabric.lay(Some(Box::new(copper)));
    assert!(fabric.copper_run().unwrap().disturbed.is_empty());
    let sck = at(&fabric, "U1", "SCK");
    fabric.drive(sck, 3.3, 30.0);
    fabric.advance_to(5_000);
    let run = fabric.copper_run().unwrap();
    // 40 % of 3.3 V too much on its own wire, a tenth beside it, and nobody took either for an edge
    let of = |coupled: bool| {
        run.disturbed.iter().filter(move |seen| seen.coupled == coupled).map(|seen| seen.volts).collect::<Vec<_>>()
    };
    assert!(of(false).iter().all(|volts| (volts - 1.32).abs() < 0.01) && of(false).len() == 2, "{:?}", of(false));
    assert!(of(true).iter().all(|volts| (volts - 0.33).abs() < 0.01) && of(true).len() == 2);
    assert!(run.disturbed.iter().all(|seen| !seen.crossed && seen.by == sck));
    fabric.lay(None);
    assert!(fabric.copper_run().is_none());
}
