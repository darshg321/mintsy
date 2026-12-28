use super::*;
use board::{Part, PartSpec, PinEvent, PinSpec};
use serde_json::json;
use std::path::PathBuf;

/// "U1 STM32 PA5=/SCK VSS=GND volts:3.3"
fn part(line: &str) -> PartSpec {
    let mut words = line.split_whitespace();
    let mut next = || words.next().unwrap().to_owned();
    let mut spec = PartSpec { reference: next(), model: next(), ..PartSpec::default() };
    for (index, word) in words.enumerate() {
        if let Some((name, net)) = word.split_once('=') {
            spec.pins.push(PinSpec { number: (index + 1).to_string(), name: name.into(), net: Some(net.into()) });
        } else {
            let (key, value) = word.split_once(':').unwrap();
            spec.params.insert(key.into(), serde_json::from_str(value).unwrap_or(json!(value)));
        }
    }
    if spec.model == "STM32" {
        linked::register();
        spec.params.extend(library::Library::built_in().unwrap().entry("stm32f40x").unwrap().defaults());
    }
    spec
}

fn spec(lines: &[&str]) -> BoardSpec {
    let parts: Vec<PartSpec> = lines.iter().map(|line| part(line)).collect();
    let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
    nets.sort();
    nets.dedup();
    let runs = |part: &&PartSpec| matches!(part.model.as_str(), "STM32" | "Mystery");
    let processors = parts.iter().filter(runs).map(|part| part.reference.clone()).collect();
    BoardSpec { name: "test".into(), processors, nets, parts, faults: Vec::new() }
}

fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    linked::model(spec)
}

fn codes(machine: &mut Machine) -> Vec<&'static str> {
    machine.board().findings().iter().map(|finding| finding.kind.name()).collect()
}

