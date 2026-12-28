//! Jacks and terminals where a supply goes in: a contact on ground, and one on a net that feeds parts and that nothing on the
//! board makes.
use super::{Found, plug};
use crate::identify::identify;
use crate::netlist::{Component, Pin};
use library::{Library, models};
use serde_json::Value;

/// What the names of sockets have in them that are made for a supply and nothing else.
const JACKS: &[&str] = &["barrel", "dcjack", "powerjack", "jackdc", "dc00", "xt30", "xt60", "dcin", "dcpower"];
/// Voltages of common supplies, the likeliest first.
const USUAL: &[f64] = &[12.0, 5.0, 24.0, 9.0, 3.3];
/// What a bare adapter gives.
const AMPS: f64 = 3.0;

pub fn supply(library: &Library, component: &Component, all: &[Component]) -> Option<Found> {
    let letters: String = component.reference.chars().take_while(char::is_ascii_alphabetic).collect::<String>().to_uppercase();
    let text = [&component.symbol, &component.footprint, &component.value].map(|text| text.to_lowercase());
    let plain = text.join(" ").replace(['-', '_'], "");
    let is_jack = JACKS.iter().any(|word| plain.contains(word));
    let is_connector = is_jack
        || matches!(letters.as_str(), "J" | "P" | "CN" | "CON" | "X" | "K" | "TB" | "JP" | "PWR")
            && ["conn", "terminal", "header", "jst", "phoenix"].iter().any(|word| plain.contains(word));
    let pins: Vec<(&Pin, &str)> = component.pins.iter().filter_map(|pin| Some((pin, pin.net.as_deref()?))).collect();
    let minus = pins.iter().find(|(_, net)| is_ground(net))?.1;
    let mut others: Vec<&str> = pins.iter().map(|(_, net)| *net).filter(|net| *net != minus && !is_ground(net)).collect();
    others.sort_unstable();
    others.dedup();
    if !is_connector {
        return None;
    }
    // the switch of a jack has a contact of its own, which mostly goes to ground or nowhere
    let feeds = |net: &str| feeds(library, all, &component.reference, net);
    let plus = match others[..] {
        [only] => only,
        _ if is_jack => others.iter().copied().find(|net| feeds(net).is_some())?,
        // among signals it is a contact that is called after a supply, if there is one such only
        _ => {
            let is_inlet = |net: &&str| (volts_in(net).is_some() || is_supply_name(net)) && feeds(net).is_some();
            let mut inlets = others.iter().copied().filter(is_inlet);
            inlets.next().filter(|_| inlets.next().is_none())?
        }
    };
    let fed = feeds(plus)?;
    let mut named =
        std::iter::once(plus).chain(pins.iter().map(|(pin, _)| pin.function.as_str())).chain([component.value.as_str()]);
    let volts = named.find_map(volts_in);
    if !is_jack && volts.is_none() && !is_supply_name(plus) {
        return None;
    }
    let fits = |volts: &&f64| fed.iter().all(|[low, high]| (*low..=*high).contains(*volts));
    let (volts, says) = match (volts, USUAL.iter().find(fits)) {
        (Some(volts), _) => (volts, format!("{volts} V supply")),
        (None, Some(volts)) if !fed.is_empty() => {
            (*volts, format!("supply, set to {volts} V because the parts behind it take that"))
        }
        _ => (5.0, "supply; nothing tells its voltage, so it is set to 5 V".to_owned()),
    };
    let pads = |wanted: &str| -> Vec<String> {
        pins.iter().filter(|(_, net)| *net == wanted).map(|(pin, _)| format!("{}.{}", component.reference, pin.number)).collect()
    };
    let mut plug = plug("Supply", &says, [("POS", pads(plus)), ("NEG", pads(minus))]);
    plug.params.insert("volts".into(), Value::from(volts));
    plug.params.insert("amps_max".into(), Value::from(AMPS));
    // a socket for a supply of a known voltage is there to be used; anything else somebody has to decide
    Some(("SUPPLY", plug, is_jack && says.ends_with("V supply")))
}

