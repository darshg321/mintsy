//! A monitor on the wires of a source that knows its own timing. What the monitor measures and shows must be what the
//! source was made from.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Fabric, PartSpec, PinId, PinSpec, Severity};
use serde_json::{Value, json};

/// Pixels of a line, or lines of a frame, from the first visible one: visible, up to the pulse, up to its end, all.
type Span = [u64; 4];

#[derive(Clone, Copy)]
struct Source {
    line: Span,
    frame: Span,
    hertz: f64,
    positive: [bool; 2],
    /// VSYNC moves together with HSYNC, as in the standards, and not with the first pixel of a line.
    together: bool,
}

const VGA: Source =
    Source { line: [640, 656, 752, 800], frame: [480, 490, 492, 525], hertz: 25.125e6, positive: [false; 2], together: false };

/// Icey's converter: 510, 1k and 2k for red and green, 430 and 820 for blue, highest bit first.
const DAC: [&[f64]; 3] = [&[510.0, 1000.0, 2000.0], &[510.0, 1000.0, 2000.0], &[430.0, 820.0]];
const NAMES: [&str; 3] = ["RED", "GREEN", "BLUE"];
const OUTPUT_OHMS: f64 = 30.0;

fn pin(name: &str, net: &str) -> PinSpec {
    PinSpec { number: name.into(), name: name.into(), net: Some(net.into()) }
}

struct Bench {
    fabric: Fabric,
    /// By colour, highest bit first.
    colours: Vec<Vec<PinId>>,
    syncs: [PinId; 2],
    /// The bits on the converter.
    bits: [u8; 3],
    now: f64,
}

impl Bench {
    /// `cut`: a wire of the monitor that is not connected.
    fn new(cut: &str, params: &Value) -> Self {
        let mut source = PartSpec { reference: "U1".into(), model: "Source".into(), ..PartSpec::default() };
        source.pins = vec![pin("HSYNC", "/HSYNC"), pin("VSYNC", "/VSYNC")];
        let mut parts = Vec::new();
        for (name, resistors) in NAMES.iter().zip(DAC) {
            for (bit, ohms) in resistors.iter().enumerate() {
                let net = format!("/{name}_{bit}");
                source.pins.push(pin(&format!("{name}{bit}"), &net));
                let mut part = PartSpec { reference: format!("R{name}{bit}"), model: "Resistor".into(), ..PartSpec::default() };
                part.params.insert("ohms".into(), json!(ohms));
                part.pins = vec![pin("1", &net), pin("2", &format!("/{name}"))];
                parts.push(part);
            }
        }
        let wires = ["RED", "GREEN", "BLUE", "HSYNC", "VSYNC", "GND"].iter().map(|role| {
            let mut wire = pin(role, &if *role == "GND" { "GND".to_owned() } else { format!("/{role}") });
            wire.net.take_if(|_| *role == cut);
            wire
        });
        let monitor = PartSpec {
            reference: "MON1".into(),
            model: "VgaMonitor".into(),
            external: true,
            pulled_out: false,
            pins: wires.collect(),
            params: params.as_object().unwrap().clone(),
            ..PartSpec::default()
        };
        parts.extend([monitor, source]);
        let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
        nets.sort();
        nets.dedup();
        let spec = BoardSpec { name: "vga".into(), processors: vec!["U1".into()], nets, parts, faults: Vec::new() };
        let mut fabric = Fabric::new(&spec, testbench::model).unwrap();
        let chip = fabric.part("U1").unwrap();
        let find = |name: &str| fabric.pin_of(chip, name).unwrap();
        let bits = |(name, dac): (&&str, &[f64])| (0..dac.len()).map(|bit| find(&format!("{name}{bit}"))).collect();
        let colours: Vec<Vec<PinId>> = NAMES.iter().zip(DAC).map(bits).collect();
        let syncs = ["HSYNC", "VSYNC"].map(find);
        colours.iter().flatten().for_each(|pin| fabric.drive(*pin, 0.0, OUTPUT_OHMS));
        Self { fabric, colours, syncs, bits: [0; 3], now: 1e6 }
    }

