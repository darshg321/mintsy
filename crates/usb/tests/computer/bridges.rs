//! USB to serial converters with requests of their own: the driver of the computer against the chip, directly and over a
//! USB/IP line.
use crate::bench::{ICEPROG, MS, board, drive, part, state};
use crate::line::Remote;
use board::{Fabric, SerialPort};
use library::Library;
use serde_json::{Value, json};
use usb::{Board, Computer, Modem, Settings};

/// How each of them is supplied from 5 V (`VBUS5`) or 3.3 V (`VCC`).
const CP2102: &[(&str, &str)] = &[("VREGIN", "VBUS5"), ("VREGOUT", "V33")];
const CH340C: &[(&str, &str)] = &[("VCC", "VCC"), ("V3", "VCC")];
const CH343: &[(&str, &str)] = &[("VCC", "VCC"), ("V3", "VCC"), ("VCCIO", "VCC")];

/// The bench with this chip as `U7`, its data lines tied together.
fn chip(id: &str, supply: &[(&str, &str)]) -> Fabric {
    let library = Library::built_in().expect("library");
    let figures = Value::Object(library.entry(id).expect("entry").defaults());
    let wires = [
        ("GND", "GND"),
        ("DP", "DP2"),
        ("DM", "DM2"),
        ("TXD_A", "L2"),
        ("RXD_A", "L2"),
        ("CTS_A", "CTS"),
        ("RTS_A", "RTS"),
        ("DTR_A", "DTR"),
    ];
    let mut host = part("PC2", "UsbHost", &json!({}), &[("VBUS", "VBUS2"), ("DP", "DP2"), ("DM", "DM2"), ("GND", "GND")]);
    host.external = true;
    let mut fabric = board(ICEPROG, 0, vec![part("U7", "UsbSerial", &figures, &[supply, &wires].concat()), host]);
    if supply.iter().any(|(_, net)| *net == "VBUS5") {
        drive(&mut fabric, "VBUS5", 5.0);
    }
    fabric
}

fn use_it(board: &mut dyn Board, id: &str, path: &str, name: &str, touch: &mut dyn FnMut(&mut dyn Board, bool)) {
    let mut computer = Computer::new(board, ["U7"]);
    let run = |computer: &mut Computer, board: &mut dyn Board, ms: u64| {
        for _ in 0..ms * 8 {
            board.run_for(usb::FRAME).expect("runs");
            computer.poll(board);
        }
    };
    run(&mut computer, board, 300);
    let port = computer.ports().first().unwrap_or_else(|| panic!("{id}: no port"));
    assert_eq!((port.path.as_str(), port.name.as_str(), port.ready), (path, "U7", true), "{id}");
    assert_eq!(computer.devices().next().map(|(.., device)| device.name.clone()).as_deref(), Some(name), "{id}");
    let port = computer.port(0).expect("port");
    port.settings = Settings { baud: 460_800, ..Settings::default() };
    // more than the chip can keep at once
    let text: Vec<u8> = (0..3000).map(|n| b' ' + (n * 7 % 90) as u8).collect();
    port.send(&text);
    run(&mut computer, board, 200);
    let got = computer.port(0).expect("port").take();
    assert!(got == text, "{id}: {} of {}", got.len(), text.len());
    for active in [true, false] {
        touch(board, active);
        run(&mut computer, board, 5);
        let modem = computer.ports()[0].modem;
        assert_eq!(modem, Modem { cts: active, ..modem }, "{id}");
    }
}

