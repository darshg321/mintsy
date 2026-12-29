use super::*;
use crate::harness::Plug;
use crate::netlist::{Component, Pin};
use board::PinSpec;

mod generic;
mod polarity;

type Pads<'a> = &'a [(&'a str, &'a str, &'a str)];

/// Pads are (number, symbol pin name, net); "-" is unconnected.
fn part(reference: &str, value: &str, symbol: &str, footprint: &str, pads: Pads) -> Component {
    let pin = |(number, function, net): &(&str, &str, &str)| Pin {
        number: (*number).into(),
        function: (*function).into(),
        kind: String::new(),
        net: (*net != "-").then(|| (*net).to_owned()),
        unit: 0,
    };
    Component {
        reference: reference.into(),
        value: value.into(),
        symbol: symbol.into(),
        footprint: footprint.into(),
        fitted: true,
        pins: pads.iter().map(pin).collect(),
        ..Component::default()
    }
}

fn netlist(components: Vec<Component>) -> Netlist {
    let mut nets: Vec<String> = components.iter().flat_map(|c| &c.pins).filter_map(|pin| pin.net.clone()).collect();
    nets.sort();
    nets.dedup();
    Netlist { nets, components, notes: vec![] }
}

const FLASH: Pads = &[
    ("1", "~{CS}", "/CS"),
    ("2", "DO/IO1", "/MISO"),
    ("3", "IO2", "-"),
    ("4", "GND", "GND"),
    ("5", "DI", "/MOSI"),
    ("6", "CLK", "/SCK"),
    ("7", "IO3", "-"),
    ("8", "VCC", "+3V3"),
];

fn plug(model: &str, wires: &[(&str, &[&str])]) -> Plug {
    let wires = wires.iter().map(|(role, ends)| ((*role).into(), ends.iter().map(|end| (*end).into()).collect()));
    Plug { model: model.into(), wires: wires.collect(), ..Plug::default() }
}

/// A supply with a divider, a flash chip, a header and an ESC cable, battery at the ESC.
fn demo() -> (Harness, Netlist) {
    let netlist = netlist(vec![
        part("J1", "", "Connector_Generic:Conn_01x02", "", &[("1", "Pin_1", "GND"), ("2", "Pin_2", "+BATT")]),
        part(
            "J2",
            "",
            "Connector_Generic:Conn_01x04",
            "",
            &[("1", "Pin_1", "GND"), ("2", "Pin_2", "/VSENSE"), ("3", "Pin_3", "/M1"), ("4", "Pin_4", "-")],
        ),
        part(
            "U1",
            "LP5912-3.3DRVR",
            "x:LP5912",
            "x:WSON-6_L2.0",
            &[("1", "OUT", "+3V3"), ("4", "EN", "+BATT"), ("5", "GND", "GND"), ("6", "IN", "+BATT"), ("7", "EP", "GND")],
        ),
        part("U2", "W25Q128JVSIQ", "Memory_Flash:W25Q128JVS", "Package_SO:SOIC-8_5.3x5.3mm", FLASH),
        part("C1", "100nF 6.3V", "Device:C", "", &[("1", "", "+BATT"), ("2", "", "GND")]),
        part("R1", "47k", "Device:R", "", &[("1", "", "/VSENSE"), ("2", "", "GND")]),
        part("R2", "2k2", "Device:R", "", &[("1", "", "/M1"), ("2", "", "+3V3")]),
    ]);
    let mut battery = plug("Battery", &[("POS", &["J1.2", "ESC1.VBAT"]), ("NEG", &["J1.1", "ESC1.GND"])]);
    battery.params.insert("volts".into(), 8.0.into());
    let esc = plug("Esc4in1", &[("GND", &["J2.1"]), ("VBAT", &["J2.2"]), ("M1", &["J2.3"])]);
    let plugs = [("BAT1".to_owned(), battery), ("ESC1".to_owned(), esc)].into();
    (Harness { plugs, ..Harness::default() }, netlist)
}

fn built(faults: &[&str]) -> Result<Built> {
    let (harness, netlist) = demo();
    let faults: Vec<String> = faults.iter().map(|fault| (*fault).to_owned()).collect();
    linked::register();
    build(Library::built_in().map_err(anyhow::Error::msg)?, &harness, netlist, BTreeMap::new(), &faults)
}

fn find<'a>(spec: &'a BoardSpec, reference: &str) -> &'a board::PartSpec {
    spec.parts.iter().find(|part| part.reference == reference).unwrap()
}

/// Net of the first pin with this role or pad number.
fn net(built: &Built, reference: &str, pin: &str) -> String {
    let part = find(&built.spec, reference);
    let pin = part.pins.iter().find(|p| p.name == pin || p.number == pin).unwrap();
    if let Some(net) = &pin.net {
        assert!(built.spec.nets.contains(net), "net {net} is not listed");
    }
    pin.net.clone().unwrap_or_else(|| "-".to_owned())
}

fn codes(built: &Built) -> Vec<&'static str> {
    built.checks.iter().map(|finding| finding.kind.name()).collect()
}

fn identified(component: &Component) -> Identified {
    linked::register();
    identify::identify(Library::built_in().unwrap(), component)
}

#[test]
fn identifies_chips_and_names_their_pins() {
    let built = built(&[]).unwrap();
    let flash = find(&built.spec, "U2");
    assert_eq!(flash.model, "W25Q128");
    let names: Vec<_> = flash.pins.iter().map(|pin| pin.name.as_str()).collect();
    assert_eq!(names, ["CS", "DO", "WP", "GND", "DI", "CLK", "HOLD", "VCC"]);
    let regulator = find(&built.spec, "U1");
    assert_eq!((regulator.model.as_str(), regulator.param_f64("volts", 0.0)), ("Ldo", 3.3));
    assert_eq!(regulator.param_f64("vin_max", 0.0), 6.5);
    assert_eq!(find(&built.spec, "R1").param_f64("ohms", 0.0), 47_000.0);
    assert_eq!(find(&built.spec, "C1").param_f64("volts_max", 0.0), 6.3);
}

#[test]
fn datasheet_beats_a_wrong_symbol() {
    let mut pads = FLASH.to_vec();
    pads[1].1 = "DI";
    pads[4].1 = "DO";
    let result = identified(&part("U2", "W25Q128JVSIQ", "x:W25Q128", "x:SOIC-8", &pads));
    let pins = result.part.unwrap().pins;
    assert_eq!((pins[1].name.as_str(), pins[4].name.as_str()), ("DO", "DI"));
    let [finding] = &result.findings[..] else { panic!("{:?}", result.findings) };
    let pads: Vec<&str> = finding.evidence.iter().map(|evidence| evidence.what.as_str()).collect();
    assert_eq!((finding.kind.name(), finding.severity, pads), ("library", Severity::Error, vec!["pad 2", "pad 5"]));
}

