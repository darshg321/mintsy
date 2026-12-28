//! Arduino boards with the files of Arduino: the boot loaders as they are delivered, and sketches of this folder built with arduino-cli.
//! Skipped where the files are missing. To get them, from the root of BoardSim:
//!
//!     arduino-cli core install arduino:avr
//!     for board in uno leonardo mega; do
//!         arduino-cli compile --fqbn arduino:avr:$board --output-dir .tools/avr/e2e/$board crates/e2e/sketches/avr_serial
//!     done
//!     cp ~/.arduino15/packages/arduino/hardware/avr/*/bootloaders/{optiboot/optiboot_atmega328,caterina/Caterina-Leonardo,stk500v2/stk500boot_v2_mega2560}.hex .tools/avr/e2e
//!     curl -Lo .tools/avr/e2e/grbl.hex https://github.com/gnea/grbl/releases/download/v1.1h.20190825/grbl_v1.1h.20190825.hex
//!     cp ~/.arduino15/packages/arduino/hardware/avr/*/firmwares/atmegaxxu2/Arduino-COMBINED-dfu-usbserial-atmega16u2-Uno-Rev3.hex .tools/avr/e2e
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Level, Line, Ns, PartSpec, PinSpec, Program, SerialPort, TraceEvent};
use machine::Machine;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use usb::Computer;

const MS: Ns = 1_000_000;

fn part(reference: &str, model: &str, pins: &[(&str, &str)], params: Value) -> PartSpec {
    let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
    let Value::Object(params) = params else { panic!("{reference}: params are a table") };
    PartSpec {
        reference: reference.into(),
        model: model.into(),
        pins: pins.iter().map(pin).collect(),
        params,
        ..PartSpec::default()
    }
}

/// A file of `.tools/avr/e2e`, or `None` with a note that it is missing.
fn file(name: &str) -> Option<PathBuf> {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tools/avr/e2e").join(name);
    if file.is_file() {
        return Some(file);
    }
    e2e::missing(file.display());
    None
}

struct Bench {
    machine: Machine,
    computer: Computer,
}

impl Bench {
    fn new(name: &str, parts: Vec<PartSpec>, program: PathBuf) -> Self {
        Self::with_programs(name, parts, vec![("U1", program)])
    }
    fn with_programs(name: &str, mut parts: Vec<PartSpec>, programs: Vec<(&str, PathBuf)>) -> Self {
        let host = [("VBUS", "+5V"), ("DP", "DP"), ("DM", "DM"), ("GND", "GND")];
        parts.push(PartSpec { external: true, ..part("PC1", "UsbHost", &host, json!({})) });
        let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
        nets.sort();
        nets.dedup();
        let processors: Vec<String> = programs.iter().map(|(chip, _)| (*chip).to_owned()).collect();
        let spec = BoardSpec { name: name.into(), processors, nets, parts, faults: Vec::new() };
        let programs: Vec<Program> =
            programs.into_iter().map(|(chip, file)| Program { processor: chip.into(), file, ..Program::default() }).collect();
        let mut machine = Machine::new(&spec, linked::model, &programs).unwrap();
        // USB is at the converter, or at a processor
        let computer = Computer::new(&mut machine, ["U1", "U2"]);
        Self { machine, computer }
    }
    /// An Arduino Uno or Nano, or with another chip and other pins a Mega: FT232R at the first serial port, reset through 100 nF.
    fn with_converter(chip: &str, [receive, transmit, led, reset]: [&str; 4], fuses: &str, program: PathBuf) -> Self {
        let mut pins = vec![
            ("VCC", "+5V"),
            ("AVCC", "+5V"),
            ("GND", "GND"),
            (reset, "RESET"),
            (receive, "RX"),
            (transmit, "TX"),
            (led, "LED"),
        ];
        let crystal = if reset == "RESET" { ["XTAL1", "XTAL2"] } else { ["PB6", "PB7"] };
        pins.extend([(crystal[0], "X1"), (crystal[1], "X2")]);
        let converter = [
            ("VREGIN", "+5V"),
            ("VCCIO", "+5V"),
            ("GND", "GND"),
            ("DP", "DP"),
            ("DM", "DM"),
            ("VREGOUT", "V3"),
            ("DBUS0", "RX"),
            ("DBUS1", "TX"),
            ("DBUS4", "DTR"),
        ];
        let figures = library::Library::built_in().unwrap().entry("ft232r").expect("an entry").defaults();
        let parts = vec![
            part("U1", "AVR8", &pins, json!({ "chip": chip, "fuses": fuses })),
            part("U2", "Ftdi", &converter, Value::Object(figures)),
            part("Y1", "Crystal", &[("OSC1", "X1"), ("OSC2", "X2")], json!({ "hz": 16e6 })),
            part("C1", "Capacitor", &[("1", "DTR"), ("2", "RESET")], json!({ "farads": 100e-9 })),
            part("C2", "Capacitor", &[("1", "V3"), ("2", "GND")], json!({ "farads": 100e-9 })),
            part("R1", "Resistor", &[("1", "RESET"), ("2", "+5V")], json!({ "ohms": 10e3 })),
            part("R2", "Resistor", &[("1", "LED"), ("2", "LED_A")], json!({ "ohms": 1e3 })),
            part("D1", "Led", &[("A", "LED_A"), ("K", "GND")], json!({ "color": "yellow" })),
        ];
        Self::new(chip, parts, program)
    }
    /// An Arduino Leonardo: the chip has its own USB.
    fn leonardo(program: PathBuf) -> Self {
        let pins = [
            ("VCC", "+5V"),
            ("AVCC", "+5V"),
            ("UVCC", "+5V"),
            ("VBUS", "+5V"),
            ("GND", "GND"),
            ("UGND", "GND"),
            ("UCAP", "CAP"),
            ("RESET", "RESET"),
            ("D+", "DP"),
            ("D-", "DM"),
            ("XTAL1", "X1"),
            ("XTAL2", "X2"),
            ("PC7", "LED"),
            ("PE2", "GND"),
        ];
        let parts = vec![
            part("U1", "AVR8", &pins, json!({ "chip": "ATmega32U4", "fuses": "FF D8 CB" })),
            part("Y1", "Crystal", &[("OSC1", "X1"), ("OSC2", "X2")], json!({ "hz": 16e6 })),
            part("C1", "Capacitor", &[("1", "CAP"), ("2", "GND")], json!({ "farads": 1e-6 })),
            part("R1", "Resistor", &[("1", "RESET"), ("2", "+5V")], json!({ "ohms": 10e3 })),
        ];
        Self::new("leonardo", parts, program)
    }

