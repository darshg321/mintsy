//! What comes in from outside: static discharge at connectors, and voltages that need distance.
use crate::circuit::{Class, Role, distance_for};
use crate::pieces::What;
use crate::{Area, Basis, Board, Place, Remark, Sure, Verdict, few};
use kicad::layout::{NetId, Part};
use std::collections::{BTreeMap, BTreeSet};

pub fn look(board: &Board, out: &mut Vec<Remark>) {
    discharge(board, out);
    distances(board, out);
}

/// Sockets that people plug cables into while they carry a charge. Headers inside a housing are not.
fn is_touched(part: &Part) -> bool {
    const SOCKETS: [&str; 14] =
        ["USB", "HDMI", "DVI", "DSUB", "D-SUB", "DISPLAYPORT", "RJ45", "RJ12", "RJ11", "JACK", "AUDIO", "ETHERNET", "BNC", "SMA"];
    let name = format!("{} {}", part.footprint, part.value).to_uppercase();
    SOCKETS.iter().any(|word| name.contains(word))
}

/// The name of a data line of USB, on a net or a pin: "USB_D+", "/DP", "USB_DM1", "D-", "UDP". "DP" alone may be a display, but whatever has
/// a cable there needs protection too.
fn is_usb_line(name: &str) -> bool {
    let name = crate::circuit::plain(name).to_uppercase();
    // one line for each way round of a plug, or for each port
    let bare = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_');
    let words = || bare.split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '+' | '-')).filter(|word| !word.is_empty());
    let is_data = |word: &str| {
        let word = word.trim_start_matches("USB").trim_start_matches(|c: char| c.is_ascii_digit() || c == '-');
        matches!(
            word,
            "D+" | "D-" | "DP" | "DM" | "DN" | "UDP" | "UDM" | "UD+" | "UD-" | "HD+" | "HD-" | "HDP" | "HDM" | "DPLUS" | "DMINUS"
        )
    };
    let last = words().next_back().unwrap_or_default();
    // "USB_P" and "USB_N", "USB_D_P"
    is_data(last) || (bare.contains("USB") && matches!(last, "P" | "N" | "+" | "-" | "USB+" | "USB-"))
}

/// Lines that carry the data of USB: by their own names, or by those of the pins on them.
pub fn usb_lines(board: &Board) -> Vec<bool> {
    let is_line = |(id, name): (usize, &String)| {
        let net = &board.circuit.nets[id];
        let by_pin = |pad: &usize| {
            let own = &board.layout.pads[*pad];
            // one pin among others called "D-" may be anything; the partner makes it USB
            let pins = || board.layout.pads_of(own.part).iter().map(|pad| pad.function.as_str());
            is_usb_line(&own.function) && pins().filter(|pin| is_usb_line(pin)).count() >= 2
        };
        net.role == Role::Signal && (is_usb_line(name) || net.pads.iter().any(by_pin))
    };
    board.layout.nets.iter().enumerate().map(is_line).collect()
}

/// The net and those behind small resistors, beads and chokes in series: a discharge goes through them all.
fn reached(board: &Board, from: NetId) -> Vec<NetId> {
    /// Behind a kiloohm a pin gets some volts of it and a few milliamperes, which it stands.
    const LARGE: f64 = 1e3;
    let mut found = vec![from];
    let mut next = 0;
    while next < found.len() {
        for pad in &board.circuit.nets[found[next]].pads {
            let index = board.layout.pads[*pad].part;
            let part = &board.layout.parts[index];
            let is_series = match board.circuit.classes[index] {
                Class::Resistor => part.pads <= 2 && board.circuit.value(part, "ohms").is_none_or(|ohms| ohms < LARGE),
                Class::Ferrite | Class::Inductor => part.pads <= 4,
                _ => false,
            };
            if !is_series || !part.is_fitted {
                continue;
            }
            for other in board.layout.pads_of(index).iter().filter_map(|pad| pad.net) {
                if board.circuit.nets[other].role == Role::Signal && !found.contains(&other) {
                    found.push(other);
                }
            }
        }
        next += 1;
    }
    found
}