#[test]
fn converters_with_their_drivers() {
    let bridge = "CP2102 USB to UART Bridge Controller";
    for (id, supply, path, name) in [
        ("cp2102", CP2102, "/dev/ttyUSB0", bridge),
        ("ch340c", CH340C, "/dev/ttyUSB0", "USB Serial"),
        ("ch343", CH343, "/dev/ttyACM0", "USB Single Serial"),
    ] {
        let mut fabric = chip(id, supply);
        // the standard class has no message for CTS
        if id == "ch343" {
            let mut computer = Computer::new(&mut fabric, ["U7"]);
            for _ in 0..2400 {
                Board::run_for(&mut fabric, usb::FRAME).expect("runs");
                computer.poll(&mut fabric);
            }
            let port = computer.port(0).expect("port");
            assert_eq!((port.path.as_str(), port.ready), (path, true));
            port.settings.baud = 1_000_000;
            port.send(b"standard");
            for _ in 0..80 {
                Board::run_for(&mut fabric, usb::FRAME).expect("runs");
                computer.poll(&mut fabric);
            }
            assert_eq!(computer.port(0).expect("port").take(), b"standard");
            continue;
        }
        let pin = fabric.pin_of(fabric.processors()[0], "CTS").expect("pin");
        fabric.drive(pin, 3.3, 100.0);
        let shared = std::rc::Rc::new(std::cell::RefCell::new(fabric));
        let mut near = Shared(shared.clone());
        let mut touch = |_: &mut dyn Board, active: bool| shared.borrow_mut().drive(pin, if active { 0.0 } else { 3.3 }, 100.0);
        use_it(&mut near, id, path, name, &mut touch);
        let after = state(&shared.borrow(), "U7");
        assert_eq!(after["ports"]["a"]["rts"], json!(true), "{after}");
    }
}

/// A chip that lost its supply has forgotten what the program before had set: with RTS or DTR still low, a board would stay in reset.
#[test]
fn a_converter_without_supply_forgets_its_lines() {
    let mut fabric = chip("cp2102", CP2102);
    let mut computer = Computer::new(&mut fabric, ["U7"]);
    let run = |fabric: &mut Fabric, computer: &mut Computer, ms: u64| {
        for _ in 0..ms * 8 {
            Board::run_for(fabric, usb::FRAME).expect("runs");
            computer.poll(fabric);
        }
    };
    run(&mut fabric, &mut computer, 300);
    computer.port(0).expect("port").send(b"x");
    run(&mut fabric, &mut computer, 20);
    let lines = |fabric: &Fabric| {
        let port = state(fabric, "U7")["ports"]["a"].clone();
        [port["rts"].clone(), port["dtr"].clone()]
    };
    assert_eq!(lines(&fabric), [json!(true), json!(true)]);
    drive(&mut fabric, "VBUS5", 0.0);
    run(&mut fabric, &mut computer, 20);
    assert!(!computer.ports()[0].ready);
    drive(&mut fabric, "VBUS5", 5.0);
    run(&mut fabric, &mut computer, 300);
    assert!(computer.ports()[0].ready && !computer.ports()[0].open);
    assert_eq!(lines(&fabric), [json!(false), json!(false)]);
}

/// The same board for the test and for what is tested.
struct Shared(std::rc::Rc<std::cell::RefCell<Fabric>>);
impl Board for Shared {
    fn now(&self) -> board::Ns {
        self.0.borrow().now()
    }
    fn run_for(&mut self, ns: board::Ns) -> Result<(), String> {
        Board::run_for(&mut *self.0.borrow_mut(), ns)
    }
    fn usb(&mut self, reference: &str, action: &mut dyn FnMut(&mut dyn board::UsbFunction)) -> bool {
        Board::usb(&mut *self.0.borrow_mut(), reference, action)
    }
    fn serial(&mut self, reference: &str, index: usize, action: &mut dyn FnMut(&mut dyn SerialPort)) -> bool {
        Board::serial(&mut *self.0.borrow_mut(), reference, index, action)
    }
}

/// The whole way of a real computer: driver, host controller, line, chip.
#[test]
fn a_converter_at_the_end_of_a_line() {
    let mut remote = Remote::new(chip("cp2102", CP2102), &["U7"]);
    let mut computer = Computer::new(&mut remote, ["U7"]);
    let mut run = |computer: &mut Computer, ms: u64| {
        for _ in 0..ms * 8 {
            remote.run_for(usb::FRAME).expect("runs");
            computer.poll(&mut remote);
        }
    };
    run(&mut computer, 400);
    let port = computer.port(0).expect("port");
    assert!(port.ready);
    port.settings.baud = 115_200;
    port.send(b"over the line");
    run(&mut computer, 30);
    assert_eq!(computer.port(0).expect("port").take(), b"over the line");
    assert!(remote.now() < 1_000 * MS);
}
