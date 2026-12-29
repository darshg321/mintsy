//! The engine through its public API, with small hand-made parts.
use board::{
    BoardSpec, Branch, Ctx, Fabric, Finding, I2cResult, I2cTarget, Kind, Level, Part, PartSpec, PinEvent, PinId, PinSpec,
    SerialByte, Severity, SpiTarget, TraceEvent, VideoSignal, Wave,
};
use serde_json::{Value, json};

/// "U1 MCU PA5=/SCK GND=GND ohms:100"
fn part(line: &str) -> PartSpec {
    let mut words = line.split_whitespace();
    let mut spec = PartSpec {
        reference: words.next().expect("reference").into(),
        model: words.next().expect("model").into(),
        ..PartSpec::default()
    };
    for (index, word) in words.enumerate() {
        if let Some((key, value)) = word.split_once(':') {
            spec.params.insert(key.into(), serde_json::from_str(value).unwrap_or(json!(value)));
        } else {
            let (name, net) = word.split_once('=').expect("pin=net");
            let net = (net != "-").then(|| net.to_string());
            spec.pins.push(PinSpec { number: (index + 1).to_string(), name: name.into(), net });
        }
    }
    spec
}
fn board(lines: &[&str]) -> Fabric {
    let parts: Vec<PartSpec> = lines.iter().map(|l| part(l)).collect();
    let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
    nets.sort();
    nets.dedup();
    let spec = BoardSpec { name: "test".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
    Fabric::new(&spec, models).expect("board builds")
}
fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    match spec.model.as_str() {
        "Supply" => Some(Box::new(Supply { volts: spec.param_f64("volts", 3.3), ohms: spec.param_f64("ohms", 0.05) })),
        "Chip" => Some(Box::new(Chip::default())),
        "Listener" => Some(Box::new(Listener::default())),
        "Translator" => Some(Box::new(Translator)),
        "Inverter" => Some(Box::new(Inverter::default())),
        "Diode" => Some(Box::new(Diode::default())),
        "Camera" => Some(Box::new(Camera)),
        "Watcher" => Some(Box::new(Watcher::default())),
        _ => None,
    }
}
/// What is wrong where: "silent U2 supply".
fn codes(fabric: &Fabric) -> Vec<String> {
    fabric.findings().iter().map(Finding::brief).collect()
}
fn message(fabric: &Fabric, brief: &str) -> String {
    let found = fabric.findings().iter().find(|f| f.brief() == brief);
    found.unwrap_or_else(|| panic!("no {brief} in {:?}", fabric.findings())).text()
}
fn pin(fabric: &Fabric, name: &str) -> PinId {
    fabric.pin_of(fabric.processors()[0], name).expect("pin exists")
}
fn events(fabric: &mut Fabric) -> Vec<PinEvent> {
    fabric.take_events(fabric.processors()[0])
}

struct Supply {
    volts: f64,
    ohms: f64,
}
impl Part for Supply {
    fn start(&mut self, ctx: &mut Ctx) {
        let out = ctx.pin("OUT").expect("OUT");
        ctx.drive(out, self.volts, self.ohms);
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        let out = ctx.pin("OUT").expect("OUT");
        match (key, value.as_f64()) {
            ("volts", Some(volts)) => ctx.drive(out, volts, self.ohms),
            _ => return Err(format!("no setting named {key}")),
        }
        Ok(())
    }
}

/// An SPI echo chip at mode 0 and an I2C chip at 0x42 in one package.
#[derive(Default)]
struct Chip {
    spi: Option<[PinId; 4]>,
    i2c: Option<[PinId; 2]>,
    last: u8,
    selected: Vec<bool>,
}
impl Part for Chip {
    fn start(&mut self, ctx: &mut Ctx) {
        let pins = ["CS", "SCK", "SDI", "SDO"].map(|n| ctx.pin(n));
        if let [Some(cs), Some(sck), Some(sdi), Some(sdo)] = pins {
            self.spi = Some([cs, sck, sdi, sdo]);
        }
        self.i2c = ctx.pin("SCL").zip(ctx.pin("SDA")).map(|(c, d)| [c, d]);
        if let (Some(vcc), Some(gnd)) = (ctx.pin("VCC"), ctx.pin("GND")) {
            ctx.require_power(vcc, gnd, 2.7, 3.6);
        }
    }
    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        self.spi.is_some().then_some(self as &mut dyn SpiTarget)
    }
    fn i2c(&mut self) -> Option<&mut dyn I2cTarget> {
        self.i2c.is_some().then_some(self as &mut dyn I2cTarget)
    }
    fn describe(&self) -> Value {
        json!({ "last": self.last, "selected": self.selected })
    }
}
impl SpiTarget for Chip {
    fn pins(&self) -> [PinId; 4] {
        self.spi.expect("SPI pins")
    }
    fn max_hz(&self) -> u32 {
        10_000_000
    }
    fn supports_mode(&self, mode: u8) -> bool {
        mode == 0
    }
    fn select(&mut self, _ctx: &mut Ctx, selected: bool) {
        self.selected.push(selected);
    }
    fn exchange(&mut self, _ctx: &mut Ctx, mosi: u8) -> u8 {
        std::mem::replace(&mut self.last, mosi) ^ 0x80
    }
}
impl I2cTarget for Chip {
    fn pins(&self) -> [PinId; 2] {
        self.i2c.expect("I2C pins")
    }
    fn start(&mut self, _ctx: &mut Ctx, address: u8, read: bool) -> bool {
        address == 0x42 || (address == 0 && !read)
    }
    fn write(&mut self, _ctx: &mut Ctx, value: u8) -> bool {
        self.last = value;
        true
    }
    fn read(&mut self, _ctx: &mut Ctx) -> u8 {
        self.last
    }
    fn stop(&mut self, _ctx: &mut Ctx) {}
}

