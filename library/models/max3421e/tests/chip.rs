//! The MAX3421E as a USB host with devices behind it. The driver is the one of `hwtest.py`, which enumerated a real
//! keyboard on a real Icey board, plus a disk driver in the style of the USB Host Shield library.
#![allow(clippy::unwrap_used)]
use board::Level;
use serde_json::{Value, json};
use testbench::{Bench, MS, US, part, resistor};

const RCVFIFO: u8 = 1;
const SNDFIFO: u8 = 2;
const SUDFIFO: u8 = 4;
const RCVBC: u8 = 6;
const SNDBC: u8 = 7;
const USBIRQ: u8 = 13;
const USBCTL: u8 = 15;
const CPUCTL: u8 = 16;
const PINCTL: u8 = 17;
const HIRQ: u8 = 25;
const HIEN: u8 = 26;
const IOPINS1: u8 = 20;
const MODE: u8 = 27;
const PERADDR: u8 = 28;
const HCTL: u8 = 29;
const HXFR: u8 = 30;
const HRSL: u8 = 31;

/// Result codes, table 6 of the programming guide.
const NAK: u8 = 4;
const STALL: u8 = 5;
const TIMEOUT: u8 = 14;

struct Host {
    bench: Bench,
}

/// The chip as on the Icey: 33 ohm in the data lines, a USB-C port that is always on.
fn host_with(model: &str, params: Value, lines: [&str; 2]) -> Host {
    let mut pins = vec![
        ("VCC", "VCC"),
        ("VL", "VCC"),
        ("GND", "GND"),
        ("SS", "CS"),
        ("SCLK", "SCK"),
        ("VBCOMP", ""),
        ("DP", "HP"),
        ("DM", "HM"),
    ];
    pins.extend(["MOSI", "MISO", "INT", "GPX", "RES", "XI", "XO"].map(|name| (name, name)));
    let mut device =
        part("KB1", model, "", params, &[("VBUS", "VBUS"), ("GND", "GND"), ("DP", lines[0]), ("DM", lines[1]), ("CC", "CC")]);
    device.external = true;
    let mut bench = Bench::new(vec![
        part("U3", "MAX3421E", "MAX3421EETJ+", json!({}), &pins),
        part("X1", "Crystal", "", json!({ "hz": 12e6 }), &[("OSC1", "XI"), ("OSC2", "XO")]),
        resistor("R5", 33.0, "HM", "DM"),
        resistor("R6", 33.0, "HP", "DP"),
        resistor("R40", 56e3, "CC", "VBUS"),
        resistor("R1", 10e3, "INT", "VCC"),
        device,
    ]);
    (bench.mode, bench.hz) = (0, 6_000_000);
    bench.drive("RES", 3.3);
    bench.drive("VBUS", 5.0);
    bench.drive("VCC", 3.3);
    Host { bench }
}
fn host(model: &str, params: Value) -> Host {
    host_with(model, params, ["DP", "DM"])
}