/// What the parts on a net, and those behind a fuse, diode or switch, can take, if that net feeds anything. `None` also when a part
/// of the board makes its voltage: then the connector is an outlet.
fn feeds(library: &Library, all: &[Component], own: &str, net: &str) -> Option<Vec<[f64; 2]>> {
    let mut nets = vec![net.to_owned()];
    let mut limits = Vec::new();
    let mut takes = false;
    let mut at = 0;
    while let Some(net) = nets.get(at).cloned() {
        let is_first = at == 0;
        at += 1;
        let here = |pin: &&Pin| pin.net.as_deref() == Some(net.as_str());
        for component in
            all.iter().filter(|other| other.fitted && other.reference != own && other.pins.iter().any(|pin| here(&pin)))
        {
            let kinds = |kind: &str| component.pins.iter().filter(here).any(|pin| pin.kind == kind);
            let Some(part) = identify(library, component).part else { continue };
            let model = models::known(&part.model);
            let has = |roles: &[&str]| {
                part.pins.iter().any(|pin| pin.net.as_deref() == Some(&net) && roles.contains(&pin.name.as_str()))
            };
            match part.model.as_str() {
                "Resistor" if part.param_f64("ohms", f64::INFINITY) > 1.0 => {}
                "Resistor" | "Ferrite" | "Diode" | "PMosfet" | "NMosfet" | "Switch" => {
                    for next in part.pins.iter().filter(|pin| pin.name != "G").filter_map(|pin| pin.net.clone()) {
                        if !is_ground(&next) && !nets.contains(&next) && nets.len() < 8 {
                            nets.push(next);
                        }
                    }
                }
                "Unmodelled" => {
                    if is_first && kinds("power_out") {
                        return None;
                    }
                    takes |= kinds("power_in");
                }
                _ => {
                    let Some(model) = model else { continue };
                    if is_first && (has(model.outputs) || part.model == "UsbConnector") {
                        return None;
                    }
                    let supplies: Vec<&str> = model.supplies.iter().map(|(plus, _)| *plus).collect();
                    if has(&supplies) {
                        takes = true;
                        limits.extend(range(&part));
                    }
                }
            }
        }
    }
    takes.then_some(limits)
}

/// The supply voltages that the entry of a part names.
fn range(part: &board::PartSpec) -> Option<[f64; 2]> {
    let supply = || {
        let both = part.params.get("supply")?.as_array()?;
        Some([both.first()?.as_f64()?, both.get(1)?.as_f64()?])
    };
    let number = |key: &str| part.params.get(key).and_then(Value::as_f64);
    let inputs = || Some([number("vin_min")?, number("vin_max")?]);
    inputs().or_else(supply)
}

fn is_ground(net: &str) -> bool {
    let name = net.to_uppercase();
    ["GND", "VSS", "GROUND"].iter().any(|word| name.contains(word)) || matches!(name.trim_start_matches('/'), "0V" | "0")
}

/// "+BATT", "VIN", "/VMOT": the usual names of supplies.
fn is_supply_name(net: &str) -> bool {
    let name = net.rsplit('/').next().unwrap_or_default().to_uppercase();
    name.starts_with('+')
        || ["VIN", "VCC", "VDD", "VBUS", "VMOT", "VSUP", "VEXT", "VSYS", "VS", "VM", "V+", "PWR", "POWER", "DCIN", "DC_IN"]
            .iter()
            .any(|word| name.strip_prefix(word).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_alphabetic())))
}

/// The voltage in a name: "+5V", "5VDC", "3V3". Of a range the lower one.
fn volts_in(text: &str) -> Option<f64> {
    let bytes = text.as_bytes();
    let is_part = |byte: &u8| byte.is_ascii_digit() || *byte == b'.';
    let at = (0..bytes.len()).find(|at| {
        let before = at.checked_sub(1).map(|before| bytes[before]);
        bytes[*at].eq_ignore_ascii_case(&b'v')
            && before.is_some_and(|byte| byte.is_ascii_digit())
            && !bytes.get(at + 1).is_some_and(|byte| byte.is_ascii_alphabetic() && !matches!(byte, b'D' | b'd' | b'I' | b'i'))
    })?;
    let start = bytes[..at].iter().rposition(|byte| !is_part(byte)).map_or(0, |before| before + 1);
    let after = bytes[at + 1..].iter().take_while(|byte| byte.is_ascii_digit()).count();
    let whole = text.get(start..at)?;
    let volts: f64 = match text.get(at + 1..at + 1 + after)? {
        "" => whole.parse().ok()?,
        tenths => format!("{whole}.{tenths}").parse().ok()?,
    };
    // "9-24V"
    let low = text.get(..start)?.strip_suffix(['-', '~']).and_then(|rest| {
        let from = rest.bytes().rposition(|byte| !is_part(&byte)).map_or(0, |before| before + 1);
        rest.get(from..)?.parse::<f64>().ok()
    });
    let volts = low.filter(|low| *low < volts).unwrap_or(volts);
    (1.0..=60.0).contains(&volts).then_some(volts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voltages_in_names() {
        for (text, volts) in [
            ("+5V", Some(5.0)),
            ("/12V_IN", Some(12.0)),
            ("5VDC", Some(5.0)),
            ("+3V3", Some(3.3)),
            ("DC 9-24V", Some(9.0)),
            ("24.0V", Some(24.0)),
            ("VIN", None),
            ("54-00164", None),
            ("/ADC1_VREF", None),
            ("USB2Volt", None),
            ("230V", None),
        ] {
            assert_eq!(volts_in(text), volts, "{text}");
        }
    }
}
