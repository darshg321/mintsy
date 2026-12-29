//! What goes into the connectors of a board: a USB socket takes the cable of a computer, a battery connector a battery, a card
//! socket a card, a VGA or HDMI socket a monitor, a connector behind a stepper driver a motor, a jack a supply. So a board without a
//! `board.toml` can be plugged in, and every other one has all its plugs.
mod inlet;

use crate::faults::PadRef;
use crate::harness::Plug;
use crate::identify::Known;
use crate::netlist::{Component, Pin};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Something that fits into a connector.
#[derive(Debug, Clone)]
pub struct Fit {
    /// "CABLE-J1"
    pub name: String,
    pub plug: Plug,
    /// Without it the board has no supply, so it is in from the start.
    pub supplies: bool,
}

/// Contact names of card sockets, and the contact of the card that each touches: "Physical Layer Simplified Specification"
/// table 3-1, with the names of the SPI mode.
const CARD: [(&str, &[&str]); 8] = [
    ("DAT2", &["DAT2", "D2"]),
    ("DAT3", &["DAT3", "D3", "CS", "CD/DAT3", "DAT3/CD"]),
    ("CMD", &["CMD", "DI", "MOSI"]),
    ("VDD", &["VDD", "VCC"]),
    ("CLK", &["CLK", "SCLK", "SCK"]),
    ("GND", &["VSS", "GND", "VSS1"]),
    ("DAT0", &["DAT0", "D0", "DO", "MISO"]),
    ("DAT1", &["DAT1", "D1"]),
];

/// One thing for each connector that has nothing yet.
pub fn fits(known: &Known, taken: &BTreeMap<String, Plug>) -> Vec<Fit> {
    let components = known.components;
    let is_taken = |component: &Component| {
        let ends = taken.values().flat_map(|plug| plug.wires.values().flatten());
        ends.filter_map(|end| PadRef::parse(end)).any(|pad| pad.part == component.reference)
    };
    let free = || components.iter().filter(|component| component.fitted && !is_taken(component));
    let coils = coils(known);
    let inlets = inlet::of(known, free());
    free()
        .filter_map(|component| {
            let found = usb(known, component)
                .or_else(|| card(component))
                .or_else(|| monitor(component))
                .or_else(|| digital_monitor(component))
                .or_else(|| motor(component, &coils))
                .or_else(|| battery(component))
                .or_else(|| inlets.get(&component.reference).cloned())
                .or_else(|| display(component))?;
            let (kind, plug, supplies) = found;
            let name = format!("{kind}-{}", component.reference);
            (!taken.contains_key(&name)).then_some(Fit { name, plug, supplies })
        })
        .collect()
}

/// The parts on the board that a plug sits at, the one with most of its contacts first.
pub fn sits_at(plug: &Plug, components: &[Component]) -> Vec<String> {
    let mut at: Vec<(usize, String)> = Vec::new();
    for pad in plug.wires.values().flatten().filter_map(|end| PadRef::parse(end)) {
        match at.iter_mut().find(|(_, part)| *part == pad.part) {
            Some((contacts, _)) => *contacts += 1,
            None if components.iter().any(|component| component.reference == pad.part) => at.push((1, pad.part)),
            None => {}
        }
    }
    at.sort_by_key(|(contacts, _)| std::cmp::Reverse(*contacts));
    at.into_iter().map(|(_, part)| part).collect()
}