impl Host {
    fn wr(&mut self, register: u8, values: &[u8]) {
        let mut bytes = vec![register << 3 | 2];
        bytes.extend(values);
        self.bench.transfer(&bytes);
    }
    fn rd(&mut self, register: u8) -> u8 {
        self.bench.transfer(&[register << 3, 0])[1]
    }
    /// Until the crystal runs, in full duplex mode.
    fn reset(&mut self) {
        self.wr(PINCTL, &[0x18]);
        self.wr(USBCTL, &[0x20]);
        self.wr(USBCTL, &[0x00]);
        let start = self.bench.fabric.now();
        while self.rd(USBIRQ) & 1 == 0 {
            assert!(self.bench.fabric.now() - start < 100 * MS, "OSCOKIRQ");
        }
    }
    /// J and K bits once something is there.
    fn detect(&mut self) -> u8 {
        self.wr(MODE, &[0xC1]);
        self.bench.wait(MS);
        self.wr(HCTL, &[0x04]);
        self.rd(HRSL) >> 6
    }
    fn bus_reset(&mut self, low_speed: bool) {
        self.wr(MODE, &[0xC9 | u8::from(low_speed) << 1]);
        self.wr(HCTL, &[0x01]);
        let start = self.bench.fabric.now();
        while self.rd(HCTL) & 1 != 0 {}
        let took = self.bench.fabric.now() - start;
        assert!((49 * MS..51 * MS).contains(&took), "{took}");
        self.bench.wait(20 * MS);
        self.wr(PERADDR, &[0]);
    }
    fn transfer(&mut self, token: u8, tries: u32) -> u8 {
        for _ in 0..tries {
            self.wr(HIRQ, &[0x80]);
            self.wr(HXFR, &[token]);
            let start = self.bench.fabric.now();
            while self.rd(HIRQ) & 0x80 == 0 {
                assert!(self.bench.fabric.now() - start < 2 * MS, "HXFRDNIRQ");
            }
            let result = self.rd(HRSL) & 0x0F;
            if result != NAK {
                return result;
            }
        }
        NAK
    }
    fn receive(&mut self) -> Vec<u8> {
        let count = usize::from(self.rd(RCVBC));
        let mut bytes = vec![0; count + 1];
        bytes[0] = RCVFIFO << 3;
        let data = self.bench.transfer(&bytes)[1..].to_vec();
        self.wr(HIRQ, &[0x04]);
        data
    }
    fn control_in(&mut self, setup: [u8; 8], packet: usize) -> Result<Vec<u8>, u8> {
        let done = |result: u8| if result == 0 { Ok(()) } else { Err(result) };
        self.wr(SUDFIFO, &setup);
        done(self.transfer(0x10, 1))?;
        let wanted = usize::from(setup[6]) | usize::from(setup[7]) << 8;
        let mut data = Vec::new();
        self.wr(HCTL, &[0x20]); // the data stage starts with DATA1
        while data.len() < wanted {
            done(self.transfer(0x00, 50))?;
            let piece = self.receive();
            data.extend(&piece);
            if piece.len() < packet {
                break;
            }
        }
        done(self.transfer(0xA0, 50))?;
        Ok(data)
    }
    fn control_out(&mut self, setup: [u8; 8]) -> Result<(), u8> {
        self.wr(SUDFIFO, &setup);
        for token in [0x10, 0x80] {
            match self.transfer(token, 50) {
                0 => {}
                result => return Err(result),
            }
        }
        Ok(())
    }
    fn descriptor(&mut self, kind: u8, index: u8, length: u16, packet: usize) -> Result<Vec<u8>, u8> {
        let [low, high] = length.to_le_bytes();
        self.control_in([0x80, 6, index, kind, 0, 0, low, high], packet)
    }
    /// Everything up to the configured device. Its device and configuration descriptors.
    fn enumerate(&mut self, low_speed: bool) -> (Vec<u8>, Vec<u8>) {
        self.reset();
        assert_eq!(self.detect(), if low_speed { 1 } else { 2 }, "K or J");
        self.bus_reset(low_speed);
        let packet = usize::from(self.descriptor(1, 0, 8, 8).expect("first descriptor")[7]);
        self.control_out([0, 5, 1, 0, 0, 0, 0, 0]).expect("address");
        self.bench.wait(2 * MS);
        self.wr(PERADDR, &[1]);
        let device = self.descriptor(1, 0, 18, packet).expect("device descriptor");
        let first = self.descriptor(2, 0, 9, packet).expect("configuration descriptor");
        let whole = self.descriptor(2, 0, u16::from_le_bytes([first[2], first[3]]), packet).expect("whole configuration");
        assert_eq!(whole.len(), usize::from(first[2]));
        self.control_out([0, 9, whole[5], 0, 0, 0, 0, 0]).expect("configuration");
        (device, whole)
    }
    fn string(&mut self, index: u8, packet: usize) -> String {
        let data = self.control_in([0x80, 6, index, 3, 9, 4, 255, 0], packet).expect("string");
        let letters: Vec<u16> = data[2..usize::from(data[0])].chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&letters)
    }
    /// One report from interrupt endpoint 1.
    fn poll(&mut self, toggle: &mut bool) -> Option<Vec<u8>> {
        self.wr(HCTL, &[if *toggle { 0x20 } else { 0x10 }]);
        match self.transfer(0x01, 1) {
            0 => {
                *toggle = !*toggle;
                Some(self.receive())
            }
            NAK => None,
            other => panic!("result {other}"),
        }
    }
    #[allow(clippy::needless_pass_by_value)]
    fn set(&mut self, key: &str, value: Value) {
        self.bench.fabric.set("KB1", key, &value).expect("setting");
    }
}

