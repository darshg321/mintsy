//! What a part is when nobody knows its name: a USB socket has pins or nets for D+ and D-, a button with four legs has two of them on
//! each side of its contact. It goes by what is drawn, so it holds for symbols and footprints that somebody made for himself.
use crate::netlist::{Component, Pin};
use crate::pinout::is_ground;
use board::{Finding, Kind, PartSpec, Severity, Story};
use std::collections::{BTreeMap, BTreeSet};

/// Pad number -> pin of the model.
pub type Roles = BTreeMap<String, String>;

/// The letters of references that chips and the parts beside a socket have.
const NO_SOCKET: [&str; 14] = ["U", "IC", "D", "Q", "L", "T", "FL", "TVS", "ESD", "M", "A", "MOD", "TR", "FB"];
/// Pins of a socket that have nothing to do here.
const IDLE: [&str; 8] = ["NC", "N.C.", "TX", "RX", "SSTX", "SSRX", "SBU", "DNU"];

/// Upper case, without the sheets a net is on, and without the marks for "active low".
fn plain(text: &str) -> String {
    let last = text.rsplit('/').find(|part| !part.is_empty()).unwrap_or(text);
    last.chars().filter(|c| !matches!(c, '~' | '{' | '}' | '#')).collect::<String>().trim().to_ascii_uppercase()
}
fn has_any(text: &str, names: &[&str]) -> bool {
    names.iter().any(|name| text.contains(name))
}

/// The contact of a USB socket that a name of a pin or a net means: "D+", "`USB_DP`", "`/USB/CONN_D_N`", "VBUS_IN".
fn usb_contact(name: &str) -> Option<&'static str> {
    let name = plain(name);
    let words: Vec<&str> = name.split(['_', ' ', '.', '(', ')', ':']).filter(|word| !word.is_empty()).collect();
    // DP1 and DP2 are the two sides of a type C socket
    let is_line = |word: &str, ends: &[&str]| {
        let word = word.strip_prefix("USB").filter(|rest| !rest.is_empty()).unwrap_or(word);
        let word = word.strip_prefix(['H', 'U']).filter(|rest| rest.starts_with('D')).unwrap_or(word);
        let short: String = word.chars().filter(|c| !c.is_ascii_digit()).collect();
        ends.contains(&short.as_str())
    };
    let split = |ends: [&str; 2]| words.windows(2).any(|pair| pair[0] == "D" && ends.contains(&pair[1]));
    match () {
        () if words.iter().any(|word| is_line(word, &["D+", "DP", "DPLUS", "DATA+", "DAT+"])) || split(["P", "+"]) => Some("DP"),
        () if words.iter().any(|word| is_line(word, &["D-", "DN", "DM", "DMINUS", "DATA-", "DAT-"])) || split(["N", "-"]) => {
            Some("DM")
        }
        () if words.iter().any(|word| word.starts_with("CC1")) => Some("CC1"),
        () if words.iter().any(|word| word.starts_with("CC2")) => Some("CC2"),
        () if is_ground(&name) => Some("GND"),
        () if has_any(&name, &["SHIELD", "SHELL", "CHASSIS"]) || matches!(&*name, "SH" | "EH" | "MP" | "MH") => Some("SHIELD"),
        () if has_any(&name, &["VBUS", "VUSB", "USBV"])
            || matches!(&*name, "VCC" | "5V" | "+5V" | "V+" | "USB5V" | "USB_5V" | "+5V_USB") =>
        {
            Some("VBUS")
        }
        () if matches!(&*name, "ID" | "USB_ID" | "OTG_ID" | "USBID") => Some("ID"),
        () => None,
    }
}
fn letters(component: &Component) -> String {
    component.reference.trim_end_matches(|c: char| c.is_ascii_digit()).to_ascii_uppercase()
}
fn is_named(pin: &Pin) -> bool {
    let name = plain(&pin.function);
    !name.is_empty() && name != pin.number.to_ascii_uppercase() && !name.starts_with("PIN")
}
/// All of a type C socket that is only there for the supply, or both data lines.
fn is_socket(roles: &Roles) -> bool {
    let has = |role: &str| roles.values().any(|own| own == role);
    has("VBUS") && has("GND") && (has("DP") && has("DM") || has("CC1") && has("CC2"))
}