#[derive(Default)]
struct Listener {
    bytes: Vec<u8>,
    levels: Vec<Level>,
    waves: usize,
}
impl Part for Listener {
    fn start(&mut self, ctx: &mut Ctx) {
        if let Some(rx) = ctx.pin("RX") {
            ctx.listen(rx, 115_200, false);
        }
    }
    fn on_level(&mut self, _ctx: &mut Ctx, _pin: PinId, level: Level) {
        self.levels.push(level);
    }
    fn on_serial(&mut self, _ctx: &mut Ctx, _pin: PinId, byte: SerialByte) {
        self.bytes.push(byte.value);
    }
    fn on_wave(&mut self, _ctx: &mut Ctx, _pin: PinId, _wave: &std::rc::Rc<Wave>) {
        self.waves += 1;
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        let tx = ctx.pin("TX").expect("TX");
        ctx.send_serial(tx, SerialByte::new(token as u8, 115_200));
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "say" => ctx.after(value.as_u64().expect("delay"), 0x33),
            "thresholds" => {
                let volts = |n: usize| value[n].as_f64().expect("volts");
                ctx.set_thresholds(ctx.pin("IN").expect("IN"), volts(0), volts(1));
            }
            "drive" => ctx.drive_logic(ctx.pin("TX").expect("TX"), value.as_bool().expect("level")),
            _ => return Err("unknown".into()),
        }
        Ok(())
    }
    fn describe(&self) -> Value {
        json!({ "bytes": self.bytes, "levels": self.levels, "waves": self.waves })
    }
}

/// Two channels like a TXS0102.
struct Translator;
impl Part for Translator {
    fn start(&mut self, ctx: &mut Ctx) {
        for (a, b) in [("A1", "B1"), ("A2", "B2")] {
            if let (Some(a), Some(b)) = (ctx.pin(a), ctx.pin(b)) {
                ctx.join(a, b);
            }
        }
    }
}

/// Drives its output to the opposite of its input: a loop when they are joined.
#[derive(Default)]
struct Inverter {
    high: Option<bool>,
}
impl Part for Inverter {
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let (input, output) = (ctx.pin("IN").expect("IN"), ctx.pin("OUT").expect("OUT"));
        let high = ctx.volts(input).unwrap_or(0.0) < 1.5;
        self.high = Some(high);
        ctx.drive(output, if high { 3.3 } else { 0.0 }, 50.0);
    }
}

#[derive(Default)]
struct Diode {
    branch: Option<Branch>,
    on: bool,
}
impl Part for Diode {
    fn start(&mut self, ctx: &mut Ctx) {
        self.branch = ctx.pin("A").zip(ctx.pin("K")).map(|(a, k)| ctx.branch(a, k));
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let (a, k, branch) = (ctx.pin("A").expect("A"), ctx.pin("K").expect("K"), self.branch.expect("branch"));
        let volts = |p| ctx.volts(p).unwrap_or(0.0);
        self.on = if self.on { ctx.branch_amps(branch) > 0.0 } else { volts(a) - volts(k) > 0.3 };
        if self.on { ctx.close_branch(branch, 0.1, 0.3) } else { ctx.open_branch(branch) }
    }
}

#[derive(Default)]
struct Watcher(Option<VideoSignal>);
impl Part for Watcher {
    fn on_video(&mut self, ctx: &mut Ctx, pin: PinId) {
        self.0 = ctx.video(pin);
    }
    fn describe(&self) -> Value {
        json!(self.0)
    }
}

struct Camera;
impl Part for Camera {
    fn start(&mut self, ctx: &mut Ctx) {
        let video = ctx.pin("VIDEO").expect("VIDEO");
        ctx.set_video(video, Some(VideoSignal { source: "CAM1".into(), ..VideoSignal::default() }));
    }
}

// ---- voltages ----------------------------------------------------------------------------------------------
#[test]
fn divider_and_pull_up_settle() {
    let mut fabric = board(&[
        "U1 MCU GND=GND VB=+BATT PA1=/SENSE PB1=/SDA",
        "R1 Resistor 1=+BATT 2=/SENSE ohms:100e3",
        "R2 Resistor 1=/SENSE 2=GND ohms:10e3",
        "R3 Resistor 1=+BATT 2=/SDA ohms:2.2e3",
    ]);
    let (battery, sense, sda) = (pin(&fabric, "VB"), pin(&fabric, "PA1"), pin(&fabric, "PB1"));
    assert_eq!(fabric.volts(battery), Some(0.0), "the divider pulls an unpowered rail to ground");
    fabric.drive(battery, 7.4, 0.01);
    assert!((fabric.volts(sense).expect("driven") - 7.4 / 11.0).abs() < 1e-4);
    assert_eq!(fabric.level(sda), Level::High);
    fabric.drive(sda, 0.0, 30.0);
    assert_eq!(fabric.level(sda), Level::Low);
    fabric.release(sda);
    assert_eq!(fabric.level(sda), Level::High);
}

#[test]
fn undriven_nets_float() {
    let mut fabric = board(&["U1 MCU GND=GND PA0=/A PA1=/B PA2=-", "R1 Resistor 1=/A 2=/B ohms:10e3"]);
    let [a, b, c] = ["PA0", "PA1", "PA2"].map(|n| pin(&fabric, n));
    assert_eq!((fabric.volts(a), fabric.level(b), fabric.level(c)), (None, Level::Floating, Level::Floating));
    fabric.drive(a, 3.3, 30.0);
    assert_eq!(fabric.level(b), Level::High);
    fabric.drive(c, 3.3, 30.0);
    fabric.release(a);
    assert_eq!(fabric.volts(b), None);
    assert!(codes(&fabric).is_empty(), "{:?}", fabric.findings());
}

