use crate::bench::{ICEPROG, MS, board, drive, part, state};
use board::{Fabric, SerialPort};
use serde_json::json;
use usb::{Board, Computer, Flow, Modem, Settings};

fn run(computer: &mut Computer, fabric: &mut Fabric, ms: u64) {
    for _ in 0..ms * 8 {
        fabric.run_for(usb::FRAME).expect("runs");
        computer.poll(fabric);
    }
}
fn paths(computer: &Computer) -> Vec<(&str, &str, bool)> {
    computer.ports().iter().map(|port| (port.name.as_str(), port.path.as_str(), port.ready)).collect()
}

#[test]
fn chips_become_serial_ports() {
    let bridge = [("VREGIN", "VBUS5"), ("GND", "GND"), ("DP", "DP2"), ("DM", "DM2"), ("TXD_A", "L2"), ("RXD_A", "L2")];
    let bridge = [&bridge[..], &[("VREGOUT", "V33")]].concat();
    let host = [("VBUS", "VBUS2"), ("DP", "DP2"), ("DM", "DM2"), ("GND", "GND")];
    let mut second = part("PC2", "UsbHost", &json!({}), &host);
    second.external = true;
    linked::register();
    let library = library::Library::built_in().expect("library");
    let cp2102 = serde_json::Value::Object(library.entry("cp2102").expect("entry").defaults());
    let extra = vec![part("U7", "UsbSerial", &cp2102, &bridge), second, part("U8", "VirtualPort", &json!({}), &[("X", "GND")])];
    let mut fabric = board(ICEPROG, 0, extra);
    drive(&mut fabric, "VBUS5", 5.0);
    let mut computer = Computer::new(&mut fabric, ["U2", "U4", "U6", "U7", "U8"]);
    computer.poll(&mut fabric);
    assert!(computer.is_busy());
    run(&mut computer, &mut fabric, 300);
    assert!(!computer.is_busy());
    let expected = [
        ("U6 channel A", "/dev/ttyUSB0", true),
        ("U6 channel B", "/dev/ttyUSB1", true),
        ("U7", "/dev/ttyUSB2", true),
        ("U8", "/dev/ttyACM0", true),
    ];
    assert_eq!(paths(&computer), expected);
    let names: Vec<_> =
        computer.devices().map(|(_, part, device)| (part, device.vendor, device.product, device.name.clone())).collect();
    assert_eq!(
        names,
        [
            ("U6", 0x0403, 0x6010, "Dual RS232-HS".to_owned()),
            ("U7", 0x10C4, 0xEA60, "CP2102 USB to UART Bridge Controller".to_owned()),
            ("U8", 0x0483, 0x5740, "Virtual COM Port".to_owned()),
        ]
    );
    // data goes round: over the wire on channel B, through the bridge, and in capitals from the microcontroller
    let text = b"The quick brown fox jumps over the lazy dog, 0123456789, more than one packet of 64".to_vec();
    for (index, capitals) in [(1, false), (2, false), (3, true)] {
        let port = computer.port(index).expect("port");
        port.settings = Settings { baud: 115_200, ..Settings::default() };
        port.send(&text);
        run(&mut computer, &mut fabric, 60);
        let got = computer.port(index).expect("port").take();
        assert_eq!(got, if capitals { text.to_ascii_uppercase() } else { text.clone() }, "port {index}");
    }
    assert_eq!(state(&fabric, "U8"), json!({ "baud": 115_200, "lines": 3 }));
    assert_eq!(state(&fabric, "U6")["channels"]["B"]["baud"], json!(115_246));
}

#[test]
fn a_closed_port_and_a_pulled_cable() {
    let mut fabric = board(ICEPROG, 0, vec![]);
    let mut computer = Computer::new(&mut fabric, ["U6"]);
    run(&mut computer, &mut fabric, 200);
    let port = computer.port(1).expect("port");
    port.open = true;
    port.settings.flow = Flow::RtsCts;
    drive(&mut fabric, "BDBUS3", 0.0);
    run(&mut computer, &mut fabric, 40);
    assert_eq!(computer.ports()[1].modem, Modem { cts: true, ..Modem::default() });
    assert_eq!(state(&fabric, "U6")["channels"]["B"]["dtr"], json!(true));
    fabric.set("PC1", "connected", &json!(false)).expect("setting");
    run(&mut computer, &mut fabric, 5);
    assert_eq!(paths(&computer).iter().map(|port| port.2).collect::<Vec<_>>(), [false, false]);
    fabric.set("PC1", "connected", &json!(true)).expect("setting");
    run(&mut computer, &mut fabric, 200);
    assert_eq!(paths(&computer), [("U6 channel A", "/dev/ttyUSB0", true), ("U6 channel B", "/dev/ttyUSB1", true)]);
    let port = computer.port(1).expect("port");
    port.take();
    port.send(b"again");
    run(&mut computer, &mut fabric, 60);
    assert_eq!(computer.port(1).expect("port").take(), b"again", "its driver has set it up anew");
    assert_eq!(fabric.now() / MS, 505);
}