/// The contacts of a USB socket. `None` when it does not look like one.
pub fn usb(component: &Component) -> Option<Roles> {
    if NO_SOCKET.contains(&letters(component).as_str()) || component.pins.len() < 4 {
        return None;
    }
    // every pin of a socket is one of these; a chip with USB has others too
    let mut named = component.pins.iter().filter(|pin| is_named(pin));
    let contact = |name: &str| usb_contact(name).map(str::to_owned);
    let mut all = Roles::new();
    let is_strange = named.any(|pin| match contact(&pin.function) {
        Some(role) => {
            all.insert(pin.number.clone(), role);
            false
        }
        None => !IDLE.iter().any(|idle| plain(&pin.function).trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(idle)),
    });
    if !is_strange && is_socket(&all) {
        return Some(all);
    }
    // a pin header may lead anywhere, and is offered what fits its nets
    let is_header = component.symbol.contains("Conn_")
        || component.footprint.contains("PinHeader")
        || component.footprint.contains("PinSocket");
    if !all.is_empty() || is_strange || is_header {
        return None;
    }
    let wired: Vec<_> = component.pins.iter().filter_map(|pin| Some((pin, pin.net.as_deref()?))).collect();
    let wired = wired.into_iter().filter(|(_, net)| !net.starts_with("unconnected-"));
    let by_net: Option<Roles> = wired.map(|(pin, net)| Some((pin.number.clone(), contact(net)?))).collect();
    by_net.filter(is_socket)
}

/// A button as its symbol, value, footprint or description calls it.
pub fn is_button(component: &Component) -> bool {
    let texts = [&component.symbol, &component.value, &component.footprint, &component.description];
    let words = ["PUSH", "BUTTON", "TACT", "SW_SPST", "MOMENTARY"];
    let is_other = ["SLIDE", "DIP", "ROTARY", "ENCODER", "JOYSTICK", "DPDT", "SPDT", "DPST", "PUSH-PULL", "PUSHPULL"];
    let has = |words: &[&str]| texts.iter().any(|text| has_any(&text.to_ascii_uppercase(), words));
    let by_name =
        matches!(letters(component).as_str(), "SW" | "BTN" | "BUT" | "BUTTON" | "PB" | "KEY" | "BOOT" | "RST" | "RESET");
    has(&words) && !has(&is_other) && !NO_SOCKET.contains(&letters(component).as_str()) || by_name && !has(&is_other)
}

/// How sure it is which legs of a button are joined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// The nets show it.
    Nets,
    /// The legs lie as in most buttons: those that face each other over the longer side are one piece of metal.
    Place,
    /// 1 and 2, 3 and 4, as most symbols count them.
    Count,
}
impl Basis {
    pub const fn says(self) -> &'static str {
        match self {
            Self::Nets => "legs on the same net are taken for one side of its contact",
            Self::Place => "legs that face each other over its longer side are taken for one side of its contact",
            Self::Count => "legs 1 and 2 are taken for one side of its contact, 3 and 4 for the other",
        }
    }
}

