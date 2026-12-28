//! Modules that are boards of their own: a Raspberry Pi Pico, an Arduino Nano. Their entry in the library lists the parts they are
//! made of (`[[inside]]`), and here these take their place on the board: "U5/U1", "U5/J1". They are found in the library, measured,
//! pressed and plugged into like every other part. The module stays as well, with its pads and nothing behind them.
//!
//! What hangs on a pad of the module is on the net that the pad is on, so a pad that is cut off leaves the inside alone, as it
//! does on a bench. Nets that never leave the module are called "U5/NAME".
use crate::identify;
use crate::netlist::{Component, Pin};
use crate::wiring::Wiring;
use anyhow::{Result, bail};
use library::{Inside, Library};
use std::collections::BTreeMap;

/// Between the module and its part.
pub(crate) const MARK: char = '/';
/// The model that such an entry names.
pub(crate) const MODULE: &str = "Module";

/// The module that a part sits in, and its name there.
pub fn split(reference: &str) -> Option<(&str, &str)> {
    reference.split_once(MARK)
}

/// The parts of the module if the component is one: nothing else has to be read from the library than what recognises it.
fn parts_of<'a>(library: &'a Library, component: &Component) -> Option<(&'a [Inside], BTreeMap<String, Vec<usize>>)> {
    let may_be = library.ways(identify::ids(component)).any(|way| library.head_of(way).model == MODULE);
    if !may_be {
        return None;
    }
    let identified = identify::identify(library, component);
    let part = identified.part.filter(|part| part.model == MODULE)?;
    let entry = library.entry(&identified.coverage.entry)?;
    let mut pads: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, pin) in part.pins.iter().enumerate() {
        pads.entry(pin.name.clone()).or_default().push(index);
    }
    Some((&entry.inside, pads))
}

/// Puts the parts of every module on the board beside it.
pub fn expand(library: &Library, wiring: &mut Wiring) -> Result<()> {
    for index in 0..wiring.components.len() {
        let component = wiring.components[index].clone();
        let Some((inside, pads)) = parts_of(library, &component) else { continue };
        let module = &component.reference;
        // pads with the same name are one conductor in the module
        let mut nets: BTreeMap<String, String> = BTreeMap::new();
        for (name, pins) in &pads {
            let mut net: Option<String> = None;
            for pin in pins {
                let Some(own) = wiring.components[index].pins[*pin].net.clone() else { continue };
                net = Some(net.map_or_else(|| own.clone(), |first| wiring.merge(&first, &own)));
            }
            if let Some(net) = net {
                nets.insert(name.clone(), net);
            }
        }
        for part in inside {
            let mut pins = Vec::new();
            for (role, name) in &part.wires {
                if name.is_empty() {
                    pins.push(Pin { number: role.clone(), function: role.clone(), ..Pin::default() });
                    continue;
                }
                // a merge above may have renamed it
                let net = nets.entry(name.clone()).or_insert_with(|| format!("{module}{MARK}{name}")).clone();
                let net = wiring.net(&net).unwrap_or(net);
                if !wiring.nets.contains(&net) {
                    wiring.nets.push(net.clone());
                }
                pins.push(Pin { number: role.clone(), function: role.clone(), net: Some(net), ..Pin::default() });
            }
            let reference = format!("{module}{MARK}{}", part.reference);
            if wiring.components.iter().any(|other| other.reference == reference) {
                bail!("{reference} is there twice: the entry of {module} in the library lists it more than once");
            }
            let part = Component {
                reference,
                value: part.value.clone(),
                footprint: part.footprint.clone(),
                symbol: part.symbol.clone(),
                description: String::new(),
                fields: BTreeMap::new(),
                fitted: component.fitted,
                pins,
            };
            if parts_of(library, &part).is_some() {
                bail!("{} is a module too, but a module inside of a module cannot be simulated", part.reference);
            }
            wiring.components.push(part);
        }
    }
    Ok(())
}