type Found = (&'static str, Plug, bool);

fn plug(model: &str, value: &str, wires: impl IntoIterator<Item = (&'static str, Vec<String>)>) -> Plug {
    let wires = wires.into_iter().filter(|(_, ends)| !ends.is_empty()).map(|(role, ends)| (role.to_owned(), ends)).collect();
    Plug { model: model.into(), value: value.into(), params: Map::new(), wires }
}

fn usb(known: &Known, component: &Component) -> Option<Found> {
    let identified = known.identify(component);
    let part = identified.part.as_ref().filter(|part| part.model == "UsbConnector")?;
    let pads = |role: &str| -> Vec<String> {
        let pads = part.pins.iter().filter(|pin| pin.name == role && pin.net.is_some());
        pads.map(|pin| format!("{}.{}", part.reference, pin.number)).collect()
    };
    // a plug has one pair of data contacts, on the side called A
    let first = |role: &str| pads(role).into_iter().take(1).collect();
    let wires = [("VBUS", pads("VBUS")), ("GND", pads("GND")), ("DP", first("DP")), ("DM", first("DM")), ("CC", first("CC1"))];
    let net = |role: &str| part.pins.iter().find(|pin| pin.name == role).and_then(|pin| pin.net.as_deref());
    if is_host(component, known.components, ["CC1", "CC2"].map(net), net("GND")) {
        return Some(("KEYBOARD", plug("UsbKeyboard", "USB keyboard", wires), false));
    }
    let has_data = !pads("DP").is_empty() && !pads("DM").is_empty();
    let name = if has_data { "USB cable to a computer" } else { "USB cable, only its supply" };
    Some(("CABLE", plug("UsbHost", name, wires), true))
}

/// Whether devices go into a USB socket instead of a cable to a computer. Type-C specification 4.5.1.2.1: a port that takes power
/// pulls CC down, one that gives it pulls CC up. Older sockets for devices have a shape of their own, type A.
fn is_host(component: &Component, all: &[Component], cc: [Option<&str>; 2], ground: Option<&str>) -> bool {
    let (mut up, mut down) = (false, false);
    for part in all.iter().filter(|part| part.fitted && part.reference.starts_with('R')) {
        let [Pin { net: Some(a), .. }, Pin { net: Some(b), .. }] = &part.pins[..] else { continue };
        let is_cc = |net: &str| cc.contains(&Some(net));
        let far = if is_cc(a) {
            b
        } else if is_cc(b) {
            a
        } else {
            continue;
        };
        if Some(far.as_str()) == ground { down = true } else { up = true }
    }
    let shape =
        [&component.symbol, &component.footprint, &component.value].map(|text| text.to_uppercase().replace(['-', '_'], ""));
    let is_type_a = shape.iter().any(|text| text.contains("USBA") || text.contains("USB3A"));
    if up || down { up && !down } else { is_type_a }
}

fn card(component: &Component) -> Option<Found> {
    // names in the order of the table, because the switch contacts of some sockets are called D1 and D2
    let contact = |names: &[&str]| -> Vec<String> {
        let called = |name: &&str| component.pins.iter().find(|pin| pin.net.is_some() && pin.function.eq_ignore_ascii_case(name));
        names.iter().find_map(called).map(|pin| format!("{}.{}", component.reference, pin.number)).into_iter().collect()
    };
    let wires = CARD.map(|(role, names)| (role, contact(names)));
    let has = |wanted: &str| wires.iter().any(|(role, ends)| *role == wanted && !ends.is_empty());
    // a memory chip has the same names, but no contact is called CMD or DAT there
    let is_socket = component.pins.iter().any(|pin| pin.function.to_uppercase().contains("DAT")) && component.pins.len() <= 16;
    let reference = component.reference.to_uppercase();
    let is_connector = ["J", "CN", "CARD", "SD", "TF", "P", "X", "U"].iter().any(|start| reference.starts_with(start));
    let whole = ["CMD", "CLK", "VDD", "GND", "DAT0"].into_iter().all(has);
    (is_socket && is_connector && whole).then(|| ("CARD", plug("SdCard", "SD card", wires), false))
}

/// The contacts of a VGA socket have numbers only: VESA Display Data Channel standard, table "15 pin VGA connector".
const VGA: [(&str, &[&str]); 6] = [
    ("RED", &["1"]),
    ("GREEN", &["2"]),
    ("BLUE", &["3"]),
    ("HSYNC", &["13"]),
    ("VSYNC", &["14"]),
    ("GND", &["5", "6", "7", "8", "10"]),
];

fn monitor(component: &Component) -> Option<Found> {
    let says = [&component.symbol, &component.value, &component.footprint].iter().any(|text| text.to_uppercase().contains("VGA"));
    let wires = VGA.map(|(role, numbers)| {
        let pins = component.pins.iter().filter(|pin| pin.net.is_some() && numbers.contains(&pin.number.as_str()));
        (role, pins.map(|pin| format!("{}.{}", component.reference, pin.number)).collect::<Vec<_>>())
    });
    let is_socket = says && component.pins.len() >= 15 && component.pins.iter().any(|pin| pin.number == "15");
    let whole = wires.iter().filter(|(_, ends)| !ends.is_empty()).count() >= 4;
    (is_socket && whole).then(|| ("MONITOR", plug("VgaMonitor", "VGA monitor", wires), false))
}

/// The contacts of an HDMI socket by the names that drawings give them, and what the monitor calls them: HDMI 1.3a, table 4-1.
const HDMI: [(&str, &[&str]); 14] = [
    ("D2+", &["D2+", "D2P", "TMDS_D2+", "DATA2+"]),
    ("D2-", &["D2-", "D2N", "TMDS_D2-", "DATA2-"]),
    ("D1+", &["D1+", "D1P", "TMDS_D1+", "DATA1+"]),
    ("D1-", &["D1-", "D1N", "TMDS_D1-", "DATA1-"]),
    ("D0+", &["D0+", "D0P", "TMDS_D0+", "DATA0+"]),
    ("D0-", &["D0-", "D0N", "TMDS_D0-", "DATA0-"]),
    ("CK+", &["CK+", "CKP", "CLK+", "TMDS_CK+", "CLOCK+"]),
    ("CK-", &["CK-", "CKN", "CLK-", "TMDS_CK-", "CLOCK-"]),
    ("SDA", &["SDA"]),
    ("SCL", &["SCL"]),
    ("CEC", &["CEC"]),
    ("HPD", &["HPD", "HOTPLUG", "HOT_PLUG"]),
    ("+5V", &["+5V", "5V"]),
    ("GND", &["GND"]),
];

fn digital_monitor(component: &Component) -> Option<Found> {
    let contact = |names: &[&str]| -> Vec<String> {
        let pins = component.pins.iter().filter(|pin| pin.net.is_some());
        let pins = pins.filter(|pin| names.contains(&pin.function.to_uppercase().as_str()));
        pins.map(|pin| format!("{}.{}", component.reference, pin.number)).collect()
    };
    let wires = HDMI.map(|(role, names)| (role, contact(names)));
    // "19 contacts"; a chip with the same names has more, and supplies
    let is_socket = (19..=25).contains(&component.pins.len()) && !component.reference.to_uppercase().starts_with('U');
    let whole = wires[..8].iter().all(|(_, ends)| !ends.is_empty());
    (is_socket && whole).then(|| ("MONITOR", plug("HdmiMonitor", "HDMI monitor", wires), false))
}

/// The four pins of a small display board: a header with the two wires of an I2C bus, ground and a supply.
fn display(component: &Component) -> Option<Found> {
    let pins: Vec<&Pin> = component.pins.iter().filter(|pin| pin.net.is_some()).collect();
    let is_header =
        ["J", "P", "CN", "CON", "DISP", "OLED", "LCD"].contains(&component.reference.trim_end_matches(char::is_numeric));
    let contact = |names: &[&str]| -> Vec<String> {
        let says = |text: &str| {
            let text = text.to_uppercase();
            text.split(['/', '_', '-', '.', ' ']).any(|word| names.contains(&word.trim_end_matches(|c: char| c.is_ascii_digit())))
        };
        let called = |pin: &&&Pin| says(&pin.function) || says(pin.net.as_deref().unwrap_or_default());
        pins.iter().find(called).map(|pin| format!("{}.{}", component.reference, pin.number)).into_iter().collect()
    };
    let supply = |pin: &&&Pin| {
        let net = pin.net.as_deref().unwrap_or_default().trim_start_matches('/').to_uppercase();
        ["+3", "3V3", "3.3V", "+5V", "5V", "VCC", "VDD"].iter().any(|start| net.starts_with(start))
    };
    let supply = pins.iter().find(supply).map(|pin| format!("{}.{}", component.reference, pin.number)).into_iter().collect();
    let wires = [("VDD", supply), ("GND", contact(&["GND", "VSS"])), ("SCL", contact(&["SCL"])), ("SDA", contact(&["SDA"]))];
    let whole = wires.iter().all(|(_, ends): &(_, Vec<String>)| !ends.is_empty());
    // with more signals than these it is meant for something else, like a GPS module with a compass
    let net_at =
        |end: &String| pins.iter().find(|pin| end.ends_with(&format!(".{}", pin.number))).and_then(|pin| pin.net.clone());
    let nets: Vec<Option<String>> = wires.iter().flat_map(|(_, ends)| ends).map(net_at).collect();
    let only = pins.iter().all(|pin| nets.contains(&pin.net));
    (is_header && whole && only).then(|| ("DISPLAY", plug("oled-module", "OLED display, 128 x 64", wires), false))
}

/// Outputs of stepper drivers, and the ends of the coils that belong there.
const COILS: [(&str, &str); 4] = [("OA1", "A1"), ("OA2", "A2"), ("OB1", "B1"), ("OB2", "B2")];

/// The nets that lead to motors, also behind a bead or a filter coil: with the driver and the end of the coil.
fn coils<'a>(known: &Known<'a>) -> BTreeMap<&'a str, (&'a str, &'static str)> {
    let all = known.components;
    let mut coils = BTreeMap::new();
    for driver in all.iter().filter(|part| part.fitted && part.pins.len() >= 16) {
        let identified = known.identify(driver);
        let Some(part) = &identified.part else { continue };
        for (output, end) in COILS {
            let pads = part.pins.iter().filter(|pin| pin.name == output).map(|pin| &pin.number);
            let nets = pads.filter_map(|pad| driver.pins.iter().find(|pin| pin.number == *pad)?.net.as_deref());
            coils.extend(nets.map(|net| (net, (driver.reference.as_str(), end))));
        }
    }
    let in_line = |part: &&Component| part.fitted && ["L", "FB"].iter().any(|start| part.reference.starts_with(start));
    for part in all.iter().filter(in_line) {
        let [Pin { net: Some(a), .. }, Pin { net: Some(b), .. }] = &part.pins[..] else { continue };
        let ends = [a, b].map(|net| coils.get(net.as_str()).copied());
        match ends {
            [Some(known), None] => _ = coils.insert(b, known),
            [None, Some(known)] => _ = coils.insert(a, known),
            _ => {}
        }
    }
    coils
}

