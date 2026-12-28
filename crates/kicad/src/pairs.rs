//! Which pads of a resistor array belong to one resistor.
use crate::netlist::{Component, Pin};
use std::collections::BTreeMap;

/// Pad number -> "3.1" and "3.2" for the two ends of the third resistor, or "COM" for the pad where all of them end, and whether
/// that is only the usual order of pads. `None` when the pads cannot be paired.
pub fn of(component: &Component) -> Option<(BTreeMap<String, String>, bool)> {
    let pins = &component.pins;
    if let Some(ends) = with_common(pins) {
        return Some((ends, false));
    }
    let pairs = by_unit(pins).or_else(|| by_name(pins));
    let is_guess = pairs.is_none();
    // four pads without a word may also be a shunt with two pads to measure at
    let is_array =
        pins.len() > 4 || ["PACK", "ARRAY", "NETWORK"].iter().any(|word| component.symbol.to_uppercase().contains(word));
    let pairs = pairs.or_else(|| is_array.then(|| across(pins)).flatten())?;
    let ends = pairs.iter().enumerate().flat_map(|(at, (a, b))| {
        let place = at + 1;
        [(a.number.clone(), format!("{place}.1")), (b.number.clone(), format!("{place}.2"))]
    });
    Some((ends.collect(), is_guess))
}

type Pairs<'a> = Vec<(&'a Pin, &'a Pin)>;

/// Groups of pins, each of which has to be a pair.
fn pairs_of<'a>(groups: BTreeMap<u32, Vec<&'a Pin>>) -> Option<Pairs<'a>> {
    groups.into_values().map(|pins| <[&Pin; 2]>::try_from(pins).ok().map(|[a, b]| (a, b))).collect()
}

/// A symbol with a unit for each resistor.
fn by_unit(pins: &[Pin]) -> Option<Pairs<'_>> {
    let mut units: BTreeMap<u32, Vec<&Pin>> = BTreeMap::new();
    for pin in pins {
        units.entry(pin.unit).or_default().push(pin);
    }
    (units.len() > 1 && !units.contains_key(&0)).then(|| pairs_of(units)).flatten()
}

/// Pins called R1.1 and R1.2, as in the symbols of `KiCad`.
fn by_name(pins: &[Pin]) -> Option<Pairs<'_>> {
    let mut resistors: BTreeMap<u32, Vec<&Pin>> = BTreeMap::new();
    for pin in pins {
        let (resistor, _) = pin.function.trim_start_matches(['R', 'r']).split_once('.')?;
        resistors.entry(resistor.parse().ok()?).or_default().push(pin);
    }
    pairs_of(resistors)
}

/// Pins called common, R1, R2: every resistor has one end at the same pad.
fn with_common(pins: &[Pin]) -> Option<BTreeMap<String, String>> {
    let is_common = |pin: &&Pin| ["common", "com"].iter().any(|name| pin.function.eq_ignore_ascii_case(name));
    let common = pins.iter().find(is_common)?;
    let others = pins.iter().filter(|pin| !is_common(pin)).enumerate();
    let ends = others.map(|(at, pin)| (pin.number.clone(), format!("{}.1", at + 1)));
    Some(ends.chain([(common.number.clone(), "COM".to_owned())]).collect())
}

/// Two rows of pads counted around, as arrays of separate resistors have them: pad 1 faces the last one.
fn across(pins: &[Pin]) -> Option<Pairs<'_>> {
    let count = pins.len();
    let at = |number: usize| pins.iter().find(|pin| pin.number == number.to_string());
    (count >= 4 && count.is_multiple_of(2)).then(|| (1..=count / 2).map(|n| at(n).zip(at(count + 1 - n))).collect()).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins as "number:name:unit", and the pads of each resistor as "1-8 2-7".
    fn pairs(pins: &str) -> Option<String> {
        let pin = |text: &str| {
            let parts: Vec<&str> = text.split(':').collect();
            Pin { number: parts[0].into(), function: parts[1].into(), unit: parts[2].parse().unwrap(), ..Pin::default() }
        };
        let component = Component { pins: pins.split(' ').map(pin).collect(), ..Component::default() };
        let (ends, _) = of(&component)?;
        let end = |name: String| ends.iter().find(|(_, own)| **own == name).map(|(pad, _)| pad.clone());
        let pairs: Vec<String> =
            (1..).map_while(|n| Some(format!("{}-{}", end(format!("{n}.1"))?, end(format!("{n}.2"))?))).collect();
        Some(pairs.join(" "))
    }

    #[test]
    fn symbols_say_it_by_units_or_names() {
        // units beat the usual order of pads
        let units = "1::1 2::1 3::2 4::2 5::3 6::3 7::4 8::4";
        assert_eq!(pairs(units).unwrap(), "1-2 3-4 5-6 7-8");
        // R_Pack02 of KiCad, one unit
        assert_eq!(pairs("1:R1.1:1 2:R2.1:1 3:R2.2:1 4:R1.2:1").unwrap(), "1-4 2-3");
    }
    #[test]
    fn a_plain_symbol_means_pads_that_face_each_other() {
        assert_eq!(pairs("1::1 2::1 3::1 4::1 5::1 6::1 7::1 8::1").unwrap(), "1-8 2-7 3-6 4-5");
        assert_eq!(pairs("1::1 2::1 3::1 4::1 5::1"), None);
        // four pads may be a shunt with two more to measure at
        assert_eq!(pairs("1::1 2::1 3::1 4::1"), None);
        assert_eq!(pairs("1::1 2::1 3::2 4::2").unwrap(), "1-2 3-4");
    }
    #[test]
    fn a_common_pad_is_an_end_of_every_resistor() {
        let pin = |(number, function): (&str, &str)| Pin { number: number.into(), function: function.into(), ..Pin::default() };
        let pins = [("1", "common"), ("2", "R1"), ("3", "R2")].map(pin).to_vec();
        let (ends, _) = of(&Component { pins, ..Component::default() }).unwrap();
        assert_eq!(ends.into_iter().map(|(pad, end)| pad + "=" + &end).collect::<Vec<_>>(), ["1=COM", "2=1.1", "3=2.1"]);
    }
}