/// Two bits of a colour go up while a third goes down: between the moves the wire behind the resistors would dip. Plain wires are heard in
/// their order, before the wire that has to be solved.
#[test]
fn pins_that_move_together_are_solved_once() {
    let made = || {
        let ladder = ["R1 Resistor 1=/A 2=/MID ohms:1e3", "R2 Resistor 1=/B 2=/MID ohms:1e3", "R3 Resistor 1=/C 2=/MID ohms:1e3"];
        let chip = "U1 MCU GND=GND PA0=/A PA1=/B PA2=/C PA3=/X PA4=/Y PA5=/MID PA6=/X PA7=/Y";
        let mut fabric = board(&[&[chip][..], &ladder].concat());
        let pins = ["PA0", "PA1", "PA2", "PA3", "PA4", "PA5"].map(|name| pin(&fabric, name));
        for (pin, volts) in pins.into_iter().zip([3.3, 3.3, 0.0, 0.0, 0.0]) {
            fabric.drive(pin, volts, 30.0);
        }
        events(&mut fabric);
        (fabric, pins)
    };
    let moves = |fabric: &mut Fabric, [a, b, c, x, y, _]: [PinId; 6]| {
        for (pin, volts) in [(x, 3.3), (a, 0.0), (b, 0.0), (c, 3.3), (y, 3.3), (b, 3.3)] {
            fabric.drive(pin, volts, 30.0);
        }
    };
    let heard = |fabric: &mut Fabric| -> Vec<(String, Level)> {
        let all = events(fabric);
        let level = |event: &PinEvent| {
            let PinEvent::Level { pin, level, .. } = event else { return None };
            Some((fabric.net_name(fabric.net_of(*pin)?).to_owned(), *level))
        };
        all.iter().filter_map(level).collect()
    };
    let (mut one_by_one, pins) = made();
    moves(&mut one_by_one, pins);
    let (mut together, pins) = made();
    together.together(|fabric| moves(fabric, pins));
    assert_eq!(together.volts(pins[5]), one_by_one.volts(pins[5]));
    assert!(together.volts(pins[5]).is_some_and(|volts| (volts - 2.2).abs() < 0.01));
    let dips = |heard: &[(String, Level)]| heard.iter().filter(|(net, _)| net == "/MID").count();
    let (apart, at_once) = (heard(&mut one_by_one), heard(&mut together));
    assert!(dips(&apart) > 0 && dips(&at_once) == 0, "{apart:?} {at_once:?}");
    let plain = |heard: &[(String, Level)]| {
        heard.iter().filter(|(net, _)| ["/X", "/Y"].contains(&net.as_str())).cloned().collect::<Vec<_>>()
    };
    assert!(plain(&at_once) == plain(&apart) && plain(&at_once).len() == 4, "{at_once:?}");
}

#[test]
fn level_changes_reach_only_the_pins_concerned() {
    let mut fabric = board(&["U1 MCU GND=GND PA0=/A PA1=/B PA2=/A", "X1 Listener IN=/A", "X2 Listener IN=/B"]);
    events(&mut fabric);
    let a = pin(&fabric, "PA0");
    fabric.drive(a, 3.3, 30.0);
    fabric.drive(a, 3.3, 30.0);
    fabric.drive(a, 0.0, 30.0);
    let events = events(&mut fabric);
    assert_eq!(events.len(), 4, "both MCU pins on the net, twice: {events:?}");
    let state = fabric.describe();
    assert_eq!(state["parts"]["X1"]["state"]["levels"], json!(["high", "low"]));
    assert_eq!(state["parts"]["X2"]["state"]["levels"], json!([]));
}

#[test]
fn diodes_pick_the_higher_supply() {
    let mut fabric = board(&[
        "U1 MCU GND=GND VIN=/OUT",
        "P1 Supply OUT=/A volts:5",
        "P2 Supply OUT=/B volts:4",
        "D1 Diode A=/A K=/OUT",
        "D2 Diode A=/B K=/OUT",
        "R1 Resistor 1=/OUT 2=GND ohms:100",
    ]);
    let out = pin(&fabric, "VIN");
    let volts = fabric.volts(out).expect("supplied");
    assert!((volts - 4.7 / (1.0 + 0.15 / 100.0)).abs() < 1e-3, "{volts}");
    fabric.set("P1", "volts", &json!(0.0)).expect("setting");
    assert!((fabric.volts(out).expect("supplied") - 3.7).abs() < 0.01, "the other one takes over");
    assert!(codes(&fabric).is_empty(), "{:?}", fabric.findings());
}

#[test]
fn an_oscillating_board_is_reported_and_not_simulated_forever() {
    let mut fabric = board(&["U1 MCU GND=GND PA0=/LOOP", "U2 Inverter IN=/LOOP OUT=/LOOP"]);
    assert_eq!(codes(&fabric), ["power U2 unrest"]);
    fabric.advance_to(1_000_000);
}

// ---- abuse -------------------------------------------------------------------------------------------------
#[test]
fn fighting_outputs_are_reported_once_with_both_names() {
    let mut fabric = board(&["U1 MCU GND=GND PA0=/A PA1=/A"]);
    let [a, b] = ["PA0", "PA1"].map(|n| pin(&fabric, n));
    fabric.drive(a, 3.3, 30.0);
    for _ in 0..3 {
        fabric.drive(b, 0.0, 30.0);
        fabric.drive(b, 3.3, 30.0);
    }
    fabric.advance_to(1_000_000);
    assert_eq!(codes(&fabric).len(), 0, "a glitch harms nobody");
    for n in 2..5 {
        fabric.drive(b, 0.0, 30.0);
        fabric.advance_to(n * 1_000_000);
        fabric.drive(b, 3.3, 30.0);
    }
    let text = message(&fabric, "conflict U1 /A");
    assert!(text.contains("PA0") && text.contains("PA1") && text.contains("44 mA") && text.contains("1.65 V"), "{text}");
    assert_eq!(fabric.findings().len(), 1);
    assert_eq!(fabric.findings()[0].severity, Severity::Error);
}

#[test]
fn a_shorted_supply_sags_and_switches_chips_off() {
    let lines = ["U1 MCU GND=GND PA0=/A", "P1 Supply OUT=+3V3 ohms:0.1", "U2 Chip VCC=+3V3 GND=GND SCL=/A SDA=/A"];
    let healthy = board(&lines);
    assert_eq!(healthy.describe()["parts"]["U2"]["powered"], json!(true));
    let shorted = board(&[lines[0], lines[1], lines[2], "R9 Resistor 1=+3V3 2=GND ohms:0.01"]);
    assert_eq!(shorted.describe()["parts"]["U2"]["powered"], json!(false));
    let text = message(&shorted, "power P1 +3V3");
    assert!(text.contains("30.0 A") && text.contains("R9") && text.contains("GND"), "{text}");
}

#[test]
fn a_signal_tied_to_a_rail_is_reported() {
    let mut fabric = board(&["U1 MCU GND=GND PA0=GND PA1=+3V3", "P1 Supply OUT=+3V3"]);
    let [a, b] = ["PA0", "PA1"].map(|n| pin(&fabric, n));
    fabric.drive(a, 3.3, 30.0);
    fabric.drive(b, 0.0, 30.0);
    fabric.advance_to(1_000_000);
    assert_eq!(codes(&fabric), ["conflict U1 GND", "conflict U1 +3V3"]);
    assert!(fabric.findings()[0].text().contains("110 mA"), "{}", fabric.findings()[0].text());
}

