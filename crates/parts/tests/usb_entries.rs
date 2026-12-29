//! Every USB converter in the library, in every package: powered as its figures say and plugged into a computer, it
//! carries characters both ways on every channel. This, with the tests of the models, is what `tested` stands for.
use board::{BoardSpec, Fabric, Level, Line, Ns, PartSpec, PinEvent, PinId, PinSpec, SerialByte};
use library::{Entry, Library, Package, Rule};
use serde_json::{Value, json};
use std::path::PathBuf;

const MS: Ns = 1_000_000;
const HOST: [(&str, &str); 4] = [("VBUS", "VBUS"), ("DP", "DP"), ("DM", "DM"), ("GND", "GND")];

struct Bench {
    fabric: Fabric,
    name: String,
}

fn part(reference: &str, model: &str, params: &Value, pins: &[(&str, &str)]) -> PartSpec {
    let pin = |(name, net): &(&str, &str)| PinSpec { number: (*name).into(), name: (*name).into(), net: Some((*net).into()) };
    let params = params.as_object().cloned().unwrap_or_default();
    PartSpec {
        reference: reference.into(),
        model: model.into(),
        params,
        pins: pins.iter().map(pin).collect(),
        ..PartSpec::default()
    }
}

impl Bench {
    /// The chip with each pad on a net named by its role, the supplies from the middle of their range.
    fn new(entry: &Entry, rule: &Rule, package: &Package) -> Self {
        let name = format!("{} in {}", entry.file, package.footprint[0]);
        let pins = package.pads.iter().map(|(number, role)| PinSpec {
            number: number.clone(),
            name: role.clone(),
            net: (role != "NC").then(|| role.clone()),
        });
        let mut parts = vec![PartSpec {
            reference: "U1".into(),
            model: rule.model.clone(),
            params: rule.params.clone(),
            pins: pins.collect(),
            ..PartSpec::default()
        }];
        let mut host = part("PC1", "UsbHost", &json!({}), &HOST);
        host.external = true;
        parts.push(host);
        if let Some(hz) = rule.params.get("crystal_hz").filter(|hz| hz.as_f64() != Some(0.0)) {
            parts.push(part("X1", "Crystal", &json!({ "hz": hz }), &[("OSC1", "OSCI"), ("OSC2", "OSCO")]));
        }
        if let Some(ohms) = rule.params.get("reference_ohms") {
            parts.push(part("R1", "Resistor", &json!({ "ohms": ohms }), &[("1", "REF"), ("2", "GND")]));
        }
        let mut nets: Vec<String> = parts.iter().flat_map(|p| &p.pins).filter_map(|p| p.net.clone()).collect();
        nets.sort();
        nets.dedup();
        let probes: Vec<(&str, &str)> = nets.iter().map(|net| (net.as_str(), net.as_str())).collect();
        parts.push(part("MCU", "Mcu", &json!({}), &probes));
        let mut spec = BoardSpec { name: "bench".into(), processors: vec!["MCU".into()], nets, parts, faults: vec![] };
        board::needs::fit(&mut spec);
        let mut bench = Self { fabric: Fabric::new(&spec, linked::model).expect("board builds"), name };
        bench.drive("GND", 0.0, 0.05);
        let own_regulator = |rail: &str| match rail {
            "VREGOUT" => true,
            "VCORE" => rule.params.contains_key("regulator_volts"),
            _ => false,
        };
        // a core that is fed by the regulator is wired to it on the board
        if bench.pin("VCORE").is_some() {
            bench.drive("VCORE", 1.8, 0.2);
        }
        for (rail, range) in rule.params["rails"].as_object().expect("rails") {
            let low = range[0].as_f64().unwrap_or(0.0);
            let high = range[1].as_f64().unwrap_or(0.0);
            // 3.3 V where that is allowed, else the middle
            let volts = if (low..=high).contains(&3.3) && rail != "VREGIN" { 3.3 } else { f64::midpoint(low, high) };
            // not every package has a pad for every supply
            if !own_regulator(rail) && bench.pin(rail).is_some() {
                bench.drive(rail, volts, 0.05);
            }
        }
        if bench.pin("VREGIN").is_some() && rule.params["rails"].get("VREGIN").is_none() {
            let range = &rule.params["regulator_input"];
            bench.drive("VREGIN", range[1].as_f64().unwrap_or(5.0) - 0.2, 0.05);
        }
        bench
    }
    fn pin(&self, net: &str) -> Option<PinId> {
        self.fabric.pin_of(self.fabric.processors()[0], net)
    }
    fn drive(&mut self, net: &str, volts: f64, ohms: f64) {
        let pin = self.pin(net).unwrap_or_else(|| panic!("{}: no pad {net}", self.name));
        self.fabric.drive(pin, volts, ohms);
    }
    fn wait(&mut self, time: Ns) {
        self.fabric.advance_to(self.fabric.now() + time);
    }
    fn heard(&mut self, net: &str) -> Vec<(u8, u32)> {
        let wire = self.pin(net);
        let events = self.fabric.take_events(self.fabric.processors()[0]);
        let bytes = events.iter().filter_map(|event| match event {
            PinEvent::Serial { pin, byte, .. } if Some(*pin) == wire => Some((byte.value, byte.baud)),
            _ => None,
        });
        bytes.collect()
    }
    fn say(&mut self, net: &str, text: &[u8]) {
        self.drive(net, 3.3, 30.0);
        let wire = self.pin(net).expect("pad");
        for byte in text {
            self.fabric.send_serial(wire, SerialByte::new(*byte, 115_200));
            self.wait(87_000);
        }
    }
    fn quiet(&self) {
        let found = self.fabric.findings();
        assert!(found.iter().all(|f| f.kind.name() == "library"), "{}: {found:#?}", self.name);
    }
}