#[test]
fn says_what_it_does_not_simulate() {
    let two: Pads = &[("1", "", "A"), ("2", "", "B")];
    let cases = [
        (part("U1", "USB7252C", "x:USB7252C", "", two), Status::Unmodelled, "no model for USB7252C"),
        (part("U2", "ESP32-S3-WROOM-1", "x:y", "", two), Status::Unmodelled, "no pad could be matched to GND"),
        (part("U3", "W25Q128", "x:y", "", two), Status::Unmodelled, "no pad could be matched to VCC"),
        (part("R1", "0402WGF1002TCE", "Device:R", "", two), Status::Unmodelled, "not understood"),
        (part("R2", "DNP", "Device:R", "", two), Status::NotFitted, "do not populate"),
        (part("H1", "MountingHole", "Mechanical:MountingHole", "", &[]), Status::Mechanical, "no pads"),
        (part("L1", "10uH", "Device:L", "", two), Status::Assumed, "inductance is not simulated"),
        (part("Q1", "2N7002", "Transistor_FET:2N7002", "", two), Status::Unmodelled, "no model"),
    ];
    for (component, status, why) in cases {
        let coverage = identified(&component).coverage;
        assert_eq!(coverage.status, status, "{coverage:?}");
        assert!(coverage.why.contains(why), "{coverage:?}");
    }
}

#[test]
fn reads_crystals_and_mosfets() {
    let can: Pads = &[("1", "OSC1", "A"), ("2", "GND", "GND"), ("3", "OSC2", "B"), ("4", "GND", "GND")];
    let from_part_number = identified(&part("X1", "X322527MSB4SI", "x:X322527MSB4SI", "", can)).part.unwrap();
    assert_eq!((from_part_number.model.as_str(), from_part_number.param_f64("hz", 0.0)), ("Crystal", 27e6));
    let from_value = identified(&part("Y1", "12.000MHz", "Device:Crystal_GND24", "Crystal:Crystal_SMD_3225-4Pin", can));
    assert_eq!(from_value.part.unwrap().param_f64("hz", 0.0), 12e6);
    let unknown = identified(&part("Y2", "Crystal", "Device:Crystal_GND24", "Crystal:Crystal_SMD_3225-4Pin", can));
    assert_eq!(unknown.coverage.status, Status::Assumed);
    let bare: Pads = &[("1", "", "A"), ("2", "GND", "GND"), ("3", "", "B"), ("4", "GND", "GND")];
    let unnamed = identified(&part("Y3", "12MHz 50ppm 16-20pF", "Own:XTAL", "footprints:Crystal_4-SMD_2.5x2mm", bare));
    assert_eq!(unnamed.part.unwrap().param_f64("hz", 0.0), 12e6);
    // a powered oscillator is not a crystal
    let powered: Pads = &[("1", "EN", "A"), ("2", "GND", "GND"), ("3", "OUT", "B"), ("4", "VDD", "+3V3")];
    let oscillator = identified(&part("Y4", "8MHz", "Own:OSC", "Own:Crystal_3225", powered));
    let module = oscillator.part.unwrap();
    let roles: Vec<&str> = module.pins.iter().map(|pin| pin.name.as_str()).collect();
    assert_eq!((module.model.as_str(), module.param_f64("hz", 0.0)), ("Oscillator", 8e6));
    assert_eq!(roles, ["OE", "GND", "OUT", "VDD"]);
    let fet: Pads = &[("1", "G", "A"), ("2", "S", "B"), ("3", "D", "C")];
    let mut component = part("Q1", "2N7002", "Transistor_FET:2N7002", "", fet);
    component.description = "0.115A Id, 60V Vds, N-Channel MOSFET, SOT-23".into();
    assert_eq!(identified(&component).coverage.model, "NMosfet");
}

/// The usual way to lose a board: a symbol with the pins of another package.
#[test]
fn a_symbol_with_other_pins_than_the_datasheet_is_found() {
    let gds: Pads = &[("1", "G", "A"), ("2", "D", "B"), ("3", "S", "C")];
    let cbe: Pads = &[("1", "C", "A"), ("2", "B", "B"), ("3", "E", "C")];
    let sot = "Package_TO_SOT_SMD:SOT-23";
    for (value, symbol, pads) in
        [("2N7002", "Device:Q_NMOS_GDS", gds), ("AO3401A", "Device:Q_PMOS_GDS", gds), ("MMBT3904", "Own:NPN", cbe)]
    {
        let found = identified(&part("Q1", value, symbol, sot, pads));
        let evidence = || found.findings.iter().flat_map(|finding| &finding.evidence);
        assert!(evidence().any(|evidence| evidence.what == "pad 2"), "{value}: {:?}", found.findings);
    }
    // two pins: KiCad's footprints have the band at pad 1
    let (right, reversed): (Pads, Pads) = (&[("1", "K", "A"), ("2", "A", "B")], &[("1", "A", "A"), ("2", "K", "B")]);
    for (value, symbol, footprint) in [
        ("1N4148W", "Own:DIODE", "Diode_SMD:D_SOD-123"),
        ("SS34", "Own:DIODE", "Diode_SMD:D_SMA"),
        ("SMAJ12A", "Own:TVS", "Diode_SMD:D_SMA"),
        ("LED", "Own:LED", "LED_SMD:LED_0603_1608Metric"),
    ] {
        let findings = |pads| identified(&part("D1", value, symbol, footprint, pads)).findings;
        assert_eq!((findings(right).len(), findings(reversed).len()), (0, 1), "{value}: {:?}", findings(reversed));
    }
    let gsd: Pads = &[("1", "G", "A"), ("2", "S", "B"), ("3", "D", "C")];
    assert_eq!(identified(&part("Q1", "2N7002", "Device:Q_NMOS_GSD", sot, gsd)).findings, [] as [board::Finding; 0]);
}

#[test]
fn off_board_wires_join_nets() {
    let built = built(&[]).unwrap();
    // the battery feeds both the J1 pads and the ESC cable, so both board nets are one
    assert_eq!(net(&built, "BAT1", "POS"), net(&built, "J1", "2"));
    assert_eq!(net(&built, "ESC1", "VBAT"), net(&built, "J1", "2"));
    assert_eq!(net(&built, "R1", "1"), net(&built, "J1", "2"));
    assert_eq!(net(&built, "ESC1", "M1"), "/M1");
    assert_eq!(net(&built, "ESC1", "M2"), "-");
    assert_eq!(net(&built, "BAT1", "NEG"), "GND");
}