#[test]
fn battery_voltage_on_a_logic_pin_is_reported() {
    let mut fabric = board(&[
        "U1 MCU GND=GND PA0=+BATT PA1=/WEAK VDD=+3V3",
        "P1 Supply OUT=+BATT volts:7.4",
        "P2 Supply OUT=+3V3",
        "R1 Resistor 1=+BATT 2=/WEAK ohms:100e3",
        "U2 Chip VCC=+BATT GND=GND SCL=/X SDA=/X",
    ]);
    for name in ["PA0", "PA1"] {
        let pin = pin(&fabric, name);
        fabric.limit_volts(pin, -0.3, 5.5);
    }
    // through a resistor it has to last: a supply that is about to start is fed a little by others for a moment
    assert_eq!(codes(&fabric), ["limits U2 +BATT", "limits U1 +BATT"]);
    fabric.advance_to(25_000_000);
    let mut found: Vec<_> = fabric.findings().iter().map(|f| (f.brief(), f.severity)).collect();
    found.sort();
    let wanted = [("U1 +BATT", Severity::Error), ("U1 /WEAK", Severity::Warning), ("U2 +BATT", Severity::Error)];
    assert_eq!(found, wanted.map(|(place, severity)| (format!("limits {place}"), severity)));
}

/// Weak pulses beyond a rating are found too, though each is over before anybody looks: they come back.
#[test]
fn a_weak_voltage_that_comes_and_goes_is_reported_when_it_comes_back() {
    let mut fabric =
        board(&["U1 MCU GND=GND PA0=/WEAK PA1=/IN", "R1 Resistor 1=/IN 2=/WEAK ohms:10e3", "R2 Resistor 1=/WEAK 2=GND ohms:1e6"]);
    let (input, weak) = (pin(&fabric, "PA1"), pin(&fabric, "PA0"));
    fabric.limit_volts(weak, -0.3, 4.0);
    let pulse = |fabric: &mut Fabric, from: u64| {
        fabric.advance_to(from);
        fabric.drive(input, 5.0, 30.0);
        fabric.advance_to(from + 1_000_000);
        fabric.drive(input, 0.0, 30.0);
    };
    pulse(&mut fabric, 0);
    fabric.advance_to(100_000_000);
    assert!(codes(&fabric).is_empty(), "{:?}", codes(&fabric));
    pulse(&mut fabric, 100_000_000);
    assert_eq!(codes(&fabric), ["limits U1 /WEAK"]);
}

#[test]
fn ratings_can_follow_a_supply() {
    let mut fabric = board(&["U1 MCU GND=GND PA0=/A", "R1 Resistor 1=/A 2=GND ohms:10e3"]);
    let a = pin(&fabric, "PA0");
    fabric.drive(a, 3.3, 30.0);
    assert!(codes(&fabric).is_empty(), "{:?}", fabric.findings());
    fabric.limit_volts(a, -0.3, 2.3);
    assert_eq!(codes(&fabric), ["limits U1 /A"], "found without any voltage changing");
    assert!(message(&fabric, "limits U1 /A").contains("2.3 V"));
}

#[test]
fn changed_thresholds_take_the_present_voltage_as_the_old_level() {
    let mut fabric = board(&["U1 MCU GND=GND PA0=/A", "X1 Listener IN=/A"]);
    let a = pin(&fabric, "PA0");
    fabric.drive(a, 3.3, 30.0);
    fabric.set("X1", "thresholds", &json!([1.5, 3.5])).expect("setting"); // 5 V CMOS: 3.3 V is neither
    fabric.drive(a, 5.0, 30.0);
    fabric.drive(a, 3.3, 30.0);
    assert_eq!(fabric.describe()["parts"]["X1"]["state"]["levels"], json!(["high", "high", "floating"]));
}

// ---- buses -------------------------------------------------------------------------------------------------
const SPI: [&str; 3] = [
    "U1 MCU GND=GND PA4=/CS PA5=/SCK PA6=/MISO PA7=/MOSI PB3=/SCK2",
    "P1 Supply OUT=+3V3",
    "U2 Chip VCC=+3V3 GND=GND CS=/CS SCK=/SCK SDI=/MOSI SDO=/MISO",
];
fn transfer(fabric: &mut Fabric, sck: &str, byte: u8) -> u8 {
    let [cs, sck, miso, mosi] = ["PA4", sck, "PA6", "PA7"].map(|n| pin(fabric, n));
    fabric.drive(cs, 3.3, 30.0);
    fabric.drive(cs, 0.0, 30.0);
    fabric.spi_transfer(Some(sck), Some(mosi), Some(miso), byte, 1_000_000, 0);
    let answer = fabric.spi_transfer(Some(sck), Some(mosi), Some(miso), 0, 1_000_000, 0);
    fabric.drive(cs, 3.3, 30.0);
    answer
}

#[test]
fn spi_reaches_the_selected_chip() {
    let mut fabric = board(&SPI);
    assert_eq!(transfer(&mut fabric, "PA5", 0x12), 0x92);
    assert_eq!(fabric.describe()["parts"]["U2"]["state"]["selected"], json!([true, false]));
    assert!(codes(&fabric).is_empty(), "{:?}", fabric.findings());
    let [cs, sck, miso, mosi] = ["PA4", "PA5", "PA6", "PA7"].map(|n| pin(&fabric, n));
    assert_eq!(fabric.spi_transfer(Some(sck), Some(mosi), Some(miso), 1, 1_000_000, 0), 0xFF, "not selected");
    fabric.drive(cs, 0.0, 30.0);
    fabric.spi_transfer(Some(sck), Some(mosi), Some(miso), 0x55, 24_000_000, 3);
    assert_eq!(codes(&fabric), ["signal U2 SPI", "limits U2 clock"]);
    assert_eq!(fabric.describe()["parts"]["U2"]["state"]["last"], json!(0x2A), "in the wrong mode bits arrive shifted");
    assert_eq!(fabric.spi_transfer(Some(sck), Some(mosi), Some(miso), 0, 1_000_000, 3), (0x2A_u8 ^ 0x80) << 1 | 1);
}

