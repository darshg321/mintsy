//! Whether the names in a symbol fit the pinout of the library.
//!
//! A pad that two sources name differently is no contradiction by itself: one says VDD, the other VCC. It is one when the name
//! of the symbol belongs to another pad in the library: then one of them has the pinout of another part or package.
use board::PinSpec;
use library::pattern;
use std::collections::{BTreeMap, BTreeSet};

/// A pad with a name that the library gives to another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contradiction {
    pub pad: String,
    pub symbol: String,
    pub library: String,
}

const GROUNDS: &[&str] = &["GND", "VSS", "AGND", "DGND", "PGND", "SGND", "GNDA", "VSSA", "EP", "PAD", "EPAD", "EH", "THERMAL"];

/// The pads whose names in the symbol contradict `pins`, which has the roles that the library gives them.
/// `other_names` are the names that symbols use for a role, as in the entry.
pub fn contradictions(
    symbol: &[(&str, &str)],
    pins: &[PinSpec],
    other_names: &BTreeMap<String, Vec<String>>,
) -> Vec<Contradiction> {
    // a pin without a function of its own goes by its pad number, which says nothing: pad D3 is not the pin called D3
    let roles: BTreeSet<&str> = pins.iter().filter(|pin| pin.name != pin.number).map(|pin| pin.name.as_str()).collect();
    let drawn: Vec<Vec<String>> = symbol.iter().map(|(_, name)| names(name)).collect();
    let shifts = shifted(&drawn, &roles);
    let drawn: Vec<Vec<String>> = drawn.iter().map(|names| names.iter().map(|name| shifts.apply(name)).collect()).collect();
    let role = |pad: &str| pins.iter().find(|pin| pin.number == pad);
    let pairs = symbol.iter().zip(&drawn).filter_map(|((pad, _), drawn)| Some((drawn.first()?.clone(), plain(&role(pad)?.name))));
    let pairs: Vec<(String, String)> = pairs.collect();
    let renumbered = renumbered(&pairs);
    // the units of a chip with two of the same can bear the same names: A1 on two pads that are 1A1 and 2A1
    let on_units = |name: &str| row(name).is_some() && pairs.iter().filter(|(drawn, _)| drawn == name).count() > 1;
    let mut found = Vec::new();
    for ((pad, name), drawn) in symbol.iter().zip(&drawn) {
        let Some(pin) = role(pad) else { continue };
        let first = &drawn[0];
        if on_units(first) || row(first).is_some_and(|(letters, _)| renumbered.contains(letters)) {
            continue;
        }
        let is = |role: &str| drawn.iter().any(|name| is_name_of(name, role, other_names));
        if name.is_empty() || name == pad || is(&pin.name) || roles.iter().all(|role| !is(role)) {
            continue;
        }
        found.push(Contradiction { pad: (*pad).to_owned(), symbol: (*name).to_owned(), library: pin.name.clone() });
    }
    found
}

/// Whether a symbol calls a pin like the library does, however either writes it.
pub fn is_same(symbol: &str, role: &str) -> bool {
    names(symbol).iter().any(|name| is_name_of(name, role, &BTreeMap::new()))
}

/// "GND", "AGND", "VSS2", "EP": no supply that a part has to be given.
pub fn is_ground(name: &str) -> bool {
    names(name).iter().any(|name| GROUNDS.contains(&name.trim_end_matches(|c: char| c.is_ascii_digit())))
}

fn is_name_of(name: &str, role: &str, other_names: &BTreeMap<String, Vec<String>>) -> bool {
    let plain = plain(role);
    let both_ground = || GROUNDS.contains(&name) && GROUNDS.contains(&plain.as_str());
    let listed = || other_names.get(role).into_iter().flatten().any(|other| pattern::matches(other, name).is_some());
    name == plain || both_ground() || listed()
}

/// What a name says, however it is written: "~{OE}", "nOE", "OE#" and "/OE" are "OE", "VCC(A)" is "VCCA", "1OE" is "OE1".
/// A name with a slash is any of its parts.
fn names(text: &str) -> Vec<String> {
    let mut names = vec![plain(text)];
    names.extend(text.split(['/', '(', ')', ' ', ',']).filter(|part| !part.is_empty()).map(plain));
    if text.starts_with('~') {
        names.push(format!("{}N", plain(text)));
    }
    let low = |text: &str| text.strip_prefix('n').filter(|rest| rest.starts_with(|c: char| c.is_ascii_uppercase())).map(plain);
    names.extend(low(text));
    names.dedup();
    names
}

fn plain(text: &str) -> String {
    let kept = text.trim().trim_start_matches(['/', '!', '*']);
    let kept: String = kept.chars().filter(|c| !matches!(c, '~' | '{' | '}' | '#' | '_' | '.' | '(' | ')' | '/' | ' ')).collect();
    let kept = kept.to_ascii_uppercase();
    // the number of a gate stands before or after the name of its pin
    let digits = kept.bytes().take_while(u8::is_ascii_digit).count();
    let (number, rest) = kept.split_at(digits);
    if rest.is_empty() || rest.bytes().any(|byte| byte.is_ascii_digit()) { kept } else { format!("{rest}{number}") }
}

/// Rows whose channels somebody has counted in another order, all rows in the same: a chip with 8 equal buffers works alike
/// whichever of them is called the first. One row alone, like the outputs of a shift register, has its order.
fn renumbered(pairs: &[(String, String)]) -> BTreeSet<String> {
    let mut orders: BTreeMap<&str, BTreeMap<u32, u32>> = BTreeMap::new();
    for (drawn, role) in pairs {
        if let (Some((letters, from)), Some((others, to))) = (row(drawn), row(role))
            && letters == others
        {
            orders.entry(letters).or_default().insert(from, to);
        }
    }
    let is_whole = |order: &BTreeMap<u32, u32>| order.keys().collect::<BTreeSet<_>>() == order.values().collect::<BTreeSet<_>>();
    let shared = |order: &BTreeMap<u32, u32>| orders.values().filter(|other| *other == order).count() > 1;
    let same = orders.iter().filter(|(_, order)| is_whole(order) && shared(order));
    same.map(|(letters, _)| (*letters).to_owned()).collect()
}

/// Rows of pins that one of them counts from 0 and the other from 1: "A0" to "A7" are "A1" to "A8".
struct Shifts(BTreeSet<String>);

impl Shifts {
    fn apply(&self, name: &str) -> String {
        match row(name) {
            Some((letters, number)) if self.0.contains(letters) => format!("{letters}{}", number + 1),
            _ => name.to_owned(),
        }
    }
}

fn row(name: &str) -> Option<(&str, u32)> {
    let letters = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let number = name[letters.len()..].parse().ok()?;
    (!letters.is_empty()).then_some((letters, number))
}

fn shifted(drawn: &[Vec<String>], roles: &BTreeSet<&str>) -> Shifts {
    let count = |names: &mut dyn Iterator<Item = String>| {
        let mut rows: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
        for name in names {
            if let Some((letters, number)) = row(&name) {
                rows.entry(letters.to_owned()).or_default().insert(number);
            }
        }
        rows
    };
    let own = count(&mut roles.iter().map(|role| plain(role)));
    let from_0 = |(letters, numbers): &(String, BTreeSet<u32>)| {
        let next: BTreeSet<u32> = numbers.iter().map(|number| number + 1).collect();
        numbers.contains(&0) && own.get(letters).is_some_and(|own| *own == next)
    };
    Shifts(count(&mut drawn.iter().flatten().cloned()).into_iter().filter(from_0).map(|(letters, _)| letters).collect())
}