fn each(library: &Library, model: &str, test: impl Fn(&str, &Rule, Bench)) -> usize {
    let mut count = 0;
    for (entry, rule) in library.rules().filter(|(_, rule)| rule.model == model) {
        for package in &rule.package {
            test(&entry.id, rule, Bench::new(entry, rule, package));
            count += 1;
        }
    }
    count
}

#[test]
fn bridges_with_a_serial_port() {
    linked::register();
    let library = Library::built_in().expect("library");
    let count = each(library, "UsbSerial", |_, _, mut bench| {
        bench.wait(200 * MS);
        let name = bench.name.clone();
        let line = Line { baud: 115_200, dtr: true, rts: false };
        let ready = bench.fabric.serial("U1", 0, |port| {
            port.configure(line);
            port.send(b"to the board");
            (port.ready(), port.name())
        });
        assert_eq!(ready, Some((true, "U1 channel A".into())), "{name}: {}", bench.fabric.describe()["parts"]["U1"]);
        bench.wait(2 * MS);
        let text: Vec<u8> = bench.heard("TXD_A").iter().map(|(value, _)| *value).collect();
        assert_eq!(text, b"to the board", "{name}");
        if let Some(pin) = bench.pin("DTR_A") {
            assert_eq!(bench.fabric.level(pin), Level::Low, "{name}: DTR# is low when it is set");
        }
        bench.say("RXD_A", b"to the computer");
        assert_eq!(bench.fabric.serial("U1", 0, |port| port.take()), Some(b"to the computer".to_vec()), "{name}");
        bench.quiet();
    });
    assert!(count >= 9, "{count}");
}