#[test]
fn faults_change_the_wiring() {
    let swapped = built(&["swap U2.2 U2.5"]).unwrap();
    assert_eq!((net(&swapped, "U2", "DO"), net(&swapped, "U2", "DI")), ("/MOSI".into(), "/MISO".into()));
    assert_eq!(swapped.spec.faults, ["swap U2.2 U2.5"]);

    assert_eq!(net(&built(&["cut U2.8"]).unwrap(), "U2", "VCC"), "-");

    // GND has more pins, so it keeps its name; later faults may still use the old one
    let shorted = built(&["short /SCK GND", "short SCK /CS"]).unwrap();
    assert_eq!((net(&shorted, "U2", "CLK"), net(&shorted, "U2", "CS")), ("GND".into(), "GND".into()));
    assert!(!shorted.spec.nets.iter().any(|net| net == "/SCK"));
    assert_eq!(shorted.merged_nets["/SCK"], "GND");

    assert_eq!(find(&built(&["value R1 10k"]).unwrap().spec, "R1").param_f64("ohms", 0.0), 10_000.0);
    assert!(!built(&["remove R1"]).unwrap().spec.parts.iter().any(|part| part.reference == "R1"));

    // J2.4 had no net: the soldered wire gives it one
    let moved = built(&["move ESC1.M1 J2.4"]).unwrap();
    assert_eq!(net(&moved, "ESC1", "M1"), "J2.4");
    assert_eq!(net(&moved, "J2", "4"), "J2.4");
}

#[test]
fn a_cut_connector_pad_also_loses_the_cable() {
    let built = built(&["cut J2.3"]).unwrap();
    assert_eq!(net(&built, "ESC1", "M1"), "J2.3");
    assert_eq!(net(&built, "R2", "1"), "/M1");
}

#[test]
fn a_cut_cable_wire_leaves_the_module_on_its_battery() {
    let built = built(&["cut ESC1.VBAT"]).unwrap();
    assert_eq!(net(&built, "ESC1", "VBAT"), "+BATT");
    assert_eq!(net(&built, "J2", "2"), "/VSENSE");
}

#[test]
fn unplugging_a_module_is_fine() {
    let built = built(&["remove ESC1"]).unwrap();
    assert_eq!(net(&built, "BAT1", "POS"), "+BATT");
    assert_eq!(net(&built, "J2", "2"), "/VSENSE");
}

#[test]
fn faults_on_unknown_things_are_explained() {
    for (fault, hint) in [
        ("cut U7.1", "there is no part U7"),
        ("cut U2.12", "it has pads 1, 2, 3, 4, 5, 6, 7, 8"),
        ("short /MISSO GND", "no net or pad called '/MISSO'"),
        ("short CK GND", "Similar: /SCK"),
        ("value R1 ten", "not understood"),
        ("remove U7", "no part U7"),
        ("move U2.1 J2.4", "not a plug-in module"),
        ("move ESC1.M9 J2.4", "it has VBAT, GND, M1"),
        ("move ESC1.M1 J2.9", "no pad 9"),
    ] {
        let error = format!("{:#}", built(&[fault]).unwrap_err());
        assert!(error.contains(hint) && error.contains(fault), "{fault}: {error}");
    }
}

#[test]
fn checks_find_static_mistakes() {
    let good = built(&[]).unwrap();
    // C1 is rated 6.3 V on an 8 V battery; the flash signals go nowhere in this little board
    assert!(good.checks.iter().any(|f| f.kind.name() == "limits" && f.message.contains("8.0 V")), "{:?}", good.checks);
    assert!(!codes(&good).contains(&"power"), "{:?}", good.checks);
    assert!(codes(&good).contains(&"signal"));
    assert!(codes(&good).contains(&"program"));

    let cut = built(&["cut U2.8"]).unwrap();
    assert!(cut.checks.iter().any(|f| f.kind.name() == "power" && f.is_about("U2")));

    let fight = built(&["short +3V3 J2.4", "move ESC1.CURR J2.4"]).unwrap();
    assert!(fight.checks.iter().any(|f| f.kind.name() == "conflict" && f.message.contains("ESC1.CURR and U1.OUT")));
}

#[test]
fn a_straight_cable_shorts_the_battery() {
    let short = built(&["move ESC1.VBAT J2.1", "move ESC1.GND J2.2"]).unwrap();
    let on_battery = |f: &&Finding| f.kind.name() == "power" && f.is_about("BAT1");
    assert!(short.checks.iter().find(on_battery).is_some_and(|f| f.message.contains("dead short")), "{:?}", short.checks);
}

#[test]
fn harness_overrides_win_over_the_library() {
    let (mut harness, netlist) = demo();
    let ten = |value: f64| Override { params: [("ohms".to_owned(), value.into())].into_iter().collect(), ..Override::default() };
    harness.overrides.insert("R1".into(), ten(10.0));
    harness.overrides.insert("R2".into(), ten(20.0));
    linked::register();
    let library = Library::built_in().unwrap();
    let faults = ["value R2 1k".to_owned()];
    let result = build(library, &harness, netlist.clone(), BTreeMap::new(), &faults).unwrap();
    assert_eq!(find(&result.spec, "R1").param_f64("ohms", 0.0), 10.0);
    assert_eq!(find(&result.spec, "R2").param_f64("ohms", 0.0), 1000.0, "a value fault beats the harness");
    harness.overrides.insert("R9".into(), ten(1.0));
    assert!(build(library, &harness, netlist, BTreeMap::new(), &[]).is_err());
}

/// The little board with these programs.
fn with_programs(chips: &[&str], firmware: Option<&str>, programs: &[&str]) -> Result<Built> {
    let (mut harness, netlist) = demo();
    let model = |model: &str| Override { model: Some(model.to_owned()), ..Override::default() };
    harness.overrides.extend(chips.iter().map(|chip| ((*chip).to_owned(), model("STM32"))));
    harness.firmware = firmware.map(PathBuf::from);
    let program =
        |chip: &&str| ((*chip).to_owned(), Program { processor: (*chip).into(), file: "own.bin".into(), ..Program::default() });
    harness.programs = programs.iter().map(program).collect();
    linked::register();
    build(Library::built_in().unwrap(), &harness, netlist, BTreeMap::new(), &[])
}