/// Which side of its contact each leg of a button with four of them belongs to. `None` when that would join two nets.
pub fn contacts(component: &Component) -> Option<(Roles, Basis)> {
    let is_leg = |pin: &&Pin| !matches!(plain(&pin.function).as_str(), "MP" | "SH" | "SHIELD" | "SHELL" | "EH" | "EP" | "NC");
    let mut legs: Vec<&Pin> = Vec::new();
    for pin in component.pins.iter().filter(is_leg) {
        if !legs.iter().any(|leg| leg.number == pin.number) {
            legs.push(pin);
        }
    }
    let net = |pin: &Pin| pin.net.clone().filter(|net| !net.starts_with("unconnected-"));
    // a fifth one that is not wired, or lies on ground, holds the body
    if legs.len() > 4 {
        legs.retain(|leg| leg.number.parse::<u32>().is_ok_and(|number| number <= 4));
    }
    let [a, b, c, d] = legs[..] else { return None };
    let nets: BTreeSet<String> = legs.iter().filter_map(|leg| net(leg)).collect();
    let by_net = || {
        let [first, second] = nets.iter().collect::<Vec<_>>()[..] else { return None };
        let on = |wanted: &String| legs.iter().filter(|leg| net(leg).as_ref() == Some(wanted)).count();
        (on(first) == 2 && on(second) == 2)
            .then(|| legs.iter().map(|leg| u8::from(net(leg).as_ref() == Some(second))).collect::<Vec<u8>>())
    };
    let by_place = || {
        let at = |leg: &Pin| component.places.get(&leg.number).copied();
        let (x, y) = at(a)?;
        let mut others: Vec<(f64, usize)> = Vec::new();
        for (index, leg) in [b, c, d].into_iter().enumerate() {
            let (to_x, to_y) = at(leg)?;
            others.push(((to_x - x).hypot(to_y - y), index + 1));
        }
        others.sort_by(|one, other| one.0.total_cmp(&other.0));
        // the farthest is the one across the corner
        let [(short, _), (long, partner), _] = others[..] else { return None };
        (long > 1.1 * short).then(|| (0..4).map(|index| u8::from(index != 0 && index != partner)).collect::<Vec<u8>>())
    };
    let joins_nets = |sides: &[u8]| {
        (0..2).any(|side| {
            let own = legs.iter().zip(sides).filter(|(_, own)| **own == side);
            own.filter_map(|(leg, _)| net(leg)).collect::<BTreeSet<_>>().len() > 1
        })
    };
    let ways = [(by_net(), Basis::Nets), (by_place(), Basis::Place), (Some(vec![0, 0, 1, 1]), Basis::Count)];
    let (sides, basis) =
        ways.into_iter().filter_map(|(sides, basis)| Some((sides?, basis))).find(|(sides, _)| !joins_nets(sides))?;
    let role = |side: &u8| if *side == sides[0] { "1" } else { "2" }.to_owned();
    Some((legs.iter().zip(&sides).map(|(leg, side)| (leg.number.clone(), role(side))).collect(), basis))
}

/// Legs of a button or switch that are one piece of metal, on different nets: these are joined whether it is pressed or not. Either the
/// board is wired like that, or whoever described the part has mistaken its legs. Both deserve a word.
pub fn always_joined(part: &PartSpec) -> Option<Finding> {
    if part.model != "Switch" || part.external {
        return None;
    }
    for side in ["1", "2"] {
        let mut legs: Vec<(&str, &str)> = Vec::new();
        for pin in part.pins.iter().filter(|pin| pin.name == side) {
            if let Some(net) =
                pin.net.as_deref().filter(|net| !net.starts_with("unconnected-") && !legs.iter().any(|(_, own)| own == net))
            {
                legs.push((&pin.number, net));
            }
        }
        let [(first, one), (second, other), ..] = legs[..] else { continue };
        let name = &part.reference;
        let story = Story::new(format!(
            "{one} and {other} are always connected, whether {name} is pressed or not: its legs {first} and {second} are the same side of \
             its contact. If they are not, the description of {name} in the library is wrong"
        ));
        return Some(Finding::new(Severity::Warning, Kind::Conflict, &[name], &[one, other], story));
    }
    None
}