    /// An Arduino Uno R3: an ATmega16U2 with Arduino's firmware is the USB end of the serial line.
    fn uno_r3(firmware: PathBuf, program: PathBuf) -> Self {
        let main = [
            ("VCC", "+5V"),
            ("AVCC", "+5V"),
            ("GND", "GND"),
            ("PC6", "RESET"),
            ("PD0", "RX"),
            ("PD1", "TX"),
            ("PB5", "LED"),
            ("PB6", "X1"),
            ("PB7", "X2"),
        ];
        let interface = [
            ("VCC", "+5V"),
            ("AVCC", "+5V"),
            ("UVCC", "+5V"),
            ("GND", "GND"),
            ("UGND", "GND"),
            ("UCAP", "CAP"),
            ("PC1", "RESET2"),
            ("PD2", "RXD1"),
            ("PD3", "TXD1"),
            ("PD7", "DTR"),
            ("PD4", "RXL"),
            ("PD5", "TXL"),
            ("D+", "DP"),
            ("D-", "DM"),
            ("XTAL1", "X3"),
            ("PC0", "X4"),
        ];
        let resistor =
            |name: &str, a: &str, b: &str, ohms: f64| part(name, "Resistor", &[("1", a), ("2", b)], json!({ "ohms": ohms }));
        let crystal = |name: &str, a: &str, b: &str| part(name, "Crystal", &[("OSC1", a), ("OSC2", b)], json!({ "hz": 16e6 }));
        let parts = vec![
            part("U1", "AVR8", &main, json!({ "chip": "ATmega328P", "fuses": "FF DE FD" })),
            part("U2", "AVR8", &interface, json!({ "chip": "ATmega16U2", "fuses": "EF D9 F4" })),
            crystal("Y1", "X1", "X2"),
            crystal("Y2", "X3", "X4"),
            part("C1", "Capacitor", &[("1", "DTR"), ("2", "RESET")], json!({ "farads": 100e-9 })),
            part("C2", "Capacitor", &[("1", "CAP"), ("2", "GND")], json!({ "farads": 1e-6 })),
            resistor("R1", "RESET", "+5V", 10e3),
            resistor("R2", "RESET2", "+5V", 10e3),
            resistor("R3", "TXD1", "RX", 1e3),
            resistor("R4", "TX", "RXD1", 1e3),
        ];
        Self::with_programs("uno-r3", parts, vec![("U1", program), ("U2", firmware)])
    }

