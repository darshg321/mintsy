//! The two USB chips of the Icey board.
#[path = "chips_support.rs"]
mod support;
use board::{Level, McuEvent, SerialByte};
use serde_json::json;
use support::{Bench, MS, part, resistor};

fn max3421e(crystal: bool, extra: Vec<board::PartSpec>) -> Bench {
    let mut pins = vec![("VCC", "VCC"), ("VL", "VCC"), ("GND", "GND"), ("SS", "CS"), ("SCLK", "SCK"), ("VBCOMP", "VBUS")];
    pins.extend(["MOSI", "MISO", "INT", "RES", "DP", "DM", "XI", "XO", "GPIN0", "GPOUT0"].map(|name| (name, name)));
    let mut parts = vec![part("U3", "MAX3421E", "MAX3421EETJ+", json!({}), &pins)];
    if crystal {
        parts.push(part("X1", "Crystal", "", json!({ "hz": 12e6 }), &[("OSC1", "XI"), ("OSC2", "XO")]));
    }
    parts.extend(extra);
    let mut bench = Bench::new(parts);
    bench.mode = 0;
    bench.drive("RES", 3.3);
    bench.drive("VCC", 3.3);
    bench
}
fn write(bench: &mut Bench, register: u8, value: u8) {
    bench.transfer(&[register << 3 | 2, value]);
}
fn read(bench: &mut Bench, register: u8) -> u8 {
    bench.transfer(&[register << 3, 0])[1]
}

/// The start-up of the USB Host Shield library: FDUPSPI, chip reset, wait for the oscillator, host mode, sample the bus.
#[test]
fn a_host_driver_brings_it_up() {
    let mut bench = max3421e(true, vec![resistor("R1", 1500.0, "DP", "PLUG")]);
    assert_eq!(read(&mut bench, 18), 0xFF, "half duplex: it answers on the other line");
    assert!(bench.found("usb-half-duplex"));
    write(&mut bench, 17, 0x18); // FDUPSPI, INTLEVEL
    assert_eq!(read(&mut bench, 18), 0x13);
    write(&mut bench, 15, 0x20);
    write(&mut bench, 15, 0x00);
    assert_eq!(read(&mut bench, 13) & 1, 0, "the oscillator needs a moment");
    bench.wait(5 * MS);
    assert_eq!(read(&mut bench, 13) & 1, 1, "OSCOKIRQ");
    write(&mut bench, 27, 0xC1); // pull-downs, host
    write(&mut bench, 26, 0x20); // CONDETIE
    write(&mut bench, 16, 0x01);
    write(&mut bench, 29, 0x04); // SAMPLEBUS
    assert_eq!(read(&mut bench, 31) & 0xC0, 0, "nothing plugged in");
    // a full-speed device appears
    bench.drive("PLUG", 3.3);
    assert_eq!(read(&mut bench, 25) & 0x20, 0x20, "CONDETIRQ");
    assert_eq!(bench.level("INT"), Level::Low);
    assert_eq!(read(&mut bench, 31) & 0xC0, 0x80, "J state");
    write(&mut bench, 25, 0x20);
    assert_ne!(bench.level("INT"), Level::Low);
    // status comes back with every command byte
    assert_eq!(bench.transfer(&[25 << 3, 0])[0], 0x08, "SNDBAVIRQ");
    // bus reset takes 50 ms
    write(&mut bench, 29, 0x01);
    bench.wait(49 * MS);
    assert_eq!(read(&mut bench, 29) & 1, 1);
    bench.wait(2 * MS);
    assert_eq!((read(&mut bench, 29) & 1, read(&mut bench, 25) & 1), (0, 1));
    // a transfer finds nobody
    write(&mut bench, 30, 0x10);
    bench.wait(MS);
    assert_eq!((read(&mut bench, 25) & 0x80, read(&mut bench, 31) & 0x0F), (0x80, 0x0E));
    assert!(bench.found("usb-device-not-simulated"));
}

#[test]
fn its_pins_and_resets() {
    let mut bench = max3421e(true, vec![]);
    write(&mut bench, 17, 0x10);
    write(&mut bench, 20, 0x01);
    assert_eq!(bench.level("GPOUT0"), Level::High);
    assert_eq!(read(&mut bench, 20), 0xF1, "inputs are pulled up");
    bench.drive("GPIN0", 0.0);
    assert_eq!(read(&mut bench, 20), 0xE1);
    write(&mut bench, 28, 0x12);
    bench.drive("RES", 0.0);
    bench.drive("RES", 3.3);
    assert_eq!(read(&mut bench, 28), 0, "RES clears PERADDR");
    assert_eq!(read(&mut bench, 17), 0x10, "but not the SPI settings");
    bench.drive("VBUS", 5.0);
    assert_eq!(read(&mut bench, 13) & 0x40, 0x40, "VBUSIRQ");
}

