//! An ESP32-S3 as a USB device of its own (USB OTG with TinyUSB), running sketches built with Arduino's libraries. Skipped where
//! the sketches have not been built. To build them, from the root of BoardSim, for `S` in `usb_serial` and `usb_keyboard`:
//!
//!     arduino-cli compile --fqbn esp32:esp32:esp32s3:USBMode=default --output-dir .tools/sketches/S crates/e2e/sketches/S
//!
//! The keyboard stays inside this test on purpose: plugged into the kernel it would type into somebody's window.
#![allow(clippy::unwrap_used)]
use board::{BoardSpec, Ns, PartSpec, PinSpec, Program, SerialPort};
use machine::Machine;
use serde_json::json;
use std::path::Path;
use usb::{Computer, Transfer};

const MS: Ns = 1_000_000;

fn part(reference: &str, model: &str, pins: &[(&str, &str)]) -> PartSpec {
    let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
    let pins = pins.iter().map(pin).collect();
    PartSpec { reference: reference.into(), model: model.into(), pins, ..PartSpec::default() }
}

struct Bench {
    machine: Machine,
    computer: Computer,
}

impl Bench {
    /// The module with its supply, a button at GPIO0 and a cable to the computer.
    fn new(sketch: &str) -> Option<Self> {
        let file = format!("../../.tools/sketches/{sketch}/{sketch}.ino.merged.bin");
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
        if !file.is_file() {
            println!("skipped: {} is missing", file.display());
            return None;
        }
        let module = [("3V3", "+3V3"), ("GND", "GND"), ("EN", "/EN"), ("GPIO0", "/BOOT"), ("GPIO19", "/DM"), ("GPIO20", "/DP")];
        let mut supply = part("BAT1", "Battery", &[("POS", "+3V3"), ("NEG", "GND")]);
        supply.params.insert("volts".into(), json!(3.3));
        let mut pull = part("R1", "Resistor", &[("1", "+3V3"), ("2", "/EN")]);
        pull.params.insert("ohms".into(), json!(1e4));
        let host = [("VBUS", "VBUS"), ("DP", "/DP"), ("DM", "/DM"), ("GND", "GND")];
        let spec = BoardSpec {
            name: sketch.into(),
            processors: vec!["U1".into()],
            nets: ["+3V3", "GND", "/EN", "/BOOT", "/DM", "/DP", "VBUS"].map(String::from).to_vec(),
            parts: vec![
                part("U1", "ESP32S3", &module),
                supply,
                pull,
                part("SW1", "Switch", &[("1", "/BOOT"), ("2", "GND")]),
                PartSpec { external: true, ..part("PC1", "UsbHost", &host) },
            ],
            faults: Vec::new(),
        };
        let program = Program { processor: "U1".into(), file, ..Program::default() };
        let mut machine = Machine::new(&spec, linked::model, &[program]).unwrap();
        let computer = Computer::new(&mut machine, ["U1"]);
        Some(Self { machine, computer })
    }
    fn run(&mut self, ms: u64) {
        self.computer.run_for(&mut self.machine, ms * MS).unwrap();
    }
    /// Runs until the sketch has made its own device; before that the chip shows its USB serial/JTAG controller.
    fn find(&mut self, name: &str) {
        for _ in 0..300 {
            self.run(10);
            if self.computer.devices().any(|(_, _, device)| device.name == name) {
                return;
            }
        }
        let seen: Vec<_> = self.computer.devices().map(|(_, _, device)| device.name.clone()).collect();
        panic!("no {name} after 3 s, only {seen:?}: {:#}", self.machine.status());
    }
}