    fn run(&mut self, ms: u64) {
        self.computer.run_for(&mut self.machine, ms * MS).unwrap();
    }
    fn port(&mut self) -> Option<usize> {
        self.computer.ports().iter().position(|port| port.ready)
    }
    /// The port, once the computer has it.
    fn wait_for_port(&mut self, ms: u64) -> usize {
        for _ in 0..ms / 10 {
            if let Some(port) = self.port() {
                return port;
            }
            self.run(10);
        }
        panic!("no serial port after {ms} ms: {:#}", self.machine.status());
    }
    /// Opens the port as a terminal program does. DTR falls, which resets boards with a capacitor there.
    fn open(&mut self, port: usize, baud: u32) {
        self.computer.port(port).unwrap().configure(Line { baud, dtr: true, rts: true });
    }
    fn close(&mut self, port: usize, baud: u32) {
        self.computer.port(port).unwrap().configure(Line { baud, dtr: false, rts: false });
    }
    fn take(&mut self) -> Vec<u8> {
        self.port().map(|port| self.computer.port(port).unwrap().take()).unwrap_or_default()
    }
    fn say(&mut self, message: &[u8]) {
        let port = self.port().expect("a port");
        self.computer.port(port).unwrap().send(message);
    }
    /// Sends and waits until so many bytes have come back.
    fn ask(&mut self, message: &[u8], bytes: usize) -> Vec<u8> {
        self.say(message);
        let mut answer = Vec::new();
        for _ in 0..500 {
            self.run(1);
            answer.extend(self.take());
            if answer.len() >= bytes {
                return answer;
            }
        }
        panic!("{message:02X?} is answered with {answer:02X?} instead of {bytes} bytes: {:#}", self.machine.status());
    }
    /// What the board says within some time, until it holds `text`.
    fn hear(&mut self, text: &str, ms: u64) -> String {
        let mut heard = Vec::new();
        for _ in 0..ms / 10 {
            self.run(10);
            heard.extend(self.take());
            let said = String::from_utf8_lossy(&heard).into_owned();
            if said.contains(text) {
                return said;
            }
        }
        panic!("no {text:?} in {:?}: {:?} {:#}", String::from_utf8_lossy(&heard), self.computer.ports(), self.machine.status());
    }
    fn findings(&mut self) -> Vec<String> {
        self.machine
            .board()
            .findings()
            .iter()
            .filter(|f| f.severity != board::Severity::Info)
            .map(|f| f.message.clone())
            .collect()
    }
}

/// The flash of a sketch, from its .hex file.
fn image(hex: &Path) -> Vec<u8> {
    let mut image = Vec::new();
    for line in std::fs::read_to_string(hex).unwrap().lines().filter(|line| line.get(7..9) == Some("00")) {
        let bytes: Vec<u8> =
            (0..(line.len() - 1) / 2).map(|n| u8::from_str_radix(&line[1 + 2 * n..3 + 2 * n], 16).unwrap()).collect();
        let at = usize::from(bytes[1]) << 8 | usize::from(bytes[2]);
        image.resize(image.len().max(at + usize::from(bytes[0])), 0xFF);
        image[at..at + usize::from(bytes[0])].copy_from_slice(&bytes[4..bytes.len() - 1]);
    }
    image
}

/// A sketch and the boot loader above it in one file. The one of Arduino's tools has another sketch in it, which came with the boot loader.
fn with_boot_loader(sketch: &Path, boot: &Path, start: usize) -> PathBuf {
    let (mut whole, boot) = (image(sketch), image(boot));
    whole.resize(start, 0xFF);
    whole.extend(&boot[start..]);
    let file = e2e::scratch().join("sketch-and-boot-loader.bin");
    std::fs::write(&file, whole).unwrap();
    file
}