#[test]
fn spi_mistakes_are_explained() {
    let swapped = "U2 Chip VCC=+3V3 GND=GND CS=/CS SCK=/SCK SDI=/MISO SDO=/MOSI";
    let mut fabric = board(&[SPI[0], SPI[1], swapped]);
    assert_eq!(transfer(&mut fabric, "PA5", 0x12), 0xFF);
    assert_eq!(codes(&fabric), ["silent U2 wiring"]);

    let mut fabric = board(&SPI);
    assert_eq!(transfer(&mut fabric, "PB3", 0x12), 0xFF);
    let text = message(&fabric, "silent U2 wiring");
    assert!(text.contains("/SCK,") && text.contains("/SCK2"), "{text}");

    let mut fabric = board(&[SPI[0], SPI[1], "U2 Chip VCC=- GND=GND CS=/CS SCK=/SCK SDI=/MOSI SDO=/MISO"]);
    transfer(&mut fabric, "PA5", 0x12);
    assert_eq!(codes(&fabric), ["silent U2 supply"]);

    let mut fabric = board(&[SPI[0], "P1 Supply OUT=+3V3 volts:1", SPI[2]]);
    transfer(&mut fabric, "PA5", 0x12);
    let text = message(&fabric, "silent U2 supply");
    assert!(text.contains("VCC): 1.00 V"), "{text}");

    let mut fabric = board(&[SPI[0], SPI[1], "U2 Chip VCC=+3V3 GND=GND CS=- SCK=/SCK SDI=/MOSI SDO=/X"]);
    transfer(&mut fabric, "PA5", 0x12);
    assert_eq!(codes(&fabric), ["level U2"]);

    let mut fabric = board(&[SPI[0], SPI[1], "U2 Chip VCC=+3V3 GND=GND CS=/CS SCK=/SCK SDI=/X SDO=/Y"]);
    transfer(&mut fabric, "PA5", 0x12);
    assert_eq!(codes(&fabric), ["silent U2 wiring"]);

    let mut fabric = board(&[SPI[0], SPI[1], SPI[2], "U3 Chip VCC=+3V3 GND=GND CS=/CS SCK=/SCK SDI=/MOSI SDO=/MISO"]);
    transfer(&mut fabric, "PA5", 0x12);
    assert_eq!(codes(&fabric), ["conflict U2 U3"]);
}

/// The first is the worse one, and says nothing about the second.
#[test]
fn two_troubles_of_one_part_do_not_hide_each_other() {
    let says = |fabric: &Fabric, words: &str| fabric.findings().iter().any(|finding| finding.message.contains(words));
    let mut fabric = board(&[
        "PS1 Supply OUT=+3V3",
        "PS2 Supply OUT=GND volts:0",
        "PS3 Supply OUT=+12V volts:12",
        "U1 MCU PB0=/CS PA5=/SCK PA7=/MOSI PA6=/MISO PA1=/OUT",
        "U2 Chip VCC=+3V3 GND=GND CS=/CS SCK=/SCK SDI=/MOSI SDO=/MISO",
        "R1 Resistor 1=/OUT 2=+12V ohms:20",
    ]);
    let cs = pin(&fabric, "PB0");
    fabric.drive(cs, 0.0, 30.0);
    fabric.report(Severity::Error, Kind::Limits, &["U2"], || "U2 gets far too hot");
    let wires = ["PA5", "PA7", "PA6"].map(|name| Some(pin(&fabric, name)));
    fabric.spi_transfer(wires[0], wires[1], wires[2], 0x55, 50_000_000, 0);
    assert!(says(&fabric, "the clock of U2 is faster"), "{:?}", fabric.findings());
    // what tells them apart can be asked for
    let [hot, fast] = fabric.findings() else { panic!("two: {:?}", fabric.findings()) };
    assert_eq!((hot.about.as_deref(), fast.about.as_deref(), fast.brief().as_str()), (None, Some("clock"), "limits U2 clock"));
    assert!(!hot.is_same(fast) && fast.is_same(&Finding { message: String::new(), count: 7, ..fast.clone() }));
    assert_eq!(serde_json::to_value(fast).expect("JSON")["about"], "clock");
    assert!(serde_json::to_value(hot).expect("JSON").get("about").is_none());
    // more current than an output can take, at a voltage that its pin does not survive
    let out = pin(&fabric, "PA1");
    fabric.limit_volts(out, -0.3, 4.0);
    fabric.drive(out, 0.0, 30.0);
    fabric.advance_to(30_000_000);
    assert!(says(&fabric, "/OUT is outside of what U1 pin"), "{:?}", fabric.findings());
    assert!(says(&fabric, "has to deliver more current"), "{:?}", fabric.findings());
}

#[test]
fn a_select_that_only_floats_is_no_selection() {
    let mut fabric = board(&[
        "U1 MCU GND=GND PA4=/CS PA5=/SCK PA6=/MISO PA7=/MOSI PB0=/CS2 PC10=/SCK2",
        SPI[1],
        "U2 Chip VCC=+3V3 GND=GND CS=/CS SCK=/CUT SDI=/MOSI SDO=/MISO",
        "U6 Chip VCC=+3V3 GND=GND CS=/CS2 SCK=/SCK2 SDI=/MOSI SDO=/MISO",
    ]);
    let select = pin(&fabric, "PB0");
    fabric.drive(select, 3.3, 30.0);
    transfer(&mut fabric, "PA5", 0x12);
    fabric.release(select);
    fabric.drive(select, 3.3, 30.0);
    assert_eq!(codes(&fabric), ["silent U2 wiring"]);
    assert_eq!(fabric.describe()["parts"]["U6"]["state"]["selected"], json!([]));
}

#[test]
fn lines_shorted_to_a_rail_carry_nothing() {
    let mut fabric = board(&[
        "U1 MCU GND=GND PA4=/CS PA5=/SCK PA6=GND PA7=/MOSI",
        SPI[1],
        "U2 Chip VCC=+3V3 GND=GND CS=/CS SCK=/SCK SDI=/MOSI SDO=GND",
    ]);
    assert_eq!(transfer(&mut fabric, "PA5", 0x12), 0x00);
    assert_eq!(codes(&fabric), ["silent U2 wiring"]);
    let mut fabric = board(&[
        "U1 MCU GND=GND PA4=/CS PA5=GND PA6=/MISO PA7=/MOSI",
        SPI[1],
        "U2 Chip VCC=+3V3 GND=GND CS=/CS SCK=GND SDI=/MOSI SDO=/MISO",
    ]);
    assert_eq!(transfer(&mut fabric, "PA5", 0x12), 0xFF);
    assert_eq!(codes(&fabric), ["silent U2 wiring"]);
    let mut fabric = board(&["U1 MCU GND=GND PB6=+3V3 PB7=/SDA PA9=GND", SPI[1], "R1 Resistor 1=/SDA 2=+3V3 ohms:2200"]);
    let [scl, sda, tx] = ["PB6", "PB7", "PA9"].map(|n| pin(&fabric, n));
    assert_eq!(fabric.i2c_start(Some(scl), Some(sda), 0x42, false), I2cResult::Nack);
    fabric.send_serial(tx, SerialByte::new(0, 9600));
    assert_eq!(codes(&fabric), ["conflict U1 +3V3", "conflict U1 GND"]);
}