/// What is drawn, for whoever describes this part as one of these: name of the model, and its pin for each pad.
pub fn drawn(component: &Component) -> BTreeMap<String, Roles> {
    let socket = usb(component).map(|roles| ("UsbConnector".to_owned(), roles));
    let button = contacts(component).map(|(roles, _)| ("Switch".to_owned(), roles));
    socket.into_iter().chain(button).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use board::PinSpec;

    /// "1:D+=/USB_DP@1.0,2.0", the name and the place may be missing.
    fn part(reference: &str, symbol: &str, pins: &str) -> Component {
        let mut component =
            Component { reference: reference.into(), symbol: symbol.into(), fitted: true, ..Component::default() };
        for text in pins.split(' ') {
            let (text, place) = text.split_once('@').map_or((text, None), |(text, place)| (text, Some(place)));
            let (name, net) = text.split_once('=').unwrap();
            let (number, function) = name.split_once(':').unwrap_or((name, name));
            let net = (!net.is_empty()).then(|| net.to_owned());
            component.pins.push(Pin { number: number.into(), function: function.into(), net, ..Pin::default() });
            if let Some((x, y)) = place.and_then(|place| place.split_once(',')) {
                component.places.insert(number.into(), (x.parse().unwrap(), y.parse().unwrap()));
            }
        }
        component
    }
    fn roles(found: Option<Roles>) -> String {
        found.map_or_else(
            || "none".into(),
            |roles| roles.iter().map(|(pad, role)| format!("{pad}={role}")).collect::<Vec<_>>().join(" "),
        )
    }

    #[test]
    fn a_socket_shows_in_its_pins_whatever_it_is_called() {
        let own = "A1:GND=GND A4:VBUS=Net-(F1-Pad2) A5:CC1=X A6:D+=/A A7:D-=/B B5:CC2=Y B6:D+=/A B7:D-=/B A8:SBU1= S1:SHIELD=";
        assert_eq!(
            roles(usb(&part("USB1", "lib:918-418K2022Y40000", own))),
            "A1=GND A4=VBUS A5=CC1 A6=DP A7=DM B5=CC2 B6=DP B7=DM S1=SHIELD"
        );
        for pins in
            ["1:VBUS=A 2:DM=B 3:DP=C 4:GND=D", "1:5V=A 2:USB_D-=B 3:USB_D+=C 4:GND=D", "1:VUSB=A 2:D_N=B 3:D_P=C 4:VSS=D 5:ID="]
        {
            assert!(usb(&part("J3", "own:THING", pins)).is_some(), "{pins}");
        }
        // only a supply
        assert!(usb(&part("J1", "own:PWR", "1:VBUS=A 2:CC1=B 3:CC2=C 4:GND=D")).is_some());
    }
    #[test]
    fn or_in_its_nets_when_the_pins_only_have_numbers() {
        let nets = "1=/VBUS_IN 2=/USB_DN 3=/USB_DP 4=unconnected-(X1-Pad4) 5=GND";
        assert_eq!(roles(usb(&part("X1", "own:10118194", nets))), "1=VBUS 2=DM 3=DP 5=GND");
        assert_eq!(roles(usb(&part("J1", "Connector_Generic:Conn_01x05", nets))), "none", "a header may lead anywhere");
        assert_eq!(roles(usb(&part("X1", "own:10118194", "1=/VBUS 2=/USB_DN 3=/USB_DP 4=/LED 5=GND"))), "none");
    }
    #[test]
    fn what_has_usb_is_not_always_a_socket() {
        let esd = "1:D+=A 2:GND=B 3:D-=C 4:D-=C 5:VBUS=V 6:D+=A";
        assert_eq!(roles(usb(&part("U3", "own:USBLC6", esd))), "none");
        let bridge = "1:VBUS=A 2:D+=B 3:D-=C 4:GND=D 5:TXD=E 6:RXD=F 7:RTS=G";
        assert_eq!(roles(usb(&part("K1", "own:CH340", bridge))), "none");
        let display = "1:VCC=A 2:GND=B 3:DIN=C 4:CLK=D";
        assert_eq!(roles(usb(&part("J1", "own:OLED", display))), "none");
    }

    #[test]
    fn the_legs_of_a_button_belong_together_as_they_are_wired() {
        let of = |pins: &str| {
            contacts(&part("Boot1", "own:SW_Push_Dual", pins)).map(|(roles_of, basis)| (roles(Some(roles_of)), basis))
        };
        assert_eq!(of("1=/BOOT 2=/BOOT 3=GND 4=GND"), Some(("1=1 2=1 3=2 4=2".into(), Basis::Nets)));
        assert_eq!(of("1=/BOOT 2=GND 3=/BOOT 4=GND"), Some(("1=1 2=2 3=1 4=2".into(), Basis::Nets)));
        // 6 mm push button: 6.5 mm between legs of one piece, 4.5 mm between the contacts
        let wired = |nets: [&str; 4]| {
            let places = ["0,0", "6.5,0", "0,4.5", "6.5,4.5"];
            let pins: Vec<String> = (0..4).map(|at| format!("{}={}@{}", at + 1, nets[at], places[at])).collect();
            of(&pins.join(" "))
        };
        assert_eq!(wired(["/A", "", "GND", ""]), Some(("1=1 2=1 3=2 4=2".into(), Basis::Place)));
        assert_eq!(wired(["/A", "", "", "GND"]), Some(("1=1 2=1 3=2 4=2".into(), Basis::Place)));
        assert_eq!(of("1=/A 2= 3=GND 4="), Some(("1=1 2=1 3=2 4=2".into(), Basis::Count)));
        // it would join two nets however it is counted: this is no button with one contact
        assert_eq!(of("1=/A 2=/B 3=/C 4=/D"), None);
        assert_eq!(wired(["/A", "/B", "/C", "/D"]), None);
    }
    #[test]
    fn a_button_that_joins_two_nets_says_so() {
        let button = |sides: [&str; 4]| {
            let nets = ["/EN", "/EN", "GND", "GND"];
            let pins =
                (0..4).map(|at| PinSpec { number: (at + 1).to_string(), name: sides[at].into(), net: Some(nets[at].into()) });
            PartSpec { reference: "SW1".into(), model: "Switch".into(), pins: pins.collect(), ..PartSpec::default() }
        };
        assert!(always_joined(&button(["1", "1", "2", "2"])).is_none());
        let wrong = always_joined(&button(["1", "2", "2", "2"])).unwrap();
        assert_eq!(wrong.brief(), "conflict SW1 /EN GND");
        assert!(wrong.message.contains("legs 2 and 3"), "{}", wrong.message);
    }
    #[test]
    fn a_button_is_called_so_somewhere() {
        assert!(is_button(&part("Boot1", "own:SW_Push_Dual", "1=A 2=A 3=B 4=B")));
        assert!(!is_button(&part("SW1", "Switch:SW_DIP_x02", "1=A 2=A 3=B 4=B")));
        assert!(!is_button(&part("U1", "own:TACT_CONTROLLER", "1=A 2=A 3=B 4=B")));
    }

    /// Somebody begins to describe a button that worked already, and a chip that nobody knows.
    #[test]
    fn an_entry_that_is_not_finished_takes_nothing_away() {
        linked::register();
        let folder = std::env::temp_dir().join(format!("boardsim-unfinished-{}", std::process::id()));
        for (id, number) in [("own-button", "PTS525"), ("own-chip", "XY999")] {
            std::fs::create_dir_all(folder.join(id)).unwrap();
            // as `parts new` leaves it: the "?" are still to be filled in
            let entry = r#"name = "NUMBER"
description = "Push button"
manufacturer = "?"
parts = ["NUMBER"]
status = "assumed"
leaves_out = "?"
model = "Switch"
[[datasheet]]
title = "?"
url = "?"
[[package]]
footprint = ["*"]
[package.pads]
"1" = "1"
"2" = "1"
"3" = "2"
"4" = "2"
[[match]]
when = [{ id = ["NUMBER*"] }]
"#
            .replace("NUMBER", number);
            std::fs::write(folder.join(id).join("part.toml"), entry).unwrap();
        }
        let library = library::Library::open(&[library::Shelf { folder: folder.clone(), user: true, index: false }]).unwrap();
        let button = Component { value: "PTS525".into(), ..part("SW1", "own:SW_Push_Dual", "1=A 2=A 3=B 4=B") };
        let found = crate::identify::identify(&library, &button);
        assert_eq!(found.part.unwrap().model, "Switch", "{:?}", found.coverage);
        assert!(found.coverage.why.contains("push button") && found.coverage.why.contains("mistake"), "{:?}", found.coverage);
        assert!(found.findings.iter().any(|own| own.message.contains("not simulated the way its entry says")));
        let chip = Component { value: "XY999".into(), ..part("U1", "own:XY999", "1=A 2=B") };
        let found = crate::identify::identify(&library, &chip);
        assert_eq!(found.part.unwrap().model, "Unmodelled");
        assert!(found.findings.iter().any(|own| own.message.contains("does nothing here")));
        std::fs::remove_dir_all(folder).unwrap();
    }
}