fn converter(id: &str, rule: &Rule, mut bench: Bench) {
    let name = bench.name.clone();
    bench.wait(200 * MS);
    // a chip without a crystal must not wait for one
    assert_eq!(bench.fabric.usb("U1", |chip| chip.attached()), Some(true), "{name}");
    let id_words = |device: &[u8]| [8, 10, 12].map(|at| u64::from(u16::from_le_bytes([device[at], device[at + 1]])));
    let device = match bench.fabric.usb("U1", |chip| chip.control([0x80, 6, 0, 1, 0, 0, 18, 0], &[])) {
        Some(board::Control::Done(device)) => device,
        other => panic!("{name}: {other:?}"),
    };
    let product = match id {
        "ft232r" => [0x0403, 0x6001, 0x0600],
        // DS_FT231X, table 8.1; the release is not in it, drivers know the chip by it
        "ft231x" => [0x0403, 0x6015, 0x1000],
        "ft2232h" => [0x0403, 0x6010, 0x0700],
        "ft4232h" => [0x0403, 0x6011, 0x0800],
        "ft232h" => [0x0403, 0x6014, 0x0900],
        _ => panic!("{name}: which device is this?"),
    };
    assert_eq!(id_words(&device), product, "{name}");
    let order = |bench: &mut Bench, setup: [u8; 8]| {
        assert_eq!(bench.fabric.usb("U1", |chip| chip.control(setup, &[])), Some(board::Control::Done(vec![])), "{setup:02x?}");
    };
    order(&mut bench, [0, 9, 1, 0, 0, 0, 0, 0]);
    let buses = rule.params["buses"].as_array().expect("buses");
    for (channel, bus) in (1..).zip(buses) {
        let pad = |bit: u8| format!("{}{bit}", bus[0].as_str().unwrap_or_default());
        // 3 MHz / 26 = 115385 baud on all of them. Chips with one channel at full speed take the index as it is.
        order(&mut bench, [0x40, 3, 26, 0, if ["ft232r", "ft231x"].contains(&id) { 0 } else { channel }, 0, 0, 0]);
        bench.heard("");
        bench.fabric.usb("U1", |chip| chip.bulk_out(2 * channel, b"out"));
        bench.wait(MS);
        assert_eq!(bench.heard(&pad(0)), [(b'o', 115_385), (b'u', 115_385), (b't', 115_385)], "{name} {channel}");
        bench.say(&pad(1), b"in");
        let mut data = Vec::new();
        for _ in 0..400 {
            let packet = bench.fabric.usb("U1", |chip| chip.bulk_in(0x7F + 2 * channel, 512)).flatten();
            data.extend(packet.unwrap_or_default().into_iter().skip(2));
            bench.wait(MS / 8);
        }
        assert_eq!(data, b"in", "{name} {channel}");
        // the MPSSE answers an unknown command on the channels that have it
        order(&mut bench, [0x40, 0x0B, 0, 2, channel, 0, 0, 0]);
        let has_one = u64::from(channel) <= rule.params["mpsse_channels"].as_u64().unwrap_or(0);
        if has_one {
            bench.fabric.usb("U1", |chip| chip.bulk_out(2 * channel, &[0xAA, 0x87]));
            bench.wait(MS);
            let answer = bench.fabric.usb("U1", |chip| chip.bulk_in(0x7F + 2 * channel, 512)).flatten();
            assert_eq!(answer.map(|packet| packet[2..].to_vec()), Some(vec![0xFA, 0xAA]), "{name} {channel}");
        }
        let refused = bench.fabric.findings().iter().any(|f| f.kind.name() == "library");
        assert_eq!(refused, u64::from(channel) > rule.params["mpsse_channels"].as_u64().unwrap_or(0), "{name} {channel}");
    }
}

#[test]
fn converters_with_a_real_usb_side() {
    linked::register();
    assert!(each(Library::built_in().expect("library"), "Ftdi", converter) >= 3);
}

/// A user's own entry for a chip that is not built in.
#[test]
fn an_ft232h_from_a_users_folder() {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/library");
    linked::register();
    let library = Library::open(&[library::Shelf { folder, user: true, index: false }]).expect("library");
    let count = each(&library, "Ftdi", |id, rule, bench| {
        if id == "ft232h" {
            converter(id, rule, bench);
        }
    });
    assert!(count > 3 && library.entry("ft232h").is_some());
}

/// Signal pins at 1.8 V, for a processor that needs that, do not keep the chip from showing itself to the computer.
#[test]
fn a_low_io_supply() {
    linked::register();
    let library = Library::built_in().expect("library");
    let entry = library.entry("ch343").expect("entry");
    let (_, rule) = library.rules().find(|(entry, _)| entry.id == "ch343").expect("rule");
    let mut bench = Bench::new(entry, rule, &rule.package[0]);
    bench.drive("VCC", 0.0, 0.05);
    bench.drive("VCCIO", 1.8, 0.05);
    bench.drive("VCC", 3.3, 0.05);
    bench.wait(200 * MS);
    assert_eq!(bench.fabric.serial("U1", 0, |port| port.ready()), Some(true));
    let high = bench.pin("TXD_A").and_then(|pin| bench.fabric.volts(pin));
    assert!(high.is_some_and(|volts| (1.7..1.81).contains(&volts)), "{high:?}");
}
