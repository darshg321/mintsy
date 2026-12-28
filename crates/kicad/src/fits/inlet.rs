//! Jacks and terminals where a supply goes in: a contact on ground, and one on a net that feeds parts and that nothing on the
//! board makes.
use super::{Found, plug};
use crate::identify::identify;
use crate::netlist::{Component, Pin};
use library::{Library, models};
use serde_json::Value;
use std::collections::BTreeMap;

/// What the names of sockets have in them that are made for a supply and nothing else.
const JACKS: &[&str] = &["barrel", "dcjack", "powerjack", "jackdc", "dc00", "xt30", "xt60", "dcin", "dcpower"];
/// Voltages of common supplies, the likeliest first.
const USUAL: &[f64] = &[12.0, 5.0, 24.0, 9.0, 3.3];
/// What a bare adapter gives.
const AMPS: f64 = 3.0;
/// A supply with more branches than this is not followed to its end.
const MOST_NETS: usize = 64;

struct Inlet {
    found: Found,
    /// 0 for a jack, 1 for a terminal with nothing else on it, 2 for a contact among signals.
    rank: u8,
    /// The net and those behind a fuse or inductor.
    nets: Vec<String>,
}

/// One place for each supply, by the reference of its connector. Where several contacts are on the same net, like a jack and the
/// header of a fan, it is the one that is most of all made for a supply.
pub fn of<'a>(library: &Library, free: impl Iterator<Item = &'a Component>, all: &[Component]) -> BTreeMap<String, Found> {
    let mut inlets: Vec<(String, Inlet)> =
        free.filter_map(|component| Some((component.reference.clone(), supply(library, component, all)?))).collect();
    inlets.sort_by_key(|(_, inlet)| inlet.rank);
    let mut fed: Vec<String> = Vec::new();
    inlets.retain(|(_, inlet)| {
        let is_new = !inlet.nets.iter().any(|net| fed.contains(net));
        fed.extend(inlet.nets.iter().filter(|_| is_new).cloned());
        is_new
    });
    inlets.into_iter().map(|(name, inlet)| (name, inlet.found)).collect()
}

fn supply(library: &Library, component: &Component, all: &[Component]) -> Option<Inlet> {
    let letters: String = component.reference.chars().take_while(char::is_ascii_alphabetic).collect::<String>().to_uppercase();
    let text = [&component.symbol, &component.footprint, &component.value].map(|text| text.to_lowercase());
    let plain = text.join(" ").replace(['-', '_'], "");
    let is_jack = JACKS.iter().any(|word| plain.contains(word));
    let is_connector = is_jack
        || matches!(letters.as_str(), "J" | "P" | "CN" | "CON" | "X" | "K" | "TB" | "JP" | "PWR")
            && ["conn", "terminal", "header", "jst", "phoenix", "faston", "screw"].iter().any(|word| plain.contains(word));
    let pins: Vec<(&Pin, &str)> = component.pins.iter().filter_map(|pin| Some((pin, pin.net.as_deref()?))).collect();
    // two single terminals are one place too, and so are the two rows of a socket: then ground is somewhere else on the board
    let own_ground = pins.iter().map(|(_, net)| *net).find(|net| is_ground(net));
    let minus = own_ground.or_else(|| ground_of(all))?;
    let mut others: Vec<&str> = pins.iter().map(|(_, net)| *net).filter(|net| *net != minus && !is_ground(net)).collect();
    others.sort_unstable();
    others.dedup();
    if !is_connector {
        return None;
    }
    // the switch of a jack has a contact of its own, which mostly goes to ground or nowhere
    let feeds = |net: &str| feeds(library, all, &component.reference, net);
    let plus = match others[..] {
        [only] if own_ground.is_none() && !is_supply_name(only) && volts_in(only).is_none() => return None,
        [only] => only,
        _ if is_jack => others.iter().copied().find(|net| feeds(net).is_some())?,
        // among signals it is a contact that is called after a supply, if there is one such only
        _ => {
            let is_inlet = |net: &&str| (volts_in(net).is_some() || is_supply_name(net)) && feeds(net).is_some();
            let mut inlets = others.iter().copied().filter(is_inlet);
            inlets.next().filter(|_| inlets.next().is_none())?
        }
    };
    let Fed { nets, limits, others: has_others } = feeds(plus)?;
    let own = pins.iter().map(|(pin, _)| pin.function.as_str()).chain([component.value.as_str()]);
    // behind its fuse the supply often has a better name
    let volts = std::iter::once(plus).chain(own).chain(nets.iter().map(String::as_str)).find_map(volts_in);
    let fits = |volts: &&f64| limits.iter().all(|[low, high]| (*low..=*high).contains(*volts));
    let (volts, says) = match (volts, USUAL.iter().find(fits)) {
        (Some(volts), _) => (volts, format!("{volts} V supply")),
        (None, Some(volts)) if !limits.is_empty() => {
            (*volts, format!("supply, set to {volts} V because the parts behind it take that"))
        }
        _ => (5.0, "supply; nothing tells its voltage, so it is set to 5 V".to_owned()),
    };
    let pads = |wanted: &str| -> Vec<String> {
        pins.iter().filter(|(_, net)| *net == wanted).map(|(pin, _)| format!("{}.{}", component.reference, pin.number)).collect()
    };
    let negative = if own_ground.is_none() { vec![minus.to_owned()] } else { pads(minus) };
    let mut plug = plug("Supply", &says, [("POS", pads(plus)), ("NEG", negative)]);
    plug.params.insert("volts".into(), Value::from(volts));
    plug.params.insert("amps_max".into(), Value::from(AMPS));
    // a socket for a supply of a known voltage is there to be used; anything else somebody has to decide
    let rank = match others.len() {
        _ if is_jack => 0,
        1 => 1,
        // more often such a contact gives the supply to something else
        _ if has_others => return None,
        _ => 2,
    };
    Some(Inlet { found: ("SUPPLY", plug, is_jack && says.ends_with("V supply")), rank, nets })
}