    /// Sends frames whose pixels are `picture(x, y)`: red, green and blue as the bits on the converter.
    fn send(&mut self, source: &Source, frames: usize, picture: impl Fn(u64, u64) -> [u8; 3]) {
        let Source { line, frame, hertz, positive, together } = source;
        let level = |on: bool| if on { 3.3 } else { 0.0 };
        let begin = self.now;
        let mut clocks = 0_u64;
        for (y, x) in (0..frames).flat_map(|_| (0..frame[3]).flat_map(|y| (0..line[3]).map(move |x| (y, x)))) {
            self.fabric.advance_to((begin + clocks as f64 * 1e9 / hertz).round() as u64);
            clocks += 1;
            if x == line[1] || x == line[2] {
                self.fabric.drive(self.syncs[0], level((x == line[1]) == positive[0]), OUTPUT_OHMS);
            }
            // the line that a standard pulse opens is the next one
            let (at, row) = if *together { (line[1], y + 1) } else { (0, y) };
            if x == at && (row == frame[1] || row == frame[2]) {
                self.fabric.drive(self.syncs[1], level((row == frame[1]) == positive[1]), OUTPUT_OHMS);
            }
            let bits = if x < line[0] && y < frame[0] { picture(x, y) } else { [0; 3] };
            let before = std::mem::replace(&mut self.bits, bits);
            for (pins, (old, new)) in self.colours.iter().zip(before.into_iter().zip(bits)).filter(|(_, (old, new))| old != new) {
                for (index, pin) in pins.iter().rev().enumerate().filter(|(index, _)| (old ^ new) >> index & 1 == 1) {
                    self.fabric.drive(*pin, level(new >> index & 1 == 1), OUTPUT_OHMS);
                }
            }
        }
        self.now = begin + clocks as f64 * 1e9 / hertz;
    }
    fn started(source: &Source, params: &Value) -> Self {
        let mut bench = Self::new("", params);
        for (pin, positive) in bench.syncs.iter().zip(source.positive) {
            bench.fabric.drive(*pin, if positive { 0.0 } else { 3.3 }, OUTPUT_OHMS);
        }
        bench
    }
    fn state(&self) -> Value {
        self.fabric.describe()["parts"]["MON1"]["state"].clone()
    }
    fn finding(&self, code: &str) -> Option<(Severity, String)> {
        self.fabric.findings().iter().find(|f| f.kind.name() == code).map(|f| (f.severity, f.message.clone()))
    }
}

/// Brightness 0 to 255 from Kirchhoff's law: each resistor from its output, 75 Ohm to ground, 0.7 V is white.
fn volts(resistors: &[f64], bits: u8) -> f64 {
    let into = |(index, ohms): (usize, &f64)| f64::from(bits >> index & 1) * 3.3 / (ohms + OUTPUT_OHMS);
    let current: f64 = resistors.iter().rev().enumerate().map(into).sum();
    current / (resistors.iter().map(|ohms| 1.0 / (ohms + OUTPUT_OHMS)).sum::<f64>() + 1.0 / 75.0)
}

/// Every pixel, against the picture that was sent.
fn assert_shows(bench: &mut Bench, source: &Source, picture: impl Fn(u64, u64) -> [u8; 3]) {
    let screen = bench.fabric.screen("MON1").unwrap().clone();
    let [width, height] = [source.line[0], source.frame[0]];
    assert_eq!((u64::from(screen.width), u64::from(screen.height)), (width, height), "{}", bench.state());
    for (index, seen) in screen.rgb.chunks(3).enumerate() {
        let (x, y) = (index as u64 % width, index as u64 / width);
        let sent = picture(x, y);
        for colour in 0..3 {
            let wanted = volts(DAC[colour], sent[colour]) / 0.7 * 255.0;
            assert!((f64::from(seen[colour]) - wanted).abs() < 1.0, "{x},{y}: {seen:?} for {sent:?}, not {wanted:.1}");
        }
    }
}