#[test]
fn a_keyboard_is_enumerated_and_typed_on() {
    for low_speed in [false, true] {
        let mut host = host("UsbKeyboard", json!({ "low_speed": low_speed, "name": "Keychron" }));
        assert!(host.bench.fabric.set("KB1", "type", &json!("x")).is_err(), "nobody listens yet");
        let (device, configuration) = host.enumerate(low_speed);
        assert_eq!((device[0], device[1], device[8], device[9]), (18, 1, 0x09, 0x12));
        assert_eq!(host.string(device[15], usize::from(device[7])), "Keychron");
        // find the boot keyboard and its endpoint like hwtest.py
        let mut at = 0;
        let mut found = None;
        while at < configuration.len() {
            if configuration[at + 1] == 4 {
                assert_eq!(configuration[at + 5..at + 8], [3, 1, 1]);
            } else if configuration[at + 1] == 5 {
                found = Some(configuration[at + 2]);
            }
            at += usize::from(configuration[at]);
        }
        assert_eq!(found, Some(0x81));
        let report = host.control_in([0x81, 6, 0, 0x22, 0, 0, 63, 0], if low_speed { 8 } else { 64 }).expect("report descriptor");
        assert_eq!((report.len(), report[0], report[62]), (63, 5, 0xC0));
        host.control_out([0x21, 0x0B, 0, 0, 0, 0, 0, 0]).expect("boot protocol");
        host.control_out([0x21, 0x0A, 0, 0, 0, 0, 0, 0]).expect("idle");
        assert_eq!(host.bench.state("KB1")["protocol"], json!("boot"));

        host.set("type", json!("Hi!\n"));
        let mut toggle = false;
        let mut strokes = Vec::new();
        for _ in 0..60 {
            if let Some(report) = host.poll(&mut toggle) {
                assert_eq!(report.len(), 8);
                strokes.push((report[0], report[2]));
            }
            host.bench.wait(8 * MS);
        }
        // H, i, !, enter, each followed by an empty report
        assert_eq!(strokes, [(2, 11), (0, 0), (0, 12), (0, 0), (2, 30), (0, 0), (0, 40), (0, 0)]);
        // several keys at once
        host.set("keys", json!(["ctrl", "alt", "delete"]));
        assert_eq!(host.poll(&mut toggle), Some(vec![5, 0, 0x4C, 0, 0, 0, 0, 0]));
        assert_eq!(host.poll(&mut toggle), None, "nothing new: NAK");
        for code in ["usb-device-not-simulated", "limits", "conflict"] {
            assert!(!host.bench.found(code), "{:#?}", host.bench.fabric.findings());
        }
        assert_eq!(host.bench.state("U3")["timeouts"], json!(0));
    }
}