/// The ground with the most pins.
fn ground_of(all: &[Component]) -> Option<&str> {
    let mut count: BTreeMap<&str, usize> = BTreeMap::new();
    for net in all.iter().flat_map(|part| &part.pins).filter_map(|pin| pin.net.as_deref()).filter(|net| is_ground(net)) {
        *count.entry(net).or_default() += 1;
    }
    count.into_iter().max_by_key(|(_, pins)| *pins).map(|(net, _)| net)
}

/// What hangs on a net.
#[derive(Default)]
struct Fed {
    /// The net itself and those behind a fuse or inductor.
    nets: Vec<String>,
    /// What each part takes, in volts.
    limits: Vec<[f64; 2]>,
    /// Behind a diode or switch there is another source, like a USB socket.
    others: bool,
}

/// The net with those behind its fuse, and what the parts on them and behind diodes and switches can take, if they feed anything. `None` also when a
/// part of the board makes its voltage: then the connector is an outlet.
fn feeds(library: &Library, all: &[Component], own: &str, net: &str) -> Option<Fed> {
    // with whether it is the same supply: behind a fuse or inductor it is, behind a diode or switch others may feed it too
    // and whether what feeds that one can reach this one: not against a diode
    let mut nets = vec![(net.to_owned(), true, true)];
    let mut fed = Fed::default();
    let mut takes = false;
    let mut at = 0;
    while let Some((net, is_same, reaches)) = nets.get(at).cloned() {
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
                    let is_closed = part.params.get("closed").and_then(Value::as_bool) == Some(true);
                    let is_same = is_same && (matches!(part.model.as_str(), "Resistor" | "Ferrite") || is_closed);
                    let reaches = reaches && !(part.model == "Diode" && has(&["A"]));
                    for next in part.pins.iter().filter(|pin| pin.name != "G").filter_map(|pin| pin.net.clone()) {
                        if !is_ground(&next) && nets.iter().all(|(net, ..)| *net != next) && nets.len() < MOST_NETS {
                            nets.push((next, is_same, reaches));
                        }
                    }
                }
                "Unmodelled" => {
                    if is_same && kinds("power_out") {
                        return None;
                    }
                    takes |= kinds("power_in");
                }
                _ => {
                    let Some(model) = model else { continue };
                    if has(made_by(&part.model)) || part.model == "UsbConnector" {
                        if is_same {
                            return None;
                        }
                        fed.others |= reaches;
                    }
                    let supplies: Vec<&str> = model.supplies.iter().map(|(plus, _)| *plus).collect();
                    if has(&supplies) {
                        takes = true;
                        fed.limits.extend(range(&part));
                    }
                }
            }
        }
    }
    fed.nets = nets.into_iter().filter(|(_, is_same, _)| *is_same).map(|(net, ..)| net).collect();
    takes.then_some(fed)
}

/// The pins at which a part makes a supply. The inductor of a boost converter leads from its supply to its switch, which is no output then.
fn made_by(model: &str) -> &'static [&'static str] {
    match model {
        "Ldo" | "PowerPathCharger" | "LoadSwitch" => &["OUT"],
        "Buck" => &["VOUT", "SW"],
        "BuckSw" => &["SW"],
        "Boost" => &["VOUT"],
        "LinearCharger" => &["BAT"],
        _ => &[],
    }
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