fn close(value: &Value, wanted: f64) {
    let value = value.as_f64().unwrap();
    assert!((value / wanted - 1.0).abs() < 1e-3, "{value} instead of {wanted}");
}

/// Something else in every pixel, and nothing that repeats from line to line.
fn busy(x: u64, y: u64) -> [u8; 3] {
    let mixed = (x * 7 + y * 13) ^ ((x * y) >> 3);
    [(mixed & 7) as u8, (mixed >> 3 & 7) as u8, (mixed >> 6 & 3) as u8]
}

#[test]
fn a_picture_arrives_pixel_by_pixel_with_its_timing() {
    let mut bench = Bench::started(&VGA, &json!({}));
    bench.send(&VGA, 4, busy);
    assert_shows(&mut bench, &VGA, busy);
    let state = bench.state();
    close(&state["line_khz"], 25125.0 / 800.0);
    close(&state["frame_hz"], 25.125e6 / 800.0 / 525.0);
    close(&state["pixel_mhz"], 25.125);
    assert_eq!((&state["signal"], &state["lines"]), (&json!("640x480 at 60 Hz"), &json!(525)));
    assert_eq!((&state["hsync"], &state["vsync"]), (&json!("negative"), &json!("negative")));
    close(&state["brightest_volts"][0], volts(DAC[0], 7));
    assert!(bench.fabric.findings().iter().all(|f| !f.kind.name().starts_with("monitor")), "{:?}", bench.fabric.findings());
}

/// Icey's version for HDMI adapters: 804 clocks per line at 25.3125 MHz, the four more after the pulse. A monitor that took
/// 800 would lose pixels, and one that did not move the picture would cut four columns off.
#[test]
fn an_odd_number_of_clocks_per_line_is_found() {
    let source = Source { line: [640, 656, 752, 804], hertz: 25.3125e6, ..VGA };
    let mut bench = Bench::started(&source, &json!({}));
    bench.send(&source, 4, busy);
    assert_shows(&mut bench, &source, busy);
    let state = bench.state();
    assert_eq!(state["clocks_per_line"], 804);
    close(&state["line_khz"], 25312.5 / 804.0);
    close(&state["frame_hz"], 25.3125e6 / 804.0 / 525.0);
}

#[test]
fn other_timings_and_polarities() {
    let line = [800, 840, 968, 1056];
    let source = Source { line, frame: [600, 601, 605, 628], hertz: 40e6, positive: [true; 2], together: true };
    let mut bench = Bench::started(&source, &json!({}));
    bench.send(&source, 4, busy);
    assert_shows(&mut bench, &source, busy);
    let state = bench.state();
    assert_eq!((&state["hsync"], &state["vsync"]), (&json!("positive"), &json!("positive")));
    assert_eq!(state["signal"], "800x600 at 60 Hz");
    close(&state["frame_hz"], 60.317);
}

/// 512x384 in 560 lines is in no table. The monitor shows what is lit.
#[test]
fn a_timing_of_its_own_is_shown_too() {
    let source = Source { line: [512, 540, 600, 672], frame: [384, 390, 393, 560], hertz: 21.8e6, ..VGA };
    let picture = |x: u64, y: u64| {
        if x < 256 {
            [7, 0, 0]
        } else if y < 192 {
            [0, 7, 0]
        } else {
            [0, 0, 3]
        }
    };
    let mut bench = Bench::started(&source, &json!({}));
    bench.send(&source, 4, picture);
    let state = bench.state();
    assert_eq!((&state["signal"], &state["lines"]), (&json!("560 lines at 58 Hz, no usual timing"), &json!(560)));
    assert_shows(&mut bench, &source, picture);
}