fn discharge(board: &Board, out: &mut Vec<Remark>) {
    let mut open: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut guarded: BTreeSet<usize> = BTreeSet::new();
    let usb = usb_lines(board);
    for (index, part) in board.fitted() {
        let class = board.circuit.classes[index];
        let is_socket = class == Class::Connector && is_touched(part);
        for pad in board.layout.pads_of(index) {
            let Some(net) = pad.net.filter(|net| board.circuit.nets[*net].role == Role::Signal) else { continue };
            // whatever a cable for USB goes into: a socket that nobody recognises by its name, a header, pads. A test point is none
            let is_plug = || usb[net] && matches!(class, Class::Connector | Class::Other) && part.pads > 1;
            if !is_socket && !is_plug() {
                continue;
            }
            let reached = reached(board, net);
            let classes = || {
                let parts = reached.iter().flat_map(|net| &board.circuit.nets[*net].pads).map(|pad| board.layout.pads[*pad].part);
                // what is not fitted protects nothing
                parts.filter(|part| board.layout.parts[*part].is_fitted).map(|part| board.circuit.classes[part])
            };
            if classes().any(|class| class == Class::Protector) {
                guarded.insert(index);
            } else if classes().any(|class| class.is_chip()) {
                let names = open.entry(index).or_default();
                let name = board.net(pad.net).unwrap_or_default();
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
    }
    let count: usize = open.values().map(Vec::len).sum();
    if count > 0 {
        let places = open.into_iter().map(|(index, nets)| Place { nets, ..crate::making::place(board, index) }).collect();
        let title = format!("Lines from sockets to chips without protection against static discharge: {count}");
        let why = "A hand can bring 8 kV to a socket. Pins of chips are made to survive 1 to 2 kV of a weaker kind, while they are \
                   handled. Many boards live without protection; the ones that get plugged often fail here first.";
        let mut remark = Remark::new("static-discharge", Area::Protection, Verdict::Minor, title, why)
            .found("discharge by contact at a socket", 8.0, "kV")
            .counts("usual rating of a pin", 2.0, "kV")
            .improve("Put a diode array for such lines right behind the socket.")
            .sure(Sure::Likely, Basis::Datasheet)
            .source("IEC 61000-4-2, level 4; JEDEC JS-001, class 2")
            .places(places);
        remark.count = count;
        out.push(remark);
    } else if !guarded.is_empty() {
        // named: a socket that nobody has recognised must not pass for a protected one
        let names = few(guarded.iter().map(|part| board.part_name(&board.layout.parts[*part])).collect());
        let title = format!("The lines from {names} are protected against static discharge");
        let why = "Each that leads to a chip has an array or diodes against static discharge on its net.";
        let places = guarded.iter().map(|part| crate::making::place(board, *part)).collect();
        out.push(Remark::new("static-discharge", Area::Protection, Verdict::Fine, title, why).places(places));
    }
}

/// Supplies whose voltage neither a name nor the run tells.
pub fn unknown_volts(board: &Board) -> Vec<String> {
    let nets = board
        .circuit
        .nets
        .iter()
        .zip(&board.layout.nets)
        .filter(|(net, _)| net.role == Role::Supply && net.volts.is_none() && !net.pads.is_empty());
    nets.map(|(_, name)| crate::circuit::plain(name).to_owned()).collect()
}

/// Below this voltage no distance is asked for that a maker could not make anyway.
const QUIET: f64 = 30.0;

/// Gaps between nets against the voltage between them.
fn distances(board: &Board, out: &mut Vec<Remark>) {
    let volts: Vec<Option<f64>> =
        board.circuit.nets.iter().map(|net| if net.role == Role::Ground { Some(0.0) } else { net.volts }).collect();
    let highest =
        volts.iter().enumerate().filter_map(|(id, volts)| Some((id, (*volts)?.abs()))).max_by(|a, b| a.1.total_cmp(&b.1));
    let Some((id, highest)) = highest.filter(|(_, volts)| *volts > 0.0) else { return };
    let name = board.layout.nets[id].clone();
    // a net that is called "HV" may have any voltage
    let is_known = unknown_volts(board).is_empty();
    let source = "IPC-2221, table 6-1, columns B4 and A6";
    if highest <= QUIET {
        let asked = distance_for(highest, true);
        let why = format!(
            "The highest is {highest:.1} V ({name}), which asks for {asked} mm between bare pads; the maker's own limits are about that."
        );
        let title = if is_known {
            "The voltages are too low to need distance"
        } else {
            "The voltages that are known are too low to need distance"
        };
        let remark = Remark::new("voltage-gap", Area::Voltage, Verdict::Fine, title, why);
        out.push(remark.found("highest voltage", highest, "V").sure(Sure::Likely, Basis::Drawing).source(source));
        return;
    }
    let mut near: Vec<(f64, f64, f64, Place)> = Vec::new();
    for (index, one) in board.pieces.all.iter().enumerate() {
        let Some(own) = one.net.and_then(|net| volts[net]).filter(|volts| volts.abs() > QUIET) else { continue };
        let reach = distance_for(own * 2.0, true);
        for at in board.pieces.near(one.layer, &one.shape.bounds, reach).filter(|other| *other != index) {
            let other = &board.pieces.all[at];
            let Some(theirs) = other.net.and_then(|net| volts[net]).filter(|_| other.net != one.net) else { continue };
            // two of them count once: the one with more volts looks far enough
            if (theirs.abs(), at) > (own.abs(), index) {
                continue;
            }
            let is_bare = matches!((one.what, other.what), (What::Pad(_), What::Pad(_)));
            let between = (own - theirs).abs();
            let asked = distance_for(between, is_bare);
            if let Some((gap, at)) = one.shape.gap(&other.shape, asked).filter(|(gap, _)| *gap > 0.0) {
                let nets = [one.net, other.net].into_iter().filter_map(|net| board.net(net)).collect();
                near.push((
                    gap,
                    asked,
                    between,
                    Place { nets, layer: board.layer_name(one.layer), value: Some(gap), ..Place::at(at) },
                ));
            }
        }
    }
    near.sort_by(|a, b| (a.0 / a.1).total_cmp(&(b.0 / b.1)));
    let remark = if let Some((gap, asked, between, _)) = near.first() {
        let title = format!("Gaps too narrow for the voltage across them: {}", near.len());
        let why = format!("At {between:.0} V the standard asks for {asked} mm; dirt and moisture make a path over less in time.");
        Remark::new("voltage-gap", Area::Voltage, if *between > 60.0 { Verdict::Serious } else { Verdict::Worth }, title, why)
            .found("the narrowest against what is asked", (gap * 1000.0).round() / 1000.0, "mm")
            .counts(format!("asked at {between:.0} V"), *asked, "mm")
            .improve("Move the copper apart, or cut a slot between.")
            .places(near.iter().map(|(.., place)| place.clone()).collect())
    } else {
        let why = format!("The highest voltage is {highest:.1} V ({name}), and every gap to it is as wide as the standard asks.");
        let title = if is_known {
            "The gaps are wide enough for the voltages"
        } else {
            "The gaps are wide enough for the voltages that are known"
        };
        Remark::new("voltage-gap", Area::Voltage, Verdict::Fine, title, why).found("highest voltage", highest, "V")
    };
    out.push(remark.sure(Sure::Likely, Basis::Drawing).source(source));
}

#[cfg(test)]
mod tests {
    use super::is_usb_line;

    #[test]
    fn names_of_usb_lines() {
        for name in
            ["USB_D+", "/USB_D-", "D+", "DP1", "/usb/DM", "USB_DP", "USBDM", "USB_P", "USB1_N", "UDP", "GPIO19/USB_D-", "USB-D+"]
        {
            assert!(is_usb_line(name), "{name}");
        }
        for name in ["D1", "ADC", "SDP_RST", "LED+", "+3V3", "CAN_N", "USB_VBUS", "USB_CC1", "GND", "MD0", "SPEAKER_N", "D"] {
            assert!(!is_usb_line(name), "{name}");
        }
    }
}