#[test]
fn signals_pass_series_resistors_and_level_shifters() {
    let mut fabric = board(&[
        SPI[0],
        SPI[1],
        "U2 Chip VCC=+3V3 GND=GND CS=/CS SCK=/SCK_R SDI=/MOSI SDO=/MISO",
        "R1 Resistor 1=/SCK 2=/SCK_R ohms:33",
    ]);
    assert_eq!(transfer(&mut fabric, "PA5", 0x12), 0x92);

    let mut fabric = board(&[
        "U1 MCU GND=GND PB6=/SCL PB7=/SDA",
        "P1 Supply OUT=+3V3",
        "U2 Chip VCC=+3V3 GND=GND SCL=/SCL5 SDA=/SDA5",
        "Q1 NMosfet G=+3V3 S=/SCL D=/SCL5",
        "Q2 NMosfet G=+3V3 S=/SDA D=/SDA5",
        "R1 Resistor 1=/SCL 2=+3V3 ohms:4.7e3",
        "R2 Resistor 1=/SDA 2=+3V3 ohms:4.7e3",
    ]);
    let [scl, sda] = ["PB6", "PB7"].map(|n| Some(pin(&fabric, n)));
    assert_eq!(fabric.i2c_start(scl, sda, 0x42, false), I2cResult::Ack);
}

#[test]
fn a_part_can_declare_that_signals_pass_through_it() {
    let mut fabric = board(&[
        "U1 MCU GND=GND PB6=/SCL PB7=/SDA",
        "P1 Supply OUT=+3V3",
        "U2 Chip VCC=+3V3 GND=GND SCL=/SCL18 SDA=/SDA18",
        "U3 Translator A1=/SCL18 B1=/SCL A2=/SDA18 B2=/SDA",
        "R1 Resistor 1=/SCL 2=+3V3 ohms:4.7e3",
        "R2 Resistor 1=/SDA 2=+3V3 ohms:4.7e3",
    ]);
    let [scl, sda] = ["PB6", "PB7"].map(|n| Some(pin(&fabric, n)));
    assert_eq!(fabric.i2c_start(scl, sda, 0x42, false), I2cResult::Ack);
    assert!(fabric.i2c_write(scl, 0x77));
    assert_eq!(fabric.i2c_read(scl), 0x77);
}

/// A program that counts on a chip that is not there is told so. Scans and drivers that look for a chip are none of that.
#[test]
fn an_address_without_a_chip_is_reported_when_a_program_insists() {
    let parts = [
        "U1 MCU GND=GND PB6=/SCL PB7=/SDA",
        "P1 Supply OUT=+3V3",
        "R1 Resistor 1=/SCL 2=+3V3 ohms:2.2e3",
        "R2 Resistor 1=/SDA 2=+3V3 ohms:2.2e3",
        "U2 Chip VCC=+3V3 GND=GND SCL=/SCL SDA=/SDA", // at 42h
    ];
    let mut fabric = board(&parts);
    let ask = |fabric: &mut Fabric, addresses: &[u8]| {
        let [scl, sda] = ["PB6", "PB7"].map(|n| Some(pin(fabric, n)));
        for address in addresses {
            fabric.i2c_start(scl, sda, *address, false);
            fabric.i2c_stop(scl);
        }
    };
    let scan: Vec<u8> = (8..120).collect();
    let second = |n: u64| n * 1_100_000_000;
    // a flight controller looks for its compass, restarts and looks again, and somebody lists the bus every second
    for n in 0..6 {
        fabric.advance_to(second(n));
        if n < 3 {
            ask(&mut fabric, &[0x1E, 0x1E, 0x1E, 0x42]);
        }
        ask(&mut fabric, &scan);
    }
    assert!(fabric.findings().is_empty(), "{:?}", fabric.findings());
    // a program that does not notice: once per second, on a bus that nobody else looks at
    let mut fabric = board(&parts);
    for n in 0..4 {
        assert!(fabric.findings().is_empty(), "{:?}", fabric.findings());
        fabric.advance_to(second(n));
        ask(&mut fabric, &[0x42, 0x70]);
    }
    let [found] = fabric.findings() else { panic!("{:?}", fabric.findings()) };
    assert_eq!((found.kind, &found.nets[..]), (Kind::Silent, &["/SCL".to_string()][..]));
    assert!(found.message.contains("U1") && found.evidence[0].shows == "0x70", "{found:?}");
}