fn motor(component: &Component, coils: &BTreeMap<&str, (&str, &'static str)>) -> Option<Found> {
    if component.pins.len() > 12 {
        return None;
    }
    let on = |pin: &Pin| coils.get(pin.net.as_deref()?).map(|(driver, end)| (*driver, *end, pin.number.clone()));
    let ends: Vec<_> = component.pins.iter().filter_map(on).collect();
    let driver = ends.first()?.0;
    let wires = COILS.map(|(_, end)| {
        let pads = ends.iter().filter(|(of, at, _)| *of == driver && *at == end);
        (end, pads.map(|(.., pad)| format!("{}.{pad}", component.reference)).take(1).collect::<Vec<_>>())
    });
    let whole = wires.iter().all(|(_, pads)| !pads.is_empty());
    whole.then(|| ("MOTOR", plug("StepperMotor", "Stepper motor", wires), false))
}

/// Two contacts, one on ground and one on something that is called after a battery; or the drawing of a battery itself.
fn battery(component: &Component) -> Option<Found> {
    let symbol = component.symbol.to_lowercase();
    let is_holder = symbol.contains(":battery") || component.reference.starts_with("BT");
    let is_connector =
        symbol.contains("conn") || ["J", "CN", "P", "BAT"].iter().any(|start| component.reference.starts_with(start));
    let pins: Vec<&Pin> = component.pins.iter().filter(|pin| pin.net.is_some()).collect();
    if !(is_holder || is_connector) || !(2..=4).contains(&pins.len()) {
        return None;
    }
    let net = |pin: &Pin| pin.net.clone().unwrap_or_default();
    let is_ground = |pin: &&&Pin| ["GND", "VSS"].iter().any(|word| net(pin).to_uppercase().contains(word)) || pin.function == "-";
    let says = |text: &str| {
        let text = text.to_lowercase();
        ["bat", "lipo", "li-ion", "liion"].iter().any(|word| text.contains(word))
    };
    let named = is_holder || says(&component.value) || says(&component.footprint);
    let negative = pins.iter().find(is_ground)?;
    let is_plus = |pin: &&&Pin| net(pin) != net(negative) && (named || says(&net(pin)) || says(&pin.function));
    let positive = pins.iter().find(is_plus)?;
    let pad = |pin: &Pin| vec![format!("{}.{}", component.reference, pin.number)];
    let mut plug = plug("LiPo", "LiPo cell", [("POS", pad(positive)), ("NEG", pad(negative))]);
    plug.params.insert("capacity_mah".into(), Value::from(1000));
    Some(("BATTERY", plug, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use library::Library;

    fn look(components: &[Component], taken: &BTreeMap<String, Plug>) -> Vec<Fit> {
        fits(&Known::of(&Library::open(&[]).unwrap(), components), taken)
    }

    /// "J1 `Connector:Conn_01x02` 1:+=VBAT 2:-=GND"
    fn component(line: &str) -> Component {
        let mut words = line.split_whitespace();
        let (reference, symbol) = (words.next().unwrap().to_owned(), words.next().unwrap().to_owned());
        let pin = |word: &str| {
            let (pad, net) = word.split_once('=').unwrap();
            let (number, function) = pad.split_once(':').unwrap_or((pad, ""));
            Pin { number: number.into(), function: function.into(), net: (net != "-").then(|| net.into()), ..Pin::default() }
        };
        let pins = words.map(pin).collect();
        let value = symbol.rsplit(':').next().unwrap().to_owned();
        Component { reference, value, symbol, fitted: true, pins, ..Component::default() }
    }
    fn found(lines: &[&str]) -> Vec<(String, String, bool)> {
        let components: Vec<Component> = lines.iter().map(|line| component(line)).collect();
        let found = look(&components, &BTreeMap::new());
        found.into_iter().map(|fit| (fit.name, fit.plug.model, fit.supplies)).collect()
    }
    fn one(name: &str, model: &str, supplies: bool) -> Vec<(String, String, bool)> {
        vec![(name.into(), model.into(), supplies)]
    }

    const TYPE_C: &str =
        "J1 Connector:USB_C_Receptacle_USB2.0 A1:GND=GND A4:VBUS=VBUS A5:CC1=CC1 A6:D+=DP A7:D-=DM B5:CC2=CC2 B6:D+=DP";

    #[test]
    fn a_usb_socket_gets_what_its_resistors_ask_for() {
        assert_eq!(found(&[TYPE_C, "R1 Device:R 1=CC1 2=GND"]), one("CABLE-J1", "UsbHost", true));
        assert_eq!(found(&[TYPE_C, "R1 Device:R 1=VBUS 2=CC1"]), one("KEYBOARD-J1", "UsbKeyboard", false));
        // a socket without data contacts still brings the supply
        let supply = "J1 Connector:USB_C_Receptacle_PowerOnly_6P A9:VBUS=VBUS A12:GND=GND A5:CC1=CC1 B5:CC2=CC2 B9:VBUS=VBUS";
        assert_eq!(found(&[supply, "R1 Device:R 1=CC1 2=GND"]), one("CABLE-J1", "UsbHost", true));
        // forgotten resistors are a mistake for the simulation to find, not a reason to have no cable
        assert_eq!(found(&[TYPE_C]), one("CABLE-J1", "UsbHost", true));
        let old = "VBUS:VBUS=V D+:D+=P D-:D-=M GND:GND=GND";
        assert_eq!(found(&[&format!("J2 Connector:USB_A {old}")]), one("KEYBOARD-J2", "UsbKeyboard", false));
        assert_eq!(found(&[&format!("J2 Connector:USB_B_Micro {old}")]), one("CABLE-J2", "UsbHost", true));
    }

    #[test]
    fn only_battery_connectors_get_a_battery() {
        assert_eq!(found(&["J3 Connector:Conn_01x02 1=+BATT 2=GND"]), one("BATTERY-J3", "LiPo", true));
        assert_eq!(found(&["BT1 Device:Battery_Cell 1:+=/V 2:-=GND"]), one("BATTERY-BT1", "LiPo", true));
        assert_eq!(found(&["J3 Connector:Conn_01x02 1=+3V3 2=GND"]), []);
        assert_eq!(found(&["J3 Connector:Conn_01x02 1=/VBAT 2=/OUT"]), [], "no return for the current");
        assert_eq!(found(&["U3 Power:TP4056 1:BAT=/VBAT 2:GND=GND"]), [], "a charger is no connector");
    }

    #[test]
    fn a_supply_goes_into_a_jack_or_terminal_that_feeds_something() {
        let buck = "U1 Regulator_Linear:AMS1117-3.3 1:GND=GND 2:VO=+3V3 3:VI=/5V";
        let jack = "J1 Connector:Barrel_Jack_Switch 1=/5V 2=GND 3=GND";
        // a jack for a known voltage is there to be used
        assert_eq!(found(&[jack, buck]), one("SUPPLY-J1", "Supply", true));
        // its voltage comes from the name of the net, or from what the parts behind it take
        let volts = |lines: &[&str]| {
            let components: Vec<Component> = lines.iter().map(|line| component(line)).collect();
            let found = look(&components, &BTreeMap::new());
            found.first().map(|fit| (fit.plug.params["volts"].as_f64().unwrap(), fit.supplies))
        };
        assert_eq!(volts(&[jack, buck]), Some((5.0, true)));
        let nameless = |line: &str| line.replace("/5V", "Net-(J1-Pad1)");
        assert_eq!(volts(&[&nameless(jack), &nameless(buck)]), Some((12.0, false)));
        let fused = [&nameless(jack), "F1 Device:Fuse 1=Net-(J1-Pad1) 2=VIN", &buck.replace("/5V", "VIN")];
        assert_eq!(volts(&fused), Some((12.0, false)));
        let terminal = "J1 Connector_Generic:Conn_01x02 1=+24V 2=GND";
        let buck = "U1 Regulator_Switching:TPS5430DDA 7:VIN=+24V 6:GND=GND 8:PH=/SW 4:VSENSE=/FB 5:ENA=- 1:BOOT=/B";
        assert_eq!(volts(&[terminal, buck]), Some((24.0, false)));
        // the output of a regulator, a net that feeds nothing, and a signal are no places for a supply
        let made = "U1 Regulator_Linear:AMS1117-3.3 1:GND=GND 2:VO=+3V3 3:VI=+5V";
        assert_eq!(found(&["J1 Connector_Generic:Conn_01x02 1=+3V3 2=GND", made]), []);
        assert_eq!(found(&["J1 Connector_Generic:Conn_01x02 1=+12V 2=GND"]), []);
        assert_eq!(found(&["J1 Connector_Generic:Conn_01x02 1=/TX 2=GND", made]), []);
        // behind a fuse the net has a name; two terminals with one contact each
        let fuse = "F1 Device:Fuse 1=Net-(J37-Pin_2) 2=+24V";
        let regulator = "U1 Regulator_Switching:TPS5430DDA 7:VIN=+24V 6:GND=GND 8:PH=/SW 4:VSENSE=/FB 5:ENA=- 1:BOOT=/B";
        assert_eq!(volts(&["J37 Connector_Generic:Conn_01x02 2=Net-(J37-Pin_2) 1=GND", fuse, regulator]), Some((24.0, false)));
        assert_eq!(
            volts(&["J5 Connector:Screw_Terminal_01x01 1=+24V", "J6 Connector:Screw_Terminal_01x01 1=GND", regulator]),
            Some((24.0, false))
        );
        // what a converter makes behind its inductor comes out there, and does not go in
        let converter = "U1 Regulator_Switching:TPS5430DDA 7:VIN=/VM 6:GND=GND 8:PH=/SW 4:VSENSE=/FB 5:ENA=- 1:BOOT=/B";
        let inductor = "L1 Device:L 1=/SW 2=+3V3";
        let user = "U2 Regulator_Linear:AMS1117-1.8 1:GND=GND 2:VO=+1V8 3:VI=+3V3";
        assert_eq!(found(&["J1 Connector_Generic:Conn_01x02 1=+3V3 2=GND", converter, inductor, user]), []);
        // a header with signals on a board that USB feeds through a diode is where something gets its supply
        let usb = "J2 Connector:USB_B_Micro 1:VBUS=VBUS 2:D-=/DM 3:D+=/DP 5:GND=GND";
        let diode = "D1 Device:D_Schottky 1:K=/5V 2:A=VBUS";
        let probe = "J7 Connector_Generic:Conn_01x03 1=/PROBE 2=/5V 3=GND";
        let regulator = "U1 Regulator_Linear:AMS1117-3.3 1:GND=GND 2:VO=+3V3 3:VI=/5V";
        assert_eq!(found(&[usb, diode, probe, regulator]), one("CABLE-J2", "UsbHost", true));
        // the other way round USB cannot feed it
        let away = "D1 Device:D_Schottky 1:K=VBUS 2:A=/5V";
        assert_eq!(found(&[usb, away, probe, regulator]).len(), 2);
        // one supply for a net: the jack, not the header of the fan beside it, whichever comes first
        let fan = "J0 Connector_Generic:Conn_01x04 1=GND 2=/5V 3=/TACH 4=/PWM";
        let buck = "U1 Regulator_Linear:AMS1117-3.3 1:GND=GND 2:VO=+3V3 3:VI=/5V";
        assert_eq!(found(&[fan, jack, buck]), one("SUPPLY-J1", "Supply", true));
        // a plug-in board gets its supply through a header, among its signals
        let header = "J4 Connector_Generic:Conn_01x06 1=/A0 2=/A1 3=+5V 4=/D0 5=GND 6=+3V3";
        assert_eq!(found(&[header, made]), one("SUPPLY-J4", "Supply", false));
    }

    #[test]
    fn a_header_with_an_i2c_bus_takes_a_display() {
        let header = "J3 Connector_Generic:Conn_01x04 1=GND 2=+3V3 3=/SCL 4=/I2C_SDA";
        assert_eq!(found(&[header]), one("DISPLAY-J3", "oled-module", false));
        assert_eq!(found(&[&header.replace("/SCL", "/TX")]), []);
        assert_eq!(found(&[&header.replace("J3", "U3")]), []);
        assert_eq!(found(&[&format!("{header} 5=/TX 6=/RX")]), [], "for a GPS module with a compass");
    }

    #[test]
    fn a_card_goes_into_its_socket() {
        let socket =
            "J5 Connector:Micro_SD_Card 1:DAT2=- 2:DAT3/CD=/CS 3:CMD=/DI 4:VDD=+3V3 5:CLK=/CK 6:VSS=GND 7:DAT0=/DO 8:DAT1=-";
        assert_eq!(found(&[socket]), one("CARD-J5", "SdCard", false));
        assert_eq!(found(&[&socket.replace("J5", "Card1")]), one("CARD-Card1", "SdCard", false));
        assert_eq!(found(&["U5 Memory:FLASH 1:CS=/CS 2:DO=/DO 4:VSS=GND 5:DI=/DI 6:CLK=/CK 8:VCC=+3V3"]), []);
    }

    #[test]
    fn a_monitor_goes_into_a_vga_socket() {
        let pins: Vec<String> =
            (1..=15).map(|n| format!("{n}={}", if (5..=10).contains(&n) { "GND".into() } else { format!("/N{n}") })).collect();
        let socket = format!("X1 lib:VGA-002 {}", pins.join(" "));
        assert_eq!(found(&[&socket]), one("MONITOR-X1", "VgaMonitor", false));
        assert_eq!(found(&[&socket.replace("VGA-002", "Conn_01x15")]), []);
        assert_eq!(found(&["U1 lib:VGA-DAC 1=/A 2=/B 3=/C 13=/D 5=GND"]), []);
    }

    #[test]
    fn a_monitor_goes_into_an_hdmi_socket() {
        let names = "D2+ D2S D2- D1+ D1S D1- D0+ D0S D0- CK+ CKS CK- CEC UTILITY SCL SDA GND +5V HPD SH".split(' ');
        let pins: Vec<String> = names.enumerate().map(|(n, name)| format!("{}:{name}=/N{n}", n + 1)).collect();
        let socket = format!("J2 Connector:HDMI_A {}", pins.join(" "));
        assert_eq!(found(&[&socket]), one("MONITOR-J2", "HdmiMonitor", false));
        assert_eq!(found(&[&socket.replace("J2 ", "U2 ")]), [], "a chip");
    }

    #[test]
    fn a_motor_goes_where_a_stepper_driver_leads() {
        let pins = "1:OB2=/B2 21:OA2=/A2 24:OA1=/A1 26:OB1=/B1 28:VS=VM 3:GND=GND 15:VCC_IO=+3V3 16:STEP=/S 19:DIR=/D 2:ENN=/E \
                    4:CPO=- 5:CPI=- 6:VCP=- 23:BRA=GND 27:BRB=GND 14:PDN_UART=/U";
        let driver = format!("U4 Driver_Motor:TMC2209-LA {pins}");
        let beads = ["L1 Device:L_Ferrite 1=/A1 2=/X1", "R7 Device:R 1=/A2 2=GND"];
        let connector = "J4 Connector:Conn_01x04 1=/B2 2=/B1 3=/X1 4=/A2";
        assert_eq!(found(&[&driver, beads[0], beads[1], connector]), one("MOTOR-J4", "StepperMotor", false));
        assert_eq!(found(&[&driver, connector]), [], "one coil leads nowhere");
        assert_eq!(found(&[connector]), []);
    }

    #[test]
    fn what_is_taken_gets_nothing_more() {
        let components = [component(TYPE_C)];
        let own = plug("UsbHost", "", [("VBUS", vec!["J1.A4".to_owned()]), ("GND", vec!["GND".to_owned()])]);
        let taken = BTreeMap::from([("USB1".to_owned(), own.clone())]);
        assert!(look(&components, &taken).is_empty());
        assert_eq!(sits_at(&own, &components), ["J1"]);
    }
}