#[test]
fn programs_find_their_processors() {
    let runs = |built: &Built| -> Vec<(String, PathBuf)> {
        built.programs.iter().map(|p| (p.processor.clone(), p.file.clone())).collect()
    };
    let one = with_programs(&["U2"], Some("fw.hex"), &[]).unwrap();
    assert_eq!((&one.spec.processors[..], runs(&one)), (&["U2".to_owned()][..], vec![("U2".into(), "fw.hex".into())]));
    let two = with_programs(&["U1", "U2"], None, &["U1"]).unwrap();
    assert_eq!((two.spec.processors.len(), runs(&two)), (2, vec![("U1".into(), "own.bin".into())]));
    let error = with_programs(&["U1", "U2"], Some("fw.hex"), &[]).unwrap_err().to_string();
    assert!(error.contains("U1, U2") && error.contains("[program.U1]"), "{error}");
    assert!(with_programs(&["U2"], None, &["U9"]).unwrap_err().to_string().contains("no part U9"));

    let none = with_programs(&[], None, &["U2"]).unwrap();
    assert!(none.programs.is_empty() && codes(&none).contains(&"program"), "{:?}", none.checks);
}

/// A Raspberry Pi Pico on a carrier: its parts are on the board, reached under its name.
#[test]
fn a_module_brings_its_parts() {
    let pads: Pads =
        &[("1", "GPIO0", "/TX"), ("3", "GND", "GND"), ("39", "VSYS", "+BATT"), ("36", "3V3", "+3V3"), ("8", "GND", "/OTHER")];
    let netlist = netlist(vec![part("U5", "RaspberryPi_Pico", "MCU_Module:RaspberryPi_Pico", "", pads)]);
    let library = Library::built_in().unwrap();
    let build = |harness: &Harness, faults: &[&str]| {
        let faults: Vec<String> = faults.iter().map(|text| (*text).to_owned()).collect();
        super::build(library, harness, netlist.clone(), BTreeMap::new(), &faults)
    };
    let built = build(&Harness::default(), &[]).unwrap();
    assert_eq!(built.spec.processors, ["U5/U1"]);
    assert_eq!(net(&built, "U5/U1", "GPIO0"), "/TX");
    assert_eq!(net(&built, "U5/U2", "VIN"), "+BATT");
    // two pads called GND are one conductor in the module, and so are the nets that they are on
    assert_eq!(net(&built, "U5/U1", "GND"), net(&built, "U5", "GND"));
    assert!(!built.spec.nets.contains(&"/OTHER".to_owned()));
    // what does not leave the module has its name
    assert_eq!(net(&built, "U5/U1", "XIN"), "U5/XIN");
    assert_eq!(net(&built, "U5/D2", "A"), "U5/LED_A");
    let unknown: Vec<_> =
        built.coverage.iter().filter(|part| part.status == Status::Unmodelled).map(|part| &part.reference).collect();
    assert!(unknown.is_empty(), "{unknown:?}");
    // a pad that is not soldered cuts the board off, not the module; faults reach the inside too
    let cut = build(&Harness::default(), &["cut U5.1", "remove U5/D2"]).unwrap();
    assert_ne!(net(&cut, "U5/U1", "GPIO0"), "/TX");
    assert!(!cut.spec.parts.iter().any(|part| part.reference == "U5/D2"));
    // a cable goes into the socket on the module
    let wires = [("VBUS", "U5/J1.VBUS"), ("GND", "U5/J1.GND"), ("DP", "U5/J1.DP"), ("DM", "U5/J1.DM")];
    let wires = wires.map(|(role, end)| (role.to_owned(), vec![end.to_owned()])).into();
    let host = Plug { model: "UsbHost".into(), wires, ..Plug::default() };
    let harness = Harness { plugs: [("PC1".to_owned(), host)].into(), ..Harness::default() };
    let plugged = build(&harness, &[]).unwrap();
    assert_eq!(net(&plugged, "PC1", "VBUS"), "U5/VBUS");
}

/// Every module of the library: its parts are all known, but for those that its entry admits, and nothing is left without a wire.
#[test]
fn the_parts_of_all_modules_are_known() {
    let library = Library::built_in().unwrap();
    // those for any pair of transistors or row of switches are in `generic`
    let modules = library.heads().filter(|head| head.model == "Module" && !head.generic);
    let modules: Vec<_> = modules.map(|head| head.id.clone()).collect();
    assert!(modules.len() >= 4, "{modules:?}");
    for id in modules {
        let entry = library.entry(&id).unwrap_or_else(|| panic!("{id} has a mistake"));
        let pads: Vec<(String, String)> =
            entry.package[0].pads.iter().map(|(number, name)| (number.clone(), name.clone())).collect();
        let pads: Vec<(&str, &str, &str)> =
            pads.iter().map(|(number, name)| (number.as_str(), name.as_str(), name.as_str())).collect();
        let name = entry.matches[0].when[0].id[0].replace('*', "");
        let netlist = netlist(vec![part("U1", &name, "", "", &pads)]);
        let built = build(library, &Harness::default(), netlist, BTreeMap::new(), &[]).unwrap();
        let unknown: Vec<_> =
            built.coverage.iter().filter(|part| part.status == Status::Unmodelled).map(|part| part.value.as_str()).collect();
        let admitted: &[&str] = if entry.leaves_out.contains("the radio") { &["CYW43439KUBG"] } else { &[] };
        assert_eq!(unknown, admitted, "{id}");
        // a pair of transistors is a module as well
        assert_eq!(built.spec.processors.len(), usize::from(entry.category == "mcu"), "{id}");
        let problems: Vec<_> =
            built.checks.iter().filter(|finding| finding.severity == Severity::Error).map(|finding| &finding.message).collect();
        assert!(problems.is_empty(), "{id}: {problems:?}");
    }
}