#[test]
fn i2c_works_and_its_mistakes_are_explained() {
    let base = ["U1 MCU GND=GND PB6=/SCL PB7=/SDA", "P1 Supply OUT=+3V3"];
    let pulls = ["R1 Resistor 1=/SCL 2=+3V3 ohms:2.2e3", "R2 Resistor 1=/SDA 2=+3V3 ohms:2.2e3"];
    let chip = "U2 Chip VCC=+3V3 GND=GND SCL=/SCL SDA=/SDA";
    let start = |fabric: &mut Fabric, address| {
        let [scl, sda] = ["PB6", "PB7"].map(|n| Some(pin(fabric, n)));
        (scl, fabric.i2c_start(scl, sda, address, false))
    };
    let mut fabric = board(&[base[0], base[1], pulls[0], pulls[1], chip]);
    let (scl, result) = start(&mut fabric, 0x42);
    assert_eq!(result, I2cResult::Ack);
    assert!(fabric.i2c_write(scl, 0x5A));
    assert_eq!(fabric.i2c_read(scl), 0x5A);
    fabric.i2c_stop(scl);
    assert!(!fabric.i2c_write(scl, 0));
    assert_eq!(start(&mut fabric, 0x43).1, I2cResult::Nack);
    assert!(codes(&fabric).is_empty(), "{:?}", fabric.findings());

    let mut fabric = board(&[base[0], base[1], pulls[0], chip]);
    assert_eq!(start(&mut fabric, 0x42).1, I2cResult::BusFault);
    assert_eq!(codes(&fabric), ["level /SCL /SDA"]);

    let mut fabric = board(&[base[0], base[1], pulls[0], pulls[1], "U2 Chip VCC=+3V3 GND=GND SCL=/SDA SDA=/SCL"]);
    assert_eq!(start(&mut fabric, 0x42).1, I2cResult::Nack);
    assert_eq!(codes(&fabric), ["silent U2 wiring"]);

    let mut fabric = board(&[base[0], base[1], pulls[0], pulls[1], chip, "U3 Chip VCC=+3V3 GND=GND SCL=/SCL SDA=/SDA"]);
    assert_eq!(start(&mut fabric, 0x42).1, I2cResult::Ack);
    assert_eq!(codes(&fabric), ["conflict U2 U3"]);

    // a clock within a few percent of the figure is meant to be that; nothing is said while nobody says how fast it is
    let slow = format!("{chip} i2c_max_hz:400000");
    for (hz, said) in [(None, vec![]), (Some(410_000), vec![]), (Some(1_000_000), vec!["limits U2 clock"])] {
        let mut fabric = board(&[base[0], base[1], pulls[0], pulls[1], &slow]);
        if let Some(hz) = hz {
            let scl = pin(&fabric, "PB6");
            fabric.i2c_rate(Some(scl), hz);
        }
        assert_eq!(start(&mut fabric, 0x43).1, I2cResult::Nack);
        assert!(codes(&fabric).is_empty(), "it was not meant: {:?}", fabric.findings());
        assert_eq!(start(&mut fabric, 0x42).1, I2cResult::Ack);
        assert_eq!(codes(&fabric), said, "{hz:?}");
    }

    // the general call is for all of them
    let mut fabric = board(&[base[0], base[1], pulls[0], pulls[1], chip, "U3 Chip VCC=+3V3 GND=GND SCL=/SCL SDA=/SDA"]);
    let (scl, result) = start(&mut fabric, 0);
    assert_eq!(result, I2cResult::Ack);
    assert!(fabric.i2c_write(scl, 0x06));
    fabric.i2c_stop(scl);
    for part in ["U2", "U3"] {
        assert_eq!(fabric.describe()["parts"][part]["state"]["last"], json!(6), "{part}");
    }
    assert!(codes(&fabric).is_empty(), "{:?}", fabric.findings());
}

#[test]
fn serial_arrives_garbles_and_collides() {
    let mut fabric = board(&["U1 MCU GND=GND PA9=/TX PA10=/RX", "X1 Listener RX=/TX TX=/RX"]);
    let tx = pin(&fabric, "PA9");
    fabric.drive(tx, 3.3, 30.0);
    fabric.send_serial(tx, SerialByte::new(0x55, 115_200));
    fabric.advance_to(200_000);
    fabric.set("X1", "say", &json!(1000)).expect("setting");
    fabric.advance_to(400_000);
    let events = events(&mut fabric);
    assert!(events.iter().any(|e| matches!(e, PinEvent::Serial { byte, .. } if byte.value == 0x33)), "{events:?}");
    assert!(codes(&fabric).is_empty(), "{:?}", fabric.findings());
    fabric.send_serial(tx, SerialByte::new(0x55, 57_600));
    let bytes = fabric.describe()["parts"]["X1"]["state"]["bytes"].clone();
    assert_eq!(bytes[0], json!(0x55));
    assert_ne!(bytes[1], json!(0x55));
    assert!(message(&fabric, "signal U1 X1").contains("57600"));
}

/// The serial input of a USB chip often hangs on a wire of the flash. What passes there between others is not badly timed text.
#[test]
fn the_bytes_of_an_spi_chip_have_no_wrong_speed() {
    let listens_to = |chip: &[&str]| {
        let mcu = "U1 MCU GND=GND PB12=/CS PA5=/SCK PA7=/MOSI PA6=/MISO";
        let mut fabric = board(&[&[mcu, "X1 Listener RX=/MOSI"], chip].concat());
        let [cs, sck, mosi] = ["PB12", "PA5", "PA7"].map(|name| pin(&fabric, name));
        for (pin, volts) in [(cs, 0.0), (sck, 0.0), (mosi, 3.3)] {
            fabric.drive(pin, volts, 30.0);
        }
        // clocked by hand, as many FPGA designs and boot loaders do
        let mut now = 0;
        for bit in (0..20).flat_map(|_| (0..8).map(|bit| 0x55_u8 << bit & 0x80 != 0).chain([true])) {
            fabric.drive(mosi, if bit { 3.3 } else { 0.0 }, 30.0);
            for volts in [3.3, 0.0] {
                now += 1_000;
                fabric.advance_to(now);
                fabric.drive(sck, volts, 30.0);
            }
        }
        fabric.advance_to(now + 1_000_000);
        codes(&fabric)
    };
    assert_eq!(listens_to(&["U2 Chip CS=/CS SCK=/SCK SDI=/MOSI SDO=/MISO"]), Vec::<String>::new());
    // without such a chip it is what somebody sends to the receiver
    assert_eq!(listens_to(&[]), ["signal U1 X1"]);
}

#[test]
fn two_transmitters_on_a_wire_are_reported() {
    let mut fabric = board(&["U1 MCU GND=GND PA9=/TX PA10=/RX", "X1 Listener RX=/RX TX=/TX"]);
    let tx = pin(&fabric, "PA9");
    fabric.drive(tx, 3.3, 30.0);
    fabric.set("X1", "drive", &json!(true)).expect("setting");
    fabric.send_serial(tx, SerialByte::new(0x55, 115_200));
    let text = message(&fabric, "conflict U1 X1 /TX");
    assert!(text.contains("PA9") && text.contains("X1"), "{text}");
}

#[test]
fn waves_can_be_sampled_and_a_shorted_wire_kills_them() {
    let wave = Wave { start: 1000, length: 300, idle_high: true, edges: vec![(0, false), (100, true), (200, false)] };
    let mut fabric = board(&["U1 MCU GND=GND PC6=/M1 PC7=/M1 PC8=GND", "X1 Listener IN=/M1"]);
    let [a, b, shorted] = ["PC6", "PC7", "PC8"].map(|n| pin(&fabric, n));
    fabric.drive(b, 3.3, 40e3);
    fabric.send_wave(a, wave.clone());
    let levels = [999, 1000, 1150, 1299, 1300].map(|t| fabric.sample(b, t));
    assert_eq!(levels, [Level::High, Level::Low, Level::High, Level::Low, Level::High]);
    assert!(fabric.wave_between(b, 1299, 5000).is_some() && fabric.wave_between(b, 1300, 5000).is_none());
    assert!(fabric.wave_between(a, 0, 5000).is_none(), "a pin does not hear itself");
    assert_eq!(fabric.describe()["parts"]["X1"]["state"]["waves"], json!(1));
    fabric.send_wave(shorted, wave);
    assert_eq!(codes(&fabric), ["conflict U1 GND"]);
}