#[test]
fn leds_and_halts_and_nonsense() {
    let mut host = host("UsbKeyboard", json!({}));
    host.enumerate(false);
    // SET_REPORT with one byte of data: caps lock
    host.wr(SUDFIFO, &[0x21, 9, 0, 2, 0, 0, 1, 0]);
    assert_eq!(host.transfer(0x10, 1), 0);
    host.wr(HCTL, &[0x80]);
    host.wr(SNDFIFO, &[0x02]);
    host.wr(SNDBC, &[1]);
    assert_eq!((host.transfer(0x20, 5), host.transfer(0x80, 5)), (0, 0));
    assert_eq!(host.bench.state("KB1")["caps_lock"], json!(true));
    // an endpoint that was halted stalls until it is cleared
    host.control_out([2, 3, 0, 0, 0x81, 0, 0, 0]).expect("halt");
    assert_eq!(host.transfer(0x01, 1), STALL);
    host.control_out([2, 1, 0, 0, 0x81, 0, 0, 0]).expect("clear");
    assert_eq!(host.transfer(0x01, 1), NAK);
    // requests it does not have, addresses and endpoints nobody has
    assert_eq!(host.control_in([0x80, 6, 0, 9, 0, 0, 8, 0], 64), Err(STALL));
    assert_eq!(host.descriptor(1, 0, 18, 64).map(|data| data.len()), Ok(18), "a new SETUP ends the stall");
    host.wr(PERADDR, &[5]);
    assert_eq!(host.transfer(0x10, 1), TIMEOUT);
    host.wr(PERADDR, &[1]);
    assert_eq!(host.transfer(0x30, 1), 2, "bad request");
    // the wrong toggle: the data are thrown away
    host.set("keys", json!(["a"]));
    host.wr(HCTL, &[0x20]);
    assert_eq!((host.transfer(0x01, 1), host.rd(HIRQ) & 4), (6, 0));
}

#[test]
fn plugging_in_and_out() {
    let mut host = host("UsbKeyboard", json!({}));
    host.set("connected", json!(false));
    host.reset();
    host.wr(CPUCTL, &[1]);
    host.wr(HIEN, &[0x20]);
    assert_eq!(host.detect(), 0);
    assert_ne!(host.bench.level("INT"), Level::Low);
    host.set("connected", json!(true));
    host.bench.wait(20 * US);
    assert_ne!(host.bench.level("INT"), Level::Low, "25 us of a steady bus");
    host.bench.wait(20 * US);
    assert_eq!((host.bench.level("INT"), host.rd(HIRQ) & 0x20, host.rd(HRSL) >> 6), (Level::Low, 0x20, 2));
    host.wr(HIRQ, &[0x20]);
    assert_ne!(host.bench.level("INT"), Level::Low);
    // not one word before the bus reset
    host.wr(MODE, &[0xC9]);
    assert_eq!(host.transfer(0x10, 1), TIMEOUT);
    host.bus_reset(false);
    assert_eq!(host.rd(HIRQ) & 0x21, 1, "BUSEVENTIRQ, and the reset is no disconnection");
    assert!(host.descriptor(1, 0, 18, 64).is_ok());
    host.set("connected", json!(false));
    host.bench.wait(50 * US);
    assert_eq!((host.rd(HIRQ) & 0x20, host.rd(HRSL) >> 6), (0x20, 0));
    // the bus goes quiet: SUSDNIRQ after 3 ms
    host.wr(HIRQ, &[0xFF]);
    host.wr(MODE, &[0xC1]);
    host.bench.wait(2 * MS);
    assert_eq!(host.rd(HIRQ) & 0x10, 0);
    host.bench.wait(2 * MS);
    assert_eq!(host.rd(HIRQ) & 0x10, 0x10);
}

#[test]
fn wires_the_wrong_way_round() {
    let mut host = host_with("UsbKeyboard", json!({}), ["DM", "DP"]);
    host.reset();
    assert_eq!(host.detect(), 1, "looks like a low-speed device");
    host.bus_reset(true);
    assert_eq!(host.descriptor(1, 0, 8, 8), Err(TIMEOUT), "and never answers");
}

#[test]
fn a_mouse_moves() {
    let mut host = host("UsbMouse", json!({}));
    let (_, configuration) = host.enumerate(false);
    assert_eq!(configuration[14..17], [3, 1, 2]);
    host.set("move", json!([300, -5]));
    host.set("buttons", json!(1));
    let mut toggle = false;
    let mut way = [0i32; 2];
    while let Some(report) = host.poll(&mut toggle) {
        assert_eq!((report.len(), report[0]), (4, 1));
        way[0] += i32::from(report[1] as i8);
        way[1] += i32::from(report[2] as i8);
    }
    assert_eq!(way, [300, -5]);
    host.control_out([0x21, 0x0B, 0, 0, 0, 0, 0, 0]).expect("boot protocol");
    host.set("wheel", json!(1));
    assert_eq!(host.poll(&mut toggle).map(|report| report.len()), Some(3), "no wheel in the boot protocol");
}