/// Many people draw symbols of their own. What a part is still shows in its reference letter, its value and the names of its pins.
#[test]
fn parts_with_home_made_symbols_are_recognised() {
    let model = |component: &Component| {
        let part = identified(component).part.unwrap();
        let roles: Vec<String> = part.pins.iter().map(|pin| pin.name.clone()).collect();
        (part.model.clone(), roles.join(" "), part)
    };
    let five: Pads = &[("1", "IN", "/A"), ("2", "GND", "GND"), ("3", "EN", "/A"), ("4", "BYP", "/B"), ("5", "OUT", "/C")];
    for (value, volts) in [("3.3V", 3.3), ("1V2", 1.2)] {
        let (name, roles, part) = model(&part("U2", value, "own:VREG_5PIN", "own:SOT-23-5", five));
        assert_eq!((name.as_str(), roles.as_str(), part.param_f64("volts", 0.0)), ("Ldo", "IN GND EN NC OUT", volts));
    }
    // the same box without a voltage says nothing about what it does
    assert_eq!(model(&part("U2", "XYZ", "own:VREG_5PIN", "own:SOT-23-5", five)).0, "Unmodelled");

    let clock: Pads = &[("1", "GND", "GND"), ("2", "NC", "-"), ("3", "OE/~{ST}/NC", "-"), ("4", "VDD", "/A"), ("5", "OUT", "/B")];
    let (name, roles, module) = model(&part("U7", "12MHz", "own:oscillator_5", "own:SOT-23-5", clock));
    assert_eq!((name.as_str(), roles.as_str(), module.param_f64("hz", 0.0)), ("Oscillator", "GND NC OE VDD OUT", 12e6));

    let two: Pads = &[("A", "A", "/A"), ("C", "C", "/B")];
    assert_eq!(model(&part("D1", "GRN", "own:pkl_Led_Small", "own:D_0603", two)).0, "Led");
    let (name, roles, _) = model(&part("D2", "BAT", "own:pkl_Diode_Small", "own:D_SOD-523", two));
    assert_eq!((name.as_str(), roles.as_str()), ("Diode", "A K"));
}

#[test]
fn a_field_can_say_that_a_part_is_left_out() {
    let with = |name: &str, text: &str| {
        let mut resistor = part("R1", "10k", "Device:R", "", &[("1", "", "/A"), ("2", "", "/B")]);
        resistor.fields.insert(name.into(), text.into());
        identified(&resistor).part.is_none()
    };
    assert!(with("DNP", "YES") && with("DNP", "1"));
    assert!(!with("DNP", "NO") && !with("DNP", "") && !with("Source", "yes"));
}

/// The footprint of a socket may count its contacts from the other side; then the symbol does too, and both are right.
#[test]
fn an_older_usb_socket_is_wired_as_its_symbol_says() {
    let roles = |pads: Pads| {
        let found = identified(&part("J3", "", "own:Mini_USB", "own:USB_Mini-B_Lumberg", pads));
        assert!(found.findings.is_empty(), "{:?}", found.findings);
        let part = found.part.unwrap();
        (part.model.clone(), part.pins.iter().map(|pin| pin.name.clone()).collect::<Vec<_>>().join(" "))
    };
    let turned: Pads = &[("1", "GND", "G"), ("2", "ID", "-"), ("3", "D+", "/P"), ("4", "D-", "/M"), ("5", "VBUS", "/V")];
    assert_eq!(roles(turned), ("UsbConnector".into(), "GND ID DP DM VBUS".into()));
    // a board file alone has no names: then the numbers of the USB specification count
    let nameless: Pads = &[("1", "", "/V"), ("2", "", "/M"), ("3", "", "/P"), ("4", "", "-"), ("5", "", "G")];
    assert_eq!(roles(nameless), ("UsbConnector".into(), "VBUS DM DP ID GND".into()));
}

/// Only what the library knows to be a supply has to be connected for sure.
#[test]
fn a_supply_pin_by_its_symbol_alone_is_no_certain_mistake() {
    let severity = |component: Component| {
        let library = Library::built_in().unwrap();
        let built = build(library, &Harness::default(), netlist(vec![component]), BTreeMap::new(), &[]).unwrap();
        let about = |finding: &&Finding| finding.message.contains("supply pin");
        built.checks.iter().find(about).map(|finding| finding.severity)
    };
    linked::register();
    let mut unknown = part("U3", "XYZ", "own:XYZ", "", &[("1", "VCCD", "-"), ("2", "A", "/A")]);
    unknown.pins[0].kind = "power_in".into();
    assert_eq!(severity(unknown), Some(Severity::Warning));
    let mut pads = FLASH.to_vec();
    pads[7].2 = "-";
    assert_eq!(severity(part("U2", "W25Q128JVSIQ", "x:W25Q128", "x:SOIC-8", &pads)), Some(Severity::Error));
}

#[test]
fn a_second_name_of_a_pin_is_no_contradiction() {
    let names = "TXD DTR RTS VCCIO RXD RI GND NC DSR DCD CTS CBUS4 CBUS2 CBUS3 USBDP USBDM 3V3OUT GND RESET VCC GND CBUS1 CBUS0 NC AGND TEST OSCI OSCO";
    let numbers: Vec<String> = (1..=28).map(|n| n.to_string()).collect();
    let pads: Vec<(&str, &str, &str)> =
        numbers.iter().map(String::as_str).zip(names.split(' ')).map(|(n, name)| (n, name, "/N")).collect();
    // FT232R datasheet, table 3.1: pin 14 of the SSOP-28 is CBUS3, which is PWREN# as delivered (table 18)
    let found = identified(&part("IC1", "FT232RL", "own:FT232RL", "Package_SO:SSOP-28_5.3x10.2mm_P0.65mm", &pads));
    assert_eq!(found.part.unwrap().model, "Ftdi");
    assert!(found.findings.is_empty(), "{:?}", found.findings);
}

#[test]
fn an_led_has_the_colour_that_its_value_or_symbol_names() {
    let pads: Pads = &[("1", "K", "GND"), ("2", "A", "/A")];
    let color = |value: &str, symbol: &str| {
        let found = identified(&part("D4", value, symbol, "own:LED_0603", pads)).part.unwrap();
        assert_eq!(found.model, "Led", "{value} {symbol}");
        found.params.get("color").and_then(serde_json::Value::as_str).map(str::to_owned)
    };
    for (value, symbol, wanted) in [
        ("GRN", "own:pkl_Led_Small", "green"),
        ("green 0603", "Device:LED", "green"),
        ("LED", "own:LED_GREEN", "green"),
        ("BLU", "Device:LED", "blue"),
        ("LED_Yellow", "Device:LED", "yellow"),
        ("WHT", "Device:LED", "white"),
    ] {
        assert_eq!(color(value, symbol).as_deref(), Some(wanted), "{value} {symbol}");
    }
    assert_eq!(color("LED", "Device:LED"), None);
    assert_eq!(color("RED/GREEN", "Device:LED"), None, "it does not say which");
    assert_eq!(color("KT-0603REDUCED", "Device:LED"), None, "part of another word");
}

/// Y1 of an Arduino Nano. It oscillates between its outer pads; the one in the middle is ground.
#[test]
fn a_resonator_with_three_legs_is_a_crystal() {
    let pads: Pads = &[("1", "1", "/XTAL1"), ("2", "2", "GND"), ("3", "3", "/XTAL2")];
    let found = identified(&part("Y1", "16MHz", "own:Resonator", "own:CSTCE16M0V53", pads)).part.unwrap();
    let roles: Vec<&str> = found.pins.iter().map(|pin| pin.name.as_str()).collect();
    assert_eq!((found.model.as_str(), found.param_f64("hz", 0.0), roles), ("Crystal", 16e6, vec!["OSC1", "GND", "OSC2"]));
}