/// STK500 version 1 as avrdude speaks it with an Uno: opening the port resets the chip, the boot loader answers, takes the sketch and
/// starts it.
#[test]
fn a_sketch_goes_into_an_uno_through_its_boot_loader() {
    let (Some(boot), Some(sketch)) = (file("optiboot_atmega328.hex"), file("uno/avr_serial.ino.hex")) else { return };
    const IN_SYNC: u8 = 0x14;
    const OK: u8 = 0x10;
    let mut uno = Bench::with_converter("ATmega328P", ["PD0", "PD1", "PB5", "PC6"], "FF DE FD", boot);
    let port = uno.wait_for_port(3000);
    uno.open(port, 115_200);
    uno.run(100);
    uno.take();
    assert_eq!(uno.ask(b"0 ", 2), [IN_SYNC, OK], "STK_GET_SYNC");
    assert_eq!(uno.ask(b"u ", 5), [IN_SYNC, 0x1E, 0x95, 0x0F, OK], "STK_READ_SIGN");
    let image = image(&sketch);
    let address = |at: usize| [b'U', (at / 2) as u8, (at / 2 >> 8) as u8, b' '];
    for (n, page) in image.chunks(128).enumerate() {
        assert_eq!(uno.ask(&address(n * 128), 2), [IN_SYNC, OK]);
        let mut page = page.to_vec();
        page.resize(128, 0xFF);
        let message = [&[b'd', 0, 128, b'F'], page.as_slice(), b" "].concat();
        assert_eq!(uno.ask(&message, 2), [IN_SYNC, OK], "STK_PROG_PAGE at {}", n * 128);
    }
    for (n, page) in image.chunks(128).enumerate() {
        uno.ask(&address(n * 128), 2);
        let answer = uno.ask(b"t\0\x80F ", 130);
        assert!(answer[1..=page.len()] == *page, "page {n} reads back as it was written");
    }
    assert_eq!(uno.machine.status()["U1"]["pages_written"], json!(image.len().div_ceil(128)));
    uno.ask(b"Q ", 2);
    // the watchdog of the boot loader starts the sketch, which says something and answers
    let said = uno.hear("hello", 2000);
    assert!(said.contains("hello from pin 13"), "{said}");
    uno.say(b"abc\n");
    uno.hear("got abc", 500);

    // closing and opening the port resets it: after the boot loader has waited in vain it says hello again
    uno.close(port, 115_200);
    uno.run(100);
    uno.take();
    uno.open(port, 115_200);
    uno.hear("hello", 3000);
    assert!(uno.machine.status()["U1"]["resets"]["Pin"].as_u64() >= Some(2));
    assert_eq!(uno.findings(), Vec::<String>::new());
}

/// The sketch keeps its count of starts in the EEPROM, and an image of the chip brings all of it back.
#[test]
fn what_a_sketch_has_written_to_its_eeprom_stays() {
    let Some(sketch) = file("uno/avr_serial.ino.hex") else { return };
    let start = |program: PathBuf| {
        let mut uno = Bench::with_converter("ATmega328P", ["PD0", "PD1", "PB5", "PC6"], "", program);
        let port = uno.wait_for_port(3000);
        uno.open(port, 115_200);
        let said = uno.hear("start ", 3000);
        uno.run(50);
        (said + &String::from_utf8_lossy(&uno.take()), uno)
    };
    let number = |said: &str| said.rsplit("start ").next().unwrap().split_whitespace().next().unwrap().parse::<u32>().unwrap();
    let (first, mut uno) = start(sketch);
    let kept = std::env::temp_dir().join(format!("boardsim-avr-{}.bin", std::process::id()));
    std::fs::write(&kept, uno.machine.flash("U1").unwrap()).unwrap();
    let (second, _) = start(kept.clone());
    std::fs::remove_file(kept).unwrap();
    assert!(number(&second) > number(&first), "{first:?}, then {second:?}");
}

/// Two chips and two programs of Arduino: the firmware of the ATmega16U2 is the serial port, and resets the other chip.
#[test]
fn an_uno_r3_talks_through_its_second_chip() {
    let (Some(firmware), Some(sketch)) =
        (file("Arduino-COMBINED-dfu-usbserial-atmega16u2-Uno-Rev3.hex"), file("uno/avr_serial.ino.with_bootloader.hex"))
    else {
        return;
    };
    let mut uno = Bench::uno_r3(firmware, sketch);
    let port = uno.wait_for_port(5000);
    let device: Vec<(u16, u16)> = uno.computer.devices().map(|(_, _, device)| (device.vendor, device.product)).collect();
    assert_eq!(device, [(0x2341, 0x0043)]);
    uno.open(port, 115_200);
    uno.hear("hello from pin 13", 5000);
    uno.say(b"two chips\n");
    uno.hear("got two chips", 500);
    let resets = |uno: &Bench| uno.machine.status()["U1"]["resets"]["Pin"].as_u64().unwrap_or(0);
    let before = resets(&uno);
    uno.close(port, 115_200);
    uno.run(100);
    uno.open(port, 115_200);
    uno.hear("hello", 3000);
    assert_eq!(resets(&uno), before + 1, "opening the port resets the board once");
    assert_eq!(uno.findings(), Vec::<String>::new());
}