/// A dark picture says nothing about its pixels. What is found when it lights up must be as good as from the start.
#[test]
fn a_picture_may_start_dark() {
    let source = Source { line: [640, 656, 752, 804], hertz: 25.3125e6, ..VGA };
    let mut bench = Bench::started(&source, &json!({}));
    bench.send(&source, 40, |_, _| [0; 3]);
    bench.send(&source, 17, busy);
    assert_shows(&mut bench, &source, busy);
}

#[test]
fn trouble_with_the_sync_wires_is_reported() {
    let half = |x: u64, _| if x < 320 { [7, 7, 3] } else { [0; 3] };
    let mut bench = Bench::new("VSYNC", &json!({}));
    bench.send(&VGA, 25, half);
    let (severity, message) = bench.finding("silent").unwrap();
    assert_eq!(severity, Severity::Warning);
    assert!(message.contains("VSYNC is not connected") && !message.contains("HSYNC"), "{message}");
    assert_eq!(bench.state()["signal"], "none");

    // television rates
    let source = Source { frame: [240, 242, 245, 262], hertz: 12.5875e6, ..VGA };
    let mut bench = Bench::started(&source, &json!({}));
    bench.send(&source, 5, half);
    let (_, message) = bench.finding("signal").unwrap();
    assert!(message.contains("15.7 kHz and 60.1 Hz") && message.contains("30 to 83 kHz"), "{message}");
    assert_eq!(bench.state()["signal"], "out of range");
    assert!(bench.fabric.screen("MON1").unwrap().rgb.iter().all(|value| *value == 0));
    let mut bench = Bench::started(&source, &json!({ "line_khz": [15.0, 40.0], "frame_hz": [50.0, 80.0] }));
    bench.send(&source, 5, half);
    assert!(bench.finding("signal").is_none(), "this one takes them");

    let mut quiet = Bench::new("", &json!({}));
    quiet.fabric.advance_to(3_000_000_000);
    assert_eq!(quiet.finding("silent").unwrap().0, Severity::Info);
}

/// The picture goes when the signal goes, and comes back with it.
#[test]
fn a_lost_signal_turns_the_screen_black() {
    let light = |_, _| [7, 7, 3];
    let lit = |bench: &mut Bench| bench.fabric.screen("MON1").unwrap().rgb.iter().any(|value| *value > 200);
    let mut bench = Bench::started(&VGA, &json!({}));
    bench.send(&VGA, 4, light);
    assert!(lit(&mut bench));
    bench.now += 250e6;
    bench.fabric.advance_to(bench.now as u64);
    assert!(!lit(&mut bench));
    assert_eq!(bench.state()["signal"], "none");
    bench.send(&VGA, 4, light);
    assert!(lit(&mut bench));
}

#[test]
fn outputs_without_resistors_are_reported() {
    let source =
        PartSpec { reference: "U1".into(), model: "Source".into(), pins: vec![pin("OUT", "/RED")], ..PartSpec::default() };
    let pins = vec![pin("RED", "/RED"), pin("GND", "GND")];
    let monitor = PartSpec { reference: "MON1".into(), model: "VgaMonitor".into(), external: true, pins, ..PartSpec::default() };
    let nets = vec!["GND".into(), "/RED".into()];
    let spec = BoardSpec { nets, processors: vec!["U1".into()], parts: vec![source, monitor], ..BoardSpec::default() };
    let mut fabric = Fabric::new(&spec, testbench::model).unwrap();
    let out = fabric.pin_of(fabric.part("U1").unwrap(), "OUT").unwrap();
    fabric.drive(out, 3.3, OUTPUT_OHMS);
    // 3.3 V behind 30 Ohm into 75 Ohm
    let finding = fabric.findings().iter().find(|f| f.kind.name() == "limits").unwrap();
    assert!(finding.message.contains("MON1.RED gets 2.4 V from /RED"), "{}", finding.message);
}