/// A module of the Bitaxe: its value is the name of the module, and a field says which one with how much memory.
#[test]
fn the_order_number_says_more_than_a_short_value() {
    let names = ["GND", "3V3", "EN", "IO4", "IO5", "IO6", "IO7", "IO15", "IO16", "IO17", "IO18", "IO8", "IO19", "IO20", "IO3"];
    let more =
        ["IO46", "IO9", "IO10", "IO11", "IO12", "IO13", "IO14", "IO21", "IO47", "IO48", "IO45", "IO0", "IO35", "IO36", "IO37"];
    let last = ["IO38", "IO39", "IO40", "IO41", "IO42", "RXD0", "TXD0", "IO2", "IO1", "GND", "GND"];
    let numbers: Vec<String> = (1..=41).map(|number| number.to_string()).collect();
    let pads: Vec<(&str, &str, &str)> = numbers
        .iter()
        .zip(names.iter().chain(&more).chain(&last))
        .map(|(number, name)| (number.as_str(), *name, *name))
        .collect();
    let name = "ESP32-S3-WROOM-1";
    let mut component = part("U4", name, "bitaxe:ESP32-S3-WROOM-1", "bitaxe:ESP32-S3-WROOM-1", &pads);
    let sizes = |component: &Component| {
        let params = identified(component).part.unwrap().params;
        ["flash_mb", "psram_mb"].map(|size| params[size].as_f64())
    };
    let plain = sizes(&component);
    component.fields.insert("PARTNO".into(), "ESP32-S3-WROOM-1-N16R8".into());
    assert_eq!(sizes(&component), [Some(16.0), Some(8.0)]);
    assert_ne!(plain, [Some(16.0), Some(8.0)]);
}

/// The value names the part. The symbol may be that of a relative with the same pins, also one that has an entry of its own.
#[test]
fn the_value_beats_the_name_of_the_symbol() {
    let pads: Pads = &[("1", "+", "/A"), ("2", "V-", "GND"), ("3", "-", "/B"), ("4", "", "/B"), ("5", "V+", "+5V")];
    let model = |value: &str, symbol: &str| {
        identified(&part("U1", value, symbol, "Package_TO_SOT_SMD:SOT-23-5", pads)).part.unwrap().model
    };
    assert_eq!(model("LMV321", "Amplifier:LMV331"), "OpAmp");
    assert_eq!(model("LMV331", "Amplifier:LMV321"), "Comparator");
    // a value that says nothing leaves it to the symbol
    assert_eq!(model("comparator", "Amplifier:LMV331"), "Comparator");
}

fn said(found: &Identified) -> Vec<(Severity, &str)> {
    found.findings.iter().map(|finding| (finding.severity, finding.message.as_str())).collect()
}

/// Many flash chips are drawn with the symbol of another size. What was ordered counts too, and a contradiction is said.
#[test]
fn value_and_order_number_beat_the_symbol() {
    let flash = |value: &str, fields: &[(&str, &str)]| {
        let mut component = part("U2", value, "Memory_Flash:W25Q128JVS", "x:SOIC-8", FLASH);
        component.fields = fields.iter().map(|(name, text)| ((*name).to_owned(), (*text).to_owned())).collect();
        identified(&component)
    };
    let small = flash("W25Q16JVUXIQ", &[]);
    assert_eq!(small.coverage.entry, "w25q16");
    assert_eq!(small.part.as_ref().unwrap().param_f64("capacity_kb", 0.0), 2048.0);
    let [(Severity::Info, text)] = said(&small)[..] else { panic!("{:?}", small.findings) };
    assert!(text.contains("W25Q16JVUXIQ") && text.contains("W25Q128JVS"), "{text}");
    // a value that names no part leaves it to the order number, and that to the symbol
    assert_eq!(flash("Flash", &[("MPN", "W25Q32JVSSIQ")]).coverage.entry, "w25q32");
    let plain = flash("Flash", &[]);
    assert_eq!((plain.coverage.entry.as_str(), said(&plain).len()), ("w25q128", 0));
    let same = flash("W25Q128JVSIQ", &[("MPN", "W25Q128JVSIQ TR"), ("Substitution", "W25Q64JVSSIQ")]);
    assert_eq!((same.coverage.entry.as_str(), said(&same).len()), ("w25q128", 0));
    let ordered = flash("W25Q128JVSIQ", &[("LCSC", "C179173"), ("MPN", "W25Q64JVSSIQ")]);
    assert!(matches!(said(&ordered)[..], [(Severity::Warning, _)]), "{:?}", ordered.findings);
    // an order number that says more than the value belongs to it
    let long = part("U1", "ESP32-S3-WROOM-1", "x:ESP32-S3-WROOM-1", "", &[("1", "GND", "GND"), ("2", "3V3", "+3V3")]);
    let long = Component { fields: BTreeMap::from([("MPN".to_owned(), "ESP32-S3-WROOM-1-N16R8".to_owned())]), ..long };
    let texts: Vec<&str> = identify::ids(&long).collect();
    assert_eq!(texts, ["ESP32-S3-WROOM-1-N16R8", "ESP32-S3-WROOM-1", "ESP32-S3-WROOM-1"]);
}

/// An 8-bit level shifter in a package of 3.5 x 5.5 mm: the pads of its relative with two DIR pins are others, and so are those of the
/// 2 x 4 mm package. TI SCES584 and SCES517, tables of pins.
#[test]
fn a_level_shifter_has_the_pins_of_its_own_package() {
    let names = "VCCA DIR A1 A2 A3 A4 A5 A6 A7 A8 GND GND GND B8 B7 B6 B5 B4 B3 B2 B1 ~{OE} VCCB VCCB GND";
    let pads: Vec<(String, &str)> = names.split(' ').enumerate().map(|(at, name)| ((at + 1).to_string(), name)).collect();
    let pads: Vec<(&str, &str, &str)> = pads.iter().map(|(number, name)| (number.as_str(), *name, *name)).collect();
    let footprint = "Own:DHVQFN24_L5.5-W3.5-P0.50-BL-EP";
    let found = identified(&part("U10", "74LVC8245", "Logic_LevelTranslator:SN74AVC8T245PW", footprint, &pads));
    let chip = found.part.as_ref().unwrap();
    let roles: Vec<&str> = chip.pins.iter().map(|pin| pin.name.as_str()).collect();
    assert_eq!((&roles[..4], &roles[20..24]), (&["VCCA", "DIR", "A1", "A2"][..], &["B1", "OE", "VCCB", "VCCB"][..]));
    // the family of the value: an AVC chip would not survive 5 V
    assert_eq!(chip.param_str("family", ""), "LVC1G");
    assert!(chip.params["supply"][1].as_f64().unwrap() >= 5.5, "{:?}", chip.params["supply"]);
    assert!(said(&found).is_empty() && found.coverage.status == Status::Assumed, "{found:?}");
    assert!(found.coverage.why.contains("does not know 74LVC8245: simulated as SN74AVC8T245PW"), "{:?}", found.coverage);
    // the one with two DIR pins, in its two packages
    let other = part("U1", "SN74AXC8T245", "x:SN74AXC8T245", "Package_DFN_QFN:Texas_RJW_UQFN-24", &pads);
    assert!(matches!(said(&identified(&other))[..], [(Severity::Error, _)]), "a symbol with the pins of the other package");
}