// ---- lookups, video, trace ---------------------------------------------------------------------------------
#[test]
fn a_crystal_needs_both_legs() {
    let crystal = "X1 Crystal OSC1=/IN OSC2=/OUT hz:8e6";
    let fabric = board(&["U1 MCU GND=GND PH0=/IN PH1=/OUT", crystal]);
    assert_eq!(fabric.crystal_hz(pin(&fabric, "PH0")), Some(8e6));
    assert_eq!(fabric.crystal_hz(pin(&fabric, "GND")), None);
    let fabric = board(&["U1 MCU GND=GND PH0=/IN PH1=-", crystal]);
    assert_eq!(fabric.crystal_hz(pin(&fabric, "PH0")), None);
}

#[test]
fn capacitors_to_ground_add_up() {
    let fabric = board(&[
        "U1 MCU GND=GND VCAP_1=/V1 VCAP_2=/V2 VDD=+3V3 PA0=-",
        "C1 Capacitor 1=/V1 2=GND farads:2.2e-6",
        "C2 Capacitor 1=GND 2=/V1 farads:1e-7",
        "C3 Capacitor 1=/V2 2=+3V3 farads:2.2e-6",
        "C4 Capacitor 1=+3V3 2=GND farads:1e-7",
    ]);
    let farads = |name| fabric.capacitance_to_ground(pin(&fabric, name));
    assert!((farads("VCAP_1") - 2.3e-6).abs() < 1e-12);
    assert_eq!((farads("VCAP_2"), farads("PA0"), farads("GND")), (0.0, 0.0, 0.0), "a capacitor to a supply is not one to ground");
}

#[test]
fn video_lists_its_hops() {
    let fabric = board(&[
        "U1 MCU GND=GND PA0=/CAM_AC",
        "CAM1 Camera VIDEO=/CAM",
        "R1 Resistor 1=/CAM 2=/CAM_R ohms:75",
        "C1 Capacitor 1=/CAM_R 2=/CAM_AC farads:1e-7",
        "X1 Watcher IN=/CAM_AC",
    ]);
    let seen = fabric.describe()["parts"]["X1"]["state"].clone();
    let hops = ["CAM1.VIDEO", "/CAM", "R1", "/CAM_R", "C1", "/CAM_AC", "X1.IN"];
    assert_eq!(seen["path"], json!(hops), "{seen}");
    assert_eq!(fabric.linked_pin(pin(&fabric, "PA0"), "Camera", "VIDEO"), None, "a capacitor blocks logic");
}

#[test]
fn the_trace_shows_what_happened() {
    let mut fabric = board(&SPI);
    transfer(&mut fabric, "PA5", 0x12);
    assert_eq!(fabric.take_trace().len(), 0);
    fabric.set_trace(true);
    fabric.take_trace();
    transfer(&mut fabric, "PA5", 0x34);
    let events = fabric.take_trace();
    let levels = events.iter().filter(|e| matches!(e, TraceEvent::Level { net, .. } if fabric.net_name(*net) == "/CS")).count();
    let spi: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            TraceEvent::Spi { part, mosi, miso, .. } => Some((fabric.part_name(*part), *mosi, *miso)),
            _ => None,
        })
        .collect();
    assert_eq!(levels, 2);
    assert_eq!(spi, [("U2", 0x34, 0x80), ("U2", 0, 0xB4)]);
}

#[test]
fn a_receiver_hears_what_its_baud_rate_makes_of_a_byte() {
    for value in 0..=255 {
        let byte = SerialByte::new(value, 115_200);
        assert_eq!(byte.heard_at(115_200, false), Some(value));
        assert_eq!(byte.heard_at(117_000, false), Some(value), "two percent off is fine");
    }
    // an 8N1 receiver takes the parity bit for the stop bit
    let even = SerialByte { even_parity: true, ..SerialByte::new(0x01, 9600) };
    let odd = SerialByte { odd_parity: true, ..SerialByte::new(0x01, 9600) };
    assert_eq!((even.heard_at(9600, false), odd.heard_at(9600, false)), (Some(0x01), None));
    assert_eq!(odd.duration(), 11 * 1_000_000_000 / 9600);
    assert_eq!(SerialByte::new(0x00, 9600).heard_at(115_200, false), None, "a long low has no stop bit");
    assert_ne!(SerialByte::new(0x41, 57_600).heard_at(115_200, false), Some(0x41));
}

/// 80 ohm against 30 ohm: the stronger one wins with less than 20 mA, and it is a fight all the same. Taking turns is none.
#[test]
fn a_fight_with_a_clear_winner_is_a_conflict_too() {
    let mut fabric = board(&["U1 MCU GND=GND PA0=/A", "U2 Listener RX=/X TX=/A"]);
    let [own, other] = [pin(&fabric, "PA0"), fabric.pin_of(fabric.part("U2").expect("U2"), "TX").expect("TX")];
    fabric.drive(own, 0.0, 30.0);
    fabric.drive(other, 3.3, 80.0);
    fabric.advance_to(10_000);
    fabric.release(own);
    fabric.advance_to(1_000_000);
    assert_eq!(codes(&fabric), [""; 0], "only for a moment");
    fabric.drive(own, 0.0, 30.0);
    fabric.advance_to(2_000_000);
    assert_eq!(fabric.level(own), Level::Low);
    assert_eq!(codes(&fabric), ["conflict U1 U2 /A"]);
}

/// Two chips on one wire with a jumper in it: one fight, told once.
#[test]
fn a_fight_through_a_jumper_is_one_conflict() {
    let mut fabric = board(&["U1 MCU GND=GND PA0=/A", "R1 Resistor 1=/A 2=/B ohms:0.01", "U2 Listener RX=/X TX=/B"]);
    let [own, other] = [pin(&fabric, "PA0"), fabric.pin_of(fabric.part("U2").expect("U2"), "TX").expect("TX")];
    fabric.drive(own, 0.0, 30.0);
    fabric.drive(other, 3.3, 40.0);
    fabric.advance_to(1_000_000);
    assert_eq!(codes(&fabric), ["conflict U1 U2 /A"], "{:#?}", fabric.findings());
}