/// Bulk-only transport over the chip.
struct Disk {
    host: Host,
    toggles: [bool; 2],
    tag: u8,
}
impl Disk {
    fn out(&mut self, data: &[u8]) {
        for piece in data.chunks(64) {
            self.host.wr(HCTL, &[if self.toggles[1] { 0x80 } else { 0x40 }]);
            self.host.wr(SNDFIFO, piece);
            self.host.wr(SNDBC, &[piece.len() as u8]);
            assert_eq!(self.host.transfer(0x22, 5), 0);
            self.toggles[1] = self.host.rd(HRSL) & 0x20 != 0;
        }
    }
    fn input(&mut self, length: usize) -> Vec<u8> {
        let mut data = Vec::new();
        self.host.wr(HCTL, &[if self.toggles[0] { 0x20 } else { 0x10 }]);
        while data.len() < length {
            assert_eq!(self.host.transfer(0x01, 5), 0);
            let piece = self.host.receive();
            data.extend(&piece);
            if piece.len() < 64 {
                break;
            }
        }
        self.toggles[0] = self.host.rd(HRSL) & 0x10 != 0;
        data
    }
    /// Data and status of a command.
    fn command(&mut self, command: &[u8], length: usize, out: Option<&[u8]>) -> (Vec<u8>, u8) {
        self.tag += 1;
        let mut wrapper = b"USBC".to_vec();
        wrapper.extend([self.tag, 0, 0, 0]);
        wrapper.extend((length as u32).to_le_bytes());
        wrapper.extend([if out.is_some() { 0 } else { 0x80 }, 0, command.len() as u8]);
        wrapper.extend(command);
        wrapper.resize(31, 0);
        self.out(&wrapper);
        let data = match out {
            Some(data) => {
                self.out(data);
                Vec::new()
            }
            None if length > 0 => self.input(length),
            None => Vec::new(),
        };
        let status = self.input(13);
        assert_eq!((&status[..4], status[4]), (&b"USBS"[..], self.tag));
        (data, status[12])
    }
}

#[test]
fn a_memory_stick_holds_files() {
    let folder = std::env::temp_dir().join(format!("boardsim-stick-{}", std::process::id()));
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::write(folder.join("NOTE.TXT"), "on the stick").expect("file");
    let mut host = host("UsbStick", json!({ "folder": folder.display().to_string(), "size_mb": 256 }));
    let (_, configuration) = host.enumerate(false);
    std::fs::remove_dir_all(&folder).expect("clean up");
    assert_eq!(configuration[14..17], [8, 6, 0x50]);
    let mut disk = Disk { host, toggles: [false; 2], tag: 0 };
    let (inquiry, status) = disk.command(&[0x12, 0, 0, 0, 36, 0], 36, None);
    assert_eq!((inquiry.len(), &inquiry[8..16], status), (36, &b"BoardSim"[..], 0));
    assert_eq!(disk.command(&[0; 6], 0, None).1, 0, "ready");
    let (capacity, _) = disk.command(&[0x25, 0, 0, 0, 0, 0, 0, 0, 0, 0], 8, None);
    assert_eq!(capacity, [0, 7, 0xFF, 0xFF, 0, 0, 2, 0], "256 MB in blocks of 512");
    let read = |block: u32, count: u8| {
        let [a, b, c, d] = block.to_be_bytes();
        [0x28, 0, a, b, c, d, 0, 0, count, 0]
    };
    let (mbr, _) = disk.command(&read(0, 1), 512, None);
    assert_eq!((mbr.len(), &mbr[510..]), (512, &[0x55, 0xAA][..]));
    // two blocks out and in again
    let pattern: Vec<u8> = (0..1024u32).map(|n| ((n * 13) >> 2) as u8).collect();
    let mut write = read(1000, 2);
    write[0] = 0x2A;
    assert_eq!(disk.command(&write, 1024, Some(&pattern)).1, 0);
    assert_eq!(disk.command(&read(1000, 2), 1024, None), (pattern, 0));
    // past the end: it fails, and says why
    assert_eq!(disk.command(&read(600_000, 1), 512, None).1, 1);
    let (sense, _) = disk.command(&[3, 0, 0, 0, 18, 0], 18, None);
    assert_eq!((sense[2], sense[12]), (5, 0x21));
    assert_eq!(disk.command(&[0xEE, 0, 0, 0, 0, 0], 0, None).1, 1, "unknown command");
}