/// A footprint with a name of somebody's own: then the pins of the symbol tell which package it is.
#[test]
fn an_unknown_footprint_is_the_package_with_the_pins_of_the_symbol() {
    let names: Pads =
        &[("1", "VCCA", "A"), ("2", "GND", "B"), ("3", "A", "C"), ("4", "B", "D"), ("5", "DIR", "E"), ("6", "VCCB", "F")];
    let found = identified(&part("U1", "SN74LVC1T45", "x:SN74LVC1T45", "Own:HAND_SOLDERED", names));
    let roles: Vec<String> = found.part.as_ref().unwrap().pins.iter().map(|pin| pin.name.clone()).collect();
    assert_eq!((roles.join(" ").as_str(), said(&found)), ("VCCA GND A1 B1 DIR VCCB", vec![]));
    // a diode whose symbol names its two pins is no question
    let diode = identified(&part("D1", "1N4148W", "x:DIODE", "Own:TINY", &[("1", "K", "A"), ("2", "A", "B")])).coverage;
    assert_eq!((diode.status, diode.why.as_str()), (Status::Modelled, ""));
    // names that say something else: the only package with as many pads
    let others: Pads =
        &[("1", "C", "A"), ("2", "GND", "B"), ("3", "D", "C"), ("4", "Q", "D"), ("5", "VCC", "E"), ("6", "~{R}", "F")];
    let found = identified(&part("U2", "74LVC1G175", "74xGxx:74LVC1G175", "Own:HAND_SOLDERED", others)).part.unwrap();
    assert_eq!((found.pins[0].name.as_str(), found.pins[5].name.as_str()), ("1CLK", "1CLR"));
    // no package has these pins
    let mut wrong = names.to_vec();
    (wrong[0].1, wrong[1].1) = ("GND", "VCCA");
    let coverage = identified(&part("U1", "SN74LVC1T45", "x:SN74LVC1T45", "Own:HAND_SOLDERED", &wrong)).coverage;
    assert!(
        coverage.status == Status::Assumed && coverage.why.contains("no pinout for a footprint of this name"),
        "{coverage:?}"
    );
}