#[test]
fn a_serial_port_made_by_the_sketch() {
    let Some(mut bench) = Bench::new("usb_serial") else { return };
    bench.find("ESP32S3_DEV");
    let device = bench.computer.devices().next().unwrap().2;
    assert_eq!((device.vendor, device.manufacturer.as_str()), (0x303A, "Espressif Systems"));
    let port = bench.computer.ports().iter().position(|port| port.ready).unwrap();
    let text: Vec<u8> = (0..500).map(|n| b'a' + (n * 7 % 26) as u8).collect();
    bench.computer.port(port).unwrap().configure(board::Line { baud: 115_200, dtr: true, rts: true });
    bench.run(100);
    bench.computer.port(port).unwrap().take();
    bench.computer.port(port).unwrap().send(&text);
    bench.run(500);
    let heard = bench.computer.port(port).unwrap().take();
    assert_eq!(String::from_utf8_lossy(&heard), String::from_utf8_lossy(&text.to_ascii_uppercase()));
}

/// The control lines as esptool moves them ask the sketch for a new program: it gives the USB pads to the serial/JTAG controller and
/// restarts into the ROM, which waits there. The computer sees one device leave and another one come.
#[test]
fn the_sketch_makes_way_for_a_new_program() {
    let Some(mut bench) = Bench::new("usb_serial") else { return };
    bench.find("ESP32S3_DEV");
    let port = bench.computer.ports().iter().position(|port| port.ready).unwrap();
    for (dtr, rts) in [(false, false), (false, true), (true, true), (true, false), (false, false)] {
        bench.computer.port(port).unwrap().configure(board::Line { baud: 115_200, dtr, rts });
        bench.run(50);
    }
    bench.find("USB JTAG/serial debug unit");
    bench.run(2000);
    let console = bench.machine.status()["U1"]["console"].to_string();
    assert!(console.contains("boot:0x0 (DOWNLOAD(USB/UART0))") && console.contains("waiting for download"), "{console}");
    assert_eq!(bench.machine.status()["U1"]["resets"]["RwdtSystem"], json!(null), "no watchdog guards a download");
}

/// HID usage tables, chapter 10: 4 is "a", 30 is "1", 39 is "0", 44 is the space bar.
fn letter(modifiers: u8, key: u8) -> char {
    let small = match key {
        4..=29 => b'a' + key - 4,
        30..=38 => b'1' + key - 30,
        39 => b'0',
        44 => b' ',
        _ => b'?',
    };
    let is_shifted = modifiers & 0x22 != 0;
    char::from(if is_shifted { small.to_ascii_uppercase() } else { small })
}

#[test]
fn a_keyboard_types_when_the_button_is_pressed() {
    let Some(mut bench) = Bench::new("usb_keyboard") else { return };
    bench.find("ESP32S3_DEV");
    let (number, _, device) = bench.computer.devices().next().unwrap();
    let keyboard = device.interfaces.iter().find(|interface| interface.class[0] == 3).expect("an interface for people");
    let input = *keyboard.endpoints.iter().find(|endpoint| endpoint.address & 0x80 != 0).unwrap();
    assert_eq!((input.kind, device.pause(input.address)), (3, Ns::from(input.interval) * MS));
    let pause = device.pause(input.address);
    // what its driver does: always one transfer waiting
    let ask = |computer: &mut Computer, id| {
        assert!(computer.submit(number, id, input.address, Transfer::input(input.address, input.packet, input.packet)));
    };
    ask(&mut bench.computer, 0);
    bench.run(200);
    assert!(bench.computer.take_finished().is_empty(), "nobody has pressed anything");
    bench.machine.board().set("SW1", "closed", &json!(true)).unwrap();
    let (mut text, mut last, mut times) = (String::new(), 0, Vec::new());
    for id in 1..4000 {
        bench.computer.run_for(&mut bench.machine, usb::FRAME).unwrap();
        for (_, (_, report)) in bench.computer.take_finished() {
            // the number of the report, modifiers, a reserved byte, six keys
            let report = report.unwrap();
            assert_eq!((report.len(), report[0]), (9, 1), "{report:?}");
            if report[3] != 0 && report[3] != last {
                text.push(letter(report[1], report[3]));
            }
            last = report[3];
            times.push(bench.machine.now());
            ask(&mut bench.computer, id);
        }
    }
    assert_eq!(text, "Hello 1");
    assert!(times.windows(2).all(|two| two[1] - two[0] >= pause - usb::FRAME), "{pause} ns between two reports: {times:?}");
}