#[test]
fn interrupts_as_edges_and_on_two_pins() {
    let mut host = host("UsbKeyboard", json!({}));
    host.reset();
    host.wr(PINCTL, &[0x10]); // falling edges
    host.wr(CPUCTL, &[0x01]);
    host.wr(MODE, &[0xC9]);
    host.wr(HIEN, &[0x40 | 0x20]);
    assert_eq!(host.bench.level("INT"), Level::High);
    host.bench.wait(MS / 2);
    assert_eq!((host.bench.level("INT"), host.rd(HIRQ) & 0x60), (Level::Low, 0x20), "the keyboard is there");
    host.bench.wait(MS);
    // a frame came as well. Clearing one of them makes a new edge for the other, 10.6 us later
    assert_eq!(host.rd(HIRQ) & 0x60, 0x60);
    host.bench.edges("INT", Level::Low);
    host.wr(HIRQ, &[0x20]);
    assert_eq!(host.bench.level("INT"), Level::High);
    host.bench.wait(11 * US);
    assert_eq!(host.bench.level("INT"), Level::Low);
    host.wr(HIRQ, &[0x40]);
    assert_eq!(host.bench.level("INT"), Level::High);
    // GPX: 1 ms frame markers
    host.wr(PINCTL, &[0x13]);
    host.wr(HIEN, &[0]);
    host.bench.edges("GPX", Level::High);
    host.bench.wait(10 * MS);
    assert_eq!(host.bench.edges("GPX", Level::High), 10);
}

/// Before FDUPSPI is set the chip answers on the line it hears: a master with one data line reads it there.
#[test]
fn half_duplex() {
    let mut host = host("UsbKeyboard", json!({}));
    let (sck, mosi, miso) = (host.bench.pin("SCK"), host.bench.pin("MOSI"), host.bench.pin("MISO"));
    let read = |host: &mut Host, input| {
        host.bench.drive("CS", 0.0);
        host.bench.fabric.spi_transfer(Some(sck), Some(mosi), Some(input), 18 << 3, 1_000_000, 0);
        let answer = host.bench.fabric.spi_transfer(Some(sck), Some(mosi), Some(input), 0, 1_000_000, 0);
        host.bench.drive("CS", 3.3);
        answer
    };
    assert_eq!(read(&mut host, mosi), 0x13);
    assert!(!host.bench.found("silent"));
    assert_ne!(read(&mut host, miso), 0x13);
    assert!(host.bench.found("silent"));
    host.wr(PINCTL, &[0x18]);
    assert_eq!(read(&mut host, miso), 0x13);
}

/// Programming guide, "Resets": what CHIPRES leaves alone, and what becoming a host clears.
#[test]
fn a_reset_leaves_what_the_spi_clock_runs() {
    let mut host = host("UsbKeyboard", json!({}));
    host.reset();
    host.wr(MODE, &[0xD9]);
    assert_eq!(host.rd(USBIRQ) & 1, 0, "OSCOKIRQ belongs to the peripheral");
    host.wr(IOPINS1, &[0x05]);
    host.wr(PERADDR, &[7]);
    host.wr(USBCTL, &[0x20]);
    assert_eq!((host.rd(MODE), host.rd(PERADDR)), (0xC0, 0), "only the pull-downs, HOST = 0");
    assert_eq!((host.rd(IOPINS1) & 0x0F, host.rd(PINCTL)), (0x05, 0x18));
}