#[test]
fn a_frequency_that_somebody_sets_needs_no_remark() {
    let can: Pads = &[("1", "", "A"), ("2", "", "B")];
    let crystal = |value: &str| part("Y1", value, "Device:Crystal", "Crystal:Crystal_SMD_3225", can);
    assert_eq!(identified(&crystal("ABM3-12.000MHZ-D2Y-T")).part.unwrap().param_f64("hz", 0.0), 12e6);
    // "ECX-53B, part numbering guide: 200 = 20.000 MHz"
    assert_eq!(identified(&crystal("ECS-250-20-30B-AGL-TR")).part.unwrap().param_f64("hz", 0.0), 25e6);
    let mut unread = identified(&crystal("FNETHE025"));
    assert_eq!(unread.coverage.status, Status::Assumed);
    let change = Override { params: serde_json::from_str(r#"{"hz": 25e6}"#).unwrap(), ..Override::default() };
    override_part(&mut unread, &change, false).unwrap();
    assert_eq!((unread.coverage.status, unread.coverage.why.as_str()), (Status::Modelled, ""));
}

fn checked(components: Vec<Component>, plugs: BTreeMap<String, Plug>) -> Vec<(Severity, String)> {
    linked::register();
    let harness = Harness { plugs, ..Harness::default() };
    let built = build(Library::built_in().unwrap(), &harness, netlist(components), BTreeMap::new(), &[]).unwrap();
    built.checks.into_iter().map(|finding| (finding.severity, finding.message)).collect()
}

/// A board with a supply of its own takes only the data from USB. Without ground nothing would arrive.
#[test]
fn a_usb_cable_only_for_data_is_no_mistake() {
    let header = |pins: &[(&str, &str, &str)]| part("J9", "", "Connector_Generic:Conn_01x08", "", pins);
    let all = [("1", "", "GND"), ("2", "", "DP"), ("3", "", "DM"), ("4", "", "GND"), ("5", "", "DP"), ("6", "", "DM")];
    let whole = plug("UsbHost", &[("GND", &["J9.1"]), ("DP", &["J9.2"]), ("DM", &["J9.3"])]);
    let about = |plug: &Plug| {
        let found = checked(vec![header(&all)], BTreeMap::from([("CABLE-J9".to_owned(), plug.clone())]));
        found.into_iter().filter(|(severity, text)| *severity == Severity::Error && text.contains("CABLE-J9")).count()
    };
    let mut no_ground = whole.clone();
    no_ground.wires.remove("GND");
    assert_eq!((about(&whole), about(&no_ground)), (0, 1));
}

/// A number that the library does not know, drawn as something that it knows: another memory is another part, and so is a regulator for
/// another voltage. A diode or gate of another maker can stand in, and the report says so.
#[test]
fn a_symbol_does_not_make_an_unknown_part_into_a_known_one() {
    let memory = identified(&part("U5", "APS6404L-3SQN-SN", "Memory_Flash:W25Q32JVSS", "x:SOIC-8", FLASH)).coverage;
    assert!(memory.status == Status::Unmodelled && memory.why.contains("APS6404L-3SQN-SN"), "{memory:?}");
    let ldo: Pads = &[("1", "VIN", "+5V"), ("2", "GND", "GND"), ("3", "EN", "+5V"), ("4", "NC", "-"), ("5", "VOUT", "+3V3")];
    let regulator = |value: &str| identified(&part("U1", value, "Regulator_Linear:AP2127K-1.2", "x:SOT-23-5", ldo)).coverage;
    assert_ne!(regulator("CL9293A33L5M").entry, "ap2127");
    let same = regulator("CL9293A12L5M");
    assert!(same.entry == "ap2127" && same.status == Status::Assumed && same.why.contains("CL9293A12L5M"), "{same:?}");
}

/// Balls of a large package go by their numbers; a function can bear the number of another ball.
#[test]
fn a_function_called_like_a_ball_is_no_contradiction() {
    let pins = [("N7", "D3/IO3", "N7"), ("D3", "PT4B", "D3"), ("A1", "GND", "GND")];
    let roles = pins.map(|(pad, _, role)| PinSpec { number: pad.into(), name: role.into(), net: None });
    let drawn = pins.map(|(pad, name, _)| (pad, name));
    assert_eq!(pinout::contradictions(&drawn, &roles, &BTreeMap::new()), []);
}

/// Size, supply and ID of a memory follow its number: Winbond's 1.8 V versions and Micron's are other chips with other IDs.
#[test]
fn memories_are_taken_by_their_whole_number() {
    let entry = |value: &str| identified(&part("U2", value, "x:FLASH", "x:SOIC-8", FLASH)).coverage.entry;
    let sizes = [("W25Q16JVUXIQ", "w25q16"), ("W25Q32JVSSIQ", "w25q32"), ("W25Q64FVSSIG", "w25q64"), ("W25Q128", "w25q128")];
    for (value, wanted) in sizes {
        assert_eq!(entry(value), wanted, "{value}");
    }
    for value in ["W25Q16JWSNIQ", "W25Q32FWSSIG", "W25Q64DWSSIG", "W25Q128JWSIQ", "W25Q256JVEIQ", "MT29F1G01ABBFDWB"] {
        assert_eq!(entry(value), "", "{value}");
    }
    // the last letters say how it leaves the factory, also where only the order number has them
    let mut component = part("U2", "16 MB flash", "Memory_Flash:W25Q128JVS", "x:SOIC-8", FLASH);
    component.fields = BTreeMap::from([("MPN".to_owned(), "W25Q128JVSIM".to_owned())]);
    assert_eq!(identified(&component).part.unwrap().param_str("part_number", ""), "W25Q128JVSIM");
}

/// A gate in a package of 6 pads without leads has its supply at pad 6. Symbols leave out pad 5, which goes nowhere.
#[test]
fn a_gate_with_six_pads_has_its_supply_at_the_last() {
    let gate = |vcc: &str, footprint: &str| {
        let pads = [("1", "", "/A"), ("2", "", "/B"), ("3", "GND", "GND"), ("4", "", "/Y"), (vcc, "VCC", "+3V3")];
        let found = identified(&part("U7", "74LVC1G32", "74xGxx:74LVC1G32", footprint, &pads));
        found.part.unwrap().pins.iter().map(|pin| pin.name.clone()).collect::<Vec<_>>().join(" ")
    };
    assert_eq!(gate("6", "Own:USON-6_L1.5-W1.0-P0.50-BL"), "1A 1B GND 1Y VCC");
    assert_eq!(gate("5", "Package_TO_SOT_SMD:SOT-353_SC-70-5"), "1A 1B GND 1Y VCC");
    assert_eq!(gate("5", "Own:SMALL"), "1A 1B GND 1Y VCC");
}

/// The symbol of a jumper says how it is meant, the footprint how it is made: without copper between its pads it is open.
#[test]
fn a_solder_jumper_is_as_its_footprint() {
    let pads: Pads = &[("1", "A", "/A"), ("2", "B", "/B")];
    let closed = |symbol: &str, footprint: &str| {
        let jumper = identified(&part("JP1", symbol, &format!("Jumper:{symbol}"), &format!("Jumper:{footprint}"), pads));
        jumper.part.unwrap().params["closed"].as_bool().unwrap()
    };
    let [open, bridged] = ["Open", "Bridged"].map(|kind| format!("SolderJumper-2_P1.3mm_{kind}_RoundedPad1.0x1.5mm"));
    assert!(!closed("SolderJumper_2_Bridged", &open), "a Corne V4.1 has one that would join the outputs of two LEDs");
    assert!(!closed("SolderJumper_2_Open", &open));
    assert!(closed("SolderJumper_2_Bridged", &bridged));
    let three: Pads = &[("1", "A", "/A"), ("2", "C", "/C"), ("3", "B", "/B")];
    let footprint = "Jumper:SolderJumper-3_P1.3mm_Open_RoundedPad1.0x1.5mm";
    let selector = identified(&part("JP2", "SolderJumper_3_Bridged12", "Jumper:SolderJumper_3_Bridged12", footprint, three));
    assert_eq!(selector.part.unwrap().params["position"].as_f64(), Some(0.0));
}

/// A wire to a part that is left out on purpose is no mistake; one that somebody forgot is.
#[test]
fn a_wire_to_a_part_that_is_not_fitted_is_no_loose_end() {
    let buffer = |net: &'static str| {
        let pads = [("1", "", "-"), ("2", "", "/IN"), ("3", "GND", "GND"), ("4", "", net), ("5", "VCC", "+3V3")];
        part("U1", "74LVC1G34", "74xGxx:74LVC1G34", "Package_TO_SOT_SMD:SOT-23-5", &pads)
    };
    let mut led = part("D1", "LED", "Device:LED", "", &[("1", "K", "GND"), ("2", "A", "/LAMP")]);
    led.fitted = false;
    let ends = |parts: Vec<Component>| {
        checked(parts, BTreeMap::new())
            .into_iter()
            .filter(|(_, text)| text.contains("/LAMP") && text.contains("goes nowhere"))
            .count()
    };
    assert_eq!((ends(vec![buffer("/LAMP"), led]), ends(vec![buffer("/LAMP")])), (0, 1));
}

/// What the data sheet of the part in the symbol asks for says nothing about the part that is really there.
#[test]
fn a_stand_in_does_not_lend_what_it_needs() {
    let pads: Pads = &[("1", "GND", "GND"), ("2", "VO", "+3V3"), ("3", "VI", "+5V")];
    let footprint = "Package_TO_SOT_SMD:SOT-223-3_TabPin2";
    let needs = |value: &str| {
        let found = identified(&part("U1", value, "Regulator_Linear:AMS1117-3.3", footprint, pads));
        let chip = found.part.unwrap_or_else(|| panic!("{value}"));
        (chip.model.clone(), board::needs::Need::of(&chip).len())
    };
    assert_eq!(needs("AMS1117-3.3"), ("Ldo".to_owned(), 1));
    assert_eq!(needs("AP7361C"), ("Ldo".to_owned(), 0));
}