#[test]
fn a_max3421e_without_crystal_or_power() {
    let mut bench = max3421e(false, vec![]);
    write(&mut bench, 17, 0x10);
    bench.wait(100 * MS);
    assert_eq!((read(&mut bench, 18), read(&mut bench, 13) & 1), (0x13, 0), "registers work, the oscillator does not");
    assert!(bench.found("usb-no-clock"));
    bench.drive("VCC", 0.0);
    read(&mut bench, 18);
    assert!(bench.found("chip-unpowered"));
}

/// As on the Icey: 3.3 V, the 1.8 V core from its own regulator, a 12 MHz crystal, 12k at REF, a computer on the cable.
fn ft2232h(reference: f64, second_core_pad: &str, hz: f64) -> Bench {
    let mut pins = vec![("VREGIN", "VCC"), ("VREGOUT", "VCORE"), ("VCORE", "VCORE"), ("VCORE", second_core_pad)];
    pins.extend(["VCCIO", "VPHY", "VPLL"].map(|name| (name, "VCC")));
    pins.extend(["GND", "DP", "DM", "OSCI", "OSCO", "REF", "RESET", "PWREN"].map(|name| (name, name)));
    pins.extend(["TXD_A", "RXD_A", "TXD_B", "RXD_B", "DTR_B"].map(|name| (name, name)));
    let mut host = part("PC1", "UsbHost", "", json!({}), &[("VBUS", "VBUS"), ("DP", "DP"), ("DM", "DM"), ("GND", "GND")]);
    host.external = true;
    let mut bench = Bench::new(vec![
        part("U6", "UsbSerial", "FT2232HL", json!({}), &pins),
        part("X2", "Crystal", "", json!({ "hz": hz }), &[("OSC1", "OSCI"), ("OSC2", "OSCO")]),
        resistor("R16", reference, "REF", "GND"),
        host,
    ]);
    bench.drive("RESET", 3.3);
    bench.drive("VCC", 3.3);
    bench
}
fn ready(bench: &Bench) -> bool {
    bench.state("U6")["ready"] == json!(true)
}

#[test]
fn an_ft2232h_becomes_two_serial_ports() {
    let mut bench = ft2232h(12e3, "VCORE", 12e6);
    let core = bench.fabric.volts(bench.pin("VCORE"));
    assert!(core.is_some_and(|v| (v - 1.8).abs() < 0.01), "{core:?}");
    assert!(!ready(&bench) && bench.level("PWREN") == Level::High);
    bench.wait(200 * MS);
    assert!(ready(&bench) && bench.level("PWREN") == Level::Low, "{}", bench.state("U6"));
    // both directions, on port B
    let (transmit, receive) = (bench.pin("RXD_B"), bench.pin("TXD_B"));
    bench.fabric.set("U6", "send_b", &json!("hi")).expect("sends");
    bench.fabric.take_mcu_events();
    bench.wait(MS);
    let events = bench.fabric.take_mcu_events();
    let heard = events.iter().filter_map(|event| match event {
        McuEvent::Serial { pin, byte } if *pin == receive => Some(byte.value),
        _ => None,
    });
    assert_eq!(heard.collect::<Vec<u8>>(), b"hi");
    bench.fabric.mcu_drive(transmit, 3.3, 30.0);
    bench.fabric.mcu_send_serial(transmit, SerialByte::new(b'!', 115_200));
    bench.wait(MS);
    assert_eq!(bench.state("U6")["ports"]["b"]["received"], json!("!"));
    bench.fabric.set("U6", "dtr_b", &json!(true)).expect("setting");
    assert_eq!(bench.level("DTR_B"), Level::Low);
    // the cable is pulled
    bench.fabric.set("PC1", "connected", &json!(false)).expect("setting");
    assert!(!ready(&bench) && bench.fabric.set("U6", "send_b", &json!("x")).is_err());
    assert!(!["usb-reference", "usb-no-clock", "over-voltage", "unstable"].iter().any(|code| bench.found(code)));
}

#[test]
fn an_ft2232h_with_mistakes() {
    let mut bench = ft2232h(12e3, "", 12e6);
    bench.wait(300 * MS);
    assert!(!ready(&bench), "one VCORE pad is not connected");
    let mut bench = ft2232h(12e3, "VCORE", 8e6);
    bench.wait(300 * MS);
    assert!(!ready(&bench) && bench.found("usb-no-clock"));
    let bench = ft2232h(1.2e3, "VCORE", 12e6);
    assert!(bench.found("usb-reference"));
}