/// GRBL, the controller of milling machines and laser cutters: 250 steps for a millimetre, with the pauses that its acceleration asks for.
#[test]
fn grbl_counts_its_steps() {
    let Some(grbl) = file("grbl.hex") else { return };
    // the pin of the LED is the spindle's direction there, and PD2 is the step of the X axis
    let mut uno = Bench::with_converter("ATmega328P", ["PD0", "PD1", "PD2", "PC6"], "FF DE FD", grbl);
    let port = uno.wait_for_port(3000);
    uno.open(port, 115_200);
    uno.hear("Grbl 1.1h ['$' for help]", 3000);
    uno.machine.board().set_trace(true);
    assert_eq!(uno.ask(b"G91 G0 X1\n", 4), b"ok\r\n");
    uno.run(2000);
    let state = String::from_utf8_lossy(&uno.ask(b"?", 40)).into_owned();
    assert!(state.contains("<Idle|MPos:1.000,0.000,0.000"), "{state}");
    let board = uno.machine.board();
    let steps = board
        .take_trace()
        .iter()
        .filter(|event| matches!(event, TraceEvent::Level { net, level: Level::High, .. } if board.net_name(*net) == "LED"))
        .count();
    assert_eq!(steps, 250);
}

/// The Mega: 22-bit program counter, ELPM, the first of four serial ports.
#[test]
fn a_mega_runs_its_sketch() {
    let Some(sketch) = file("mega/avr_serial.ino.with_bootloader.hex") else { return };
    let mut mega = Bench::with_converter("ATmega2560", ["PE0", "PE1", "PB7", "RESET"], "FF D8 FD", sketch);
    let port = mega.wait_for_port(3000);
    mega.open(port, 115_200);
    mega.hear("hello from pin 13", 5000);
    mega.say(b"xyz\n");
    mega.hear("got xyz", 500);
    assert_eq!(mega.findings(), Vec::<String>::new());
}

/// The Leonardo is a serial port by itself. Opened with 1200 baud and closed, it goes into its boot loader, another device that reads
/// and writes the flash (AVR109).
#[test]
fn a_leonardo_is_a_serial_port_and_goes_into_its_boot_loader() {
    let (Some(sketch), Some(boot)) = (file("leonardo/avr_serial.ino.hex"), file("Caterina-Leonardo.hex")) else { return };
    let mut board = Bench::leonardo(with_boot_loader(&sketch, &boot, 0x7000));
    let named =
        |board: &Bench, name: &str| board.computer.devices().any(|(_, _, device)| device.name == name && device.vendor == 0x2341);
    for _ in 0..1500 {
        if named(&board, "Arduino Leonardo") && board.port().is_some() {
            break;
        }
        board.run(10);
    }
    assert!(named(&board, "Arduino Leonardo"), "{:#}", board.machine.status());
    let port = board.wait_for_port(1000);
    board.open(port, 115_200);
    board.hear("hello from pin 13", 5000);
    board.say(b"leo\n");
    board.hear("got leo", 500);

    board.open(port, 1200);
    board.run(50);
    board.close(port, 1200);
    board.run(1500);
    let port = board.wait_for_port(3000);
    let device: Vec<(u16, u16)> = board.computer.devices().map(|(_, _, device)| (device.vendor, device.product)).collect();
    assert_eq!(device, [(0x2341, 0x0036)], "the boot loader has a product number of its own");
    board.open(port, 57_600);
    board.run(20);
    assert_eq!(board.ask(b"S", 7), b"CATERIN");
    assert_eq!(board.ask(b"s", 3), [0x87, 0x95, 0x1E], "signature");
    // leaving it starts the sketch again
    board.ask(b"E", 1);
    for _ in 0..1000 {
        if named(&board, "Arduino Leonardo") {
            break;
        }
        board.run(10);
    }
    assert!(named(&board, "Arduino Leonardo"), "{:#}", board.machine.status());
    assert_eq!(board.findings(), Vec::<String>::new());
}