/// A file that goes away with the test.
struct Image(PathBuf);
impl Image {
    fn new(name: &str, data: &[u8]) -> Self {
        let path = std::env::temp_dir().join(format!("boardsim-machine-{}-{name}", std::process::id()));
        std::fs::write(&path, data).unwrap();
        Self(path)
    }
    fn program(&self, processor: &str) -> Program {
        Program { processor: processor.into(), file: self.0.clone(), ..Program::default() }
    }
}
impl Drop for Image {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

const POWER: &str = "B1 Battery POS=+3V3 NEG=GND volts:3.3 ohms:0.01";
const CHIP: &str = "STM32 VDD=+3V3 VDDA=+3V3 VSS=GND BOOT0=GND PB2=GND";
const FLASH: &str = "U3 W25Q128 VCC=+3V3 GND=GND CS=/CS CLK=/SCK DI=/MOSI DO=/MISO WP=+3V3 HOLD=+3V3";
/// Every figure the flash needs, from its library entry.
fn flash() -> PartSpec {
    let mut spec = part(FLASH);
    linked::register();
    let library = library::Library::built_in().unwrap();
    let (_, rule) = library.rules().find(|(_, rule)| rule.model == "W25Q128").unwrap();
    spec.params = library.params(rule, &library::pattern::Captures::default());
    spec
}

/// Toggles PA0 as fast as eight instructions allow, after switching on the clock of port A.
fn blinker() -> Vec<u8> {
    let code: [u16; 18] = [
        0x4806, // ldr r0, =RCC_AHB1ENR
        0x2101, // movs r1, #1
        0x6001, // str r1, [r0]
        0x4806, // ldr r0, =GPIOA_MODER
        0x4A06, // ldr r2, =0xA8000001
        0x6002, // str r2, [r0]
        0x4A06, // ldr r2, =0x00010000 (BSRR, reset PA0)
        0x6181, // loop: str r1, [r0, #0x18]
        0xBF00, 0xBF00, 0x6182, // str r2, [r0, #0x18]
        0xBF00, 0xE7F9, // b loop
        0xBF00, 0xBF00, 0xBF00, 0xBF00, 0xBF00,
    ];
    let mut image = Vec::new();
    image.extend(0x2000_1000_u32.to_le_bytes());
    image.extend(0x0800_0009_u32.to_le_bytes());
    image.extend(code[..14].iter().flat_map(|half| half.to_le_bytes()));
    for word in [0x4002_3830_u32, 0x4002_0000, 0xA800_0001, 0x0001_0000] {
        image.extend(word.to_le_bytes());
    }
    image
}

#[test]
fn a_board_without_processors_runs() {
    let mut machine = Machine::new(&spec(&[POWER, "R1 Resistor 1=+3V3 2=/A ohms:1000"]), models, &[]).unwrap();
    machine.run_for(1_234_567).unwrap();
    assert_eq!((machine.now(), machine.board().now()), (1_234_567, 1_234_567));
    assert_eq!((machine.status(), machine.ports().len()), (json!({}), 0));
}

#[test]
fn a_processor_without_a_program_or_a_model_is_no_error() {
    let lines = [POWER, &format!("U1 {CHIP}"), "U2 Mystery X=/A"];
    let mut machine = Machine::new(&spec(&lines), models, &[]).unwrap();
    machine.run_for(10_000_000).unwrap();
    assert_eq!(machine.status()["U1"]["state"], "empty");
    let codes = codes(&mut machine);
    assert!(codes.contains(&"library") && codes.contains(&"program"), "{codes:?}");
    // its USB port is there, but nobody has switched it on
    assert_eq!(machine.usb("U1", |port| port.attached()), Some(false));
    assert!(machine.ports().is_empty());
}

#[test]
fn a_program_goes_into_the_memory_it_is_meant_for() {
    let mut board = spec(&[POWER, "U2 Mystery X=/A"]);
    board.parts.push(flash());
    board.nets.extend(["/CS", "/SCK", "/MOSI", "/MISO"].map(String::from));
    let image = Image::new("into", &[1, 2, 3, 4]);
    let into = |chip: &str, offset| Program { into: Some(chip.into()), offset, ..image.program("U2") };
    let mut machine = Machine::new(&board, models, &[into("U3", 0x1000)]).unwrap();
    assert_eq!(machine.board().contents("U3").unwrap()[0xFFF..0x1005], [0xFF, 1, 2, 3, 4, 0xFF]);
    machine.run_for(1_000).unwrap();
    let error = Machine::new(&board, models, &[into("U3", 0xFF_FFFE)]).err().unwrap();
    assert!(error.contains("U3: ") && error.contains("only 16777216"), "{error}");
    let mut machine = Machine::new(&board, models, &[into("U9", 0)]).unwrap();
    assert!(codes(&mut machine).contains(&"program"));
    let missing = Program { file: "/nowhere/x.bin".into(), ..into("U3", 0) };
    assert!(Machine::new(&board, models, &[missing]).err().unwrap().contains("cannot read /nowhere/x.bin"));
}

#[test]
fn a_program_for_a_usb_chip_waits_there() {
    let image = Image::new("over", &[0]);
    let over = Program { over: Some("U6".into()), ..image.program("U1") };
    let mut machine = Machine::new(&spec(&[POWER, &format!("U1 {CHIP}")]), models, std::slice::from_ref(&over)).unwrap();
    assert_eq!((machine.take_over_usb(), machine.take_over_usb()), (vec![over], vec![]));
}

/// Both blink; each hears the other. The times of the edges must be those at which they were made, also for the one that
/// has its turn when the board clock is already past them.
#[test]
fn processors_take_turns_and_keep_their_own_time() {
    let lines = [
        POWER.to_owned(),
        format!("U1 {CHIP} PA0=/A PA1=/B"),
        format!("U2 {CHIP} PA0=/B PA1=/A"),
        "U3 Mystery A=/A B=/B".to_owned(),
    ];
    let image = Image::new("blink.bin", &blinker());
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let mut machine = Machine::new(&spec(&lines), models, &[image.program("U1"), image.program("U2")]).unwrap();
    machine.run_for(3_000_000).unwrap();
    let probe = machine.board().part("U3").unwrap();
    let pins = ["A", "B"].map(|name| machine.board().pin_of(probe, name).unwrap());
    machine.board().take_events(probe);
    machine.run_for(100_000).unwrap();
    let events = machine.board().take_events(probe);
    for pin in pins {
        let times: Vec<Ns> =
            events.iter().filter(|e| matches!(e, PinEvent::Level { pin: p, .. } if *p == pin)).map(PinEvent::at).collect();
        // the chip runs from its 16 MHz oscillator, 62.5 ns a cycle, and a pass of the loop takes the same time every time
        let steps: Vec<Ns> = times.windows(2).map(|pair| pair[1] - pair[0]).collect();
        assert!(steps.len() > 100, "{} edges", steps.len());
        let (low, high) = (steps.iter().min().unwrap(), steps.iter().max().unwrap());
        assert!(*low >= 100 && *high <= 700, "{pin:?}: edges {low} to {high} ns apart");
        let period: Vec<Ns> = times.windows(3).map(|three| three[2] - three[0]).collect();
        assert!(period.iter().max().unwrap() - period.iter().min().unwrap() <= 126, "{period:?}");
    }
}

/// One of them locking up does not stop the other.
#[test]
fn the_rest_goes_on_when_one_locks_up() {
    let lines = [POWER.to_owned(), format!("U1 {CHIP}"), format!("U2 {CHIP} PA0=/B")];
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let (bad, good) = (Image::new("bad.bin", &[0xF0; 64]), Image::new("good.bin", &blinker()));
    let mut machine = Machine::new(&spec(&lines), models, &[bad.program("U1"), good.program("U2")]).unwrap();
    machine.run_for(5_000_000).unwrap();
    assert_eq!((&machine.status()["U1"]["state"], &machine.status()["U2"]["state"]), (&json!("locked up"), &json!("running")));
    let before = machine.status()["U2"]["instructions"].as_u64();
    machine.run_for(1_000_000).unwrap();
    assert!(machine.status()["U2"]["instructions"].as_u64() > before);

    let mut alone = Machine::new(&spec(&lines[..2]), models, &[bad.program("U1")]).unwrap();
    assert!(alone.run_for(5_000_000).unwrap_err().contains("locked up"));
}

/// A chip whose model has a bug: it keeps the board inside while it works and breaks down after a millisecond.
struct Faulty(Box<Fabric>);
impl Processor for Faulty {
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String> {
        board::lend(
            self,
            board,
            |chip| &mut chip.0,
            |chip| {
                chip.0.advance_to(until);
                assert!(until < 1_000_000, "index out of bounds");
                Ok(())
            },
        )
    }
    fn status(&self) -> Value {
        json!({ "state": "running" })
    }
}
const FAULTY: board::Model = board::Model { name: "Faulty", processor: true, ..board::Model::CHIP };
static MODULE: board::Module = board::Module::new(
    &[],
    &[(&FAULTY, |spec, board, part, program| {
        board::guarded_processor(spec, board, part, program, |_, _, _, _| Ok(Box::new(Faulty(Box::default()))))
    })],
);

/// Neither does a bug in the model of one, and the board is still there when it is the only one.
#[test]
fn the_rest_goes_on_when_a_model_breaks_down() {
    loader::register(&MODULE);
    let lines = [POWER.to_owned(), "U1 Faulty X=/A".to_owned(), format!("U2 {CHIP} PA0=/B")];
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let good = Image::new("beside.bin", &blinker());
    for (lines, programs) in [(&lines[..], vec![good.program("U2")]), (&lines[..2], Vec::new())] {
        let mut board = spec(lines);
        board.processors.insert(0, "U1".into());
        let mut machine = Machine::new(&board, models, &programs).unwrap();
        machine.run_for(900_000).unwrap();
        assert_eq!(machine.status()["U1"]["state"], "running");
        assert_eq!(codes(&mut machine), Vec::<&str>::new());
        let instructions = |machine: &Machine| machine.status()["U2"]["instructions"].as_u64().unwrap_or(0);
        let mut before = 0;
        for ms in 5..8 {
            let result = machine.run_for(ms * 1_000_000 - machine.now());
            assert_eq!(result.is_err(), programs.is_empty(), "an error only when nothing else runs a program: {result:?}");
            assert_eq!(machine.status()["U1"]["state"], "broken");
            assert_eq!(machine.board().now(), ms * 1_000_000);
            assert!(programs.is_empty() || instructions(&machine) > before);
            before = instructions(&machine);
        }
        let found: Vec<_> = machine.board().findings().iter().filter(|finding| finding.kind == Kind::Program).collect();
        assert!(
            found.len() == 1 && found[0].text().contains("U1") && found[0].text().contains("index out of bounds"),
            "{found:?}"
        );
        let supply = machine.board().part("B1").and_then(|part| machine.board().pin_of(part, "POS")).unwrap();
        assert!(machine.board().volts(supply).is_some_and(|volts| volts > 3.2), "the supply is still there");
    }
}
