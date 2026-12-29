//! The schematic as `KiCad` exports it: components, their pins and the nets joining them.
use crate::{sch, sexpr};
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Component {
    pub reference: String,
    pub value: String,
    pub footprint: String,
    /// Symbol library id, e.g. "Device:R".
    pub symbol: String,
    pub description: String,
    pub fields: BTreeMap<String, String>,
    /// False for "do not populate" and for symbols kept off the board.
    pub fitted: bool,
    pub pins: Vec<Pin>,
    /// Numbers of pads that the footprint joins with copper of its own.
    pub bridged: Vec<Vec<String>>,
    /// Pads of the anode and the cathode, if its symbol is drawn as a diode: the triangle points to the bar.
    pub arrow: Option<[String; 2]>,
    /// The same from its footprint, where that has a mark.
    pub marks: Option<[String; 2]>,
    /// Where the pads of a small footprint are, in millimetres from its middle and before it is turned.
    pub places: BTreeMap<String, (f64, f64)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Pin {
    pub number: String,
    /// Pin name from the symbol, without the "_12" pad suffix `KiCad` adds. May be empty.
    pub function: String,
    /// Electrical type from the symbol, e.g. `power_in`.
    pub kind: String,
    pub net: Option<String>,
    /// Unit of the symbol it is drawn on, 0 when that is not known or it is on all of them.
    pub unit: u32,
}

#[derive(Debug, Clone, Default)]
pub struct Netlist {
    pub nets: Vec<String>,
    pub components: Vec<Component>,
    /// What is missing in the files, or was not understood.
    pub notes: Vec<String>,
}

impl Netlist {
    /// From a `.kicad_sch` with its sheets, or from a `.net` file that `KiCad` has exported.
    pub fn load(path: &Path) -> Result<Self> {
        Self::load_variant(path, None)
    }

    /// One of the design variants that `KiCad` 10 and later know.
    pub fn load_variant(path: &Path, variant: Option<&str>) -> Result<Self> {
        if path.extension().is_none_or(|extension| extension != "net") {
            return sch::read(path, variant);
        }
        if let Some(variant) = variant {
            bail!("an exported netlist has no variants, so there is no '{variant}' in {}", path.display());
        }
        let text = host::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("cannot understand the netlist of {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let tree = sexpr::parse(text)?;
        let root = tree.root();
        if root.name() != "export" {
            bail!("not a KiCad netlist (starts with '{}')", root.name());
        }
        let components: Vec<Component> =
            root.child("components").into_iter().flat_map(|list| list.children("comp")).map(component).collect();
        let index: BTreeMap<&str, usize> =
            components.iter().enumerate().map(|(at, component)| (component.reference.as_str(), at)).collect();
        let mut nets = Vec::new();
        for net in root.child("nets").into_iter().flat_map(|list| list.children("net")) {
            let pins = net.children("node").filter_map(|node| {
                let (reference, number) = (node.text("ref")?, node.text("pin")?);
                let exported = node.text("pinfunction").unwrap_or_default();
                let function = without_pad(exported, number);
                let kind = node.text("pintype").unwrap_or_default().trim_end_matches("+no_connect").to_owned();
                let pin = Pin { number: number.to_owned(), function: function_name(function), kind, ..Pin::default() };
                Some((*index.get(reference)?, pin))
            });
            nets.push((net.text("name").unwrap_or_default().to_owned(), pins.collect()));
        }
        Ok(Self::assemble(components, nets))
    }

    /// Gives the components their pins. `nets` has the component and pin of each end, in the order of `KiCad`.
    pub fn assemble(mut components: Vec<Component>, nets: Vec<(String, Vec<(usize, Pin)>)>) -> Self {
        let mut names = Vec::new();
        for (name, pins) in nets {
            // KiCad names the net of a lone pin with a no-connect flag "unconnected-(...)"
            let ends: BTreeSet<(usize, &str)> = pins.iter().map(|(part, pin)| (*part, pin.number.as_str())).collect();
            let connected = !(name.starts_with("unconnected-") && ends.len() < 2);
            for (part, mut pin) in pins {
                let Some(component) = components.get_mut(part) else { continue };
                pin.net = connected.then(|| name.clone());
                match component.pins.iter_mut().find(|other| other.number == pin.number) {
                    None => component.pins.push(pin),
                    // the same pad drawn on several units, and only one of them is wired up
                    Some(other) if !is_named(other.net.as_deref()) && is_named(pin.net.as_deref()) => *other = pin,
                    Some(_) => {}
                }
            }
            if connected {
                names.push(name);
            }
        }
        for component in &mut components {
            component.pins.sort_by_cached_key(|pin| natural_key(&pin.number));
        }
        components.sort_by_cached_key(|component| natural_key(&component.reference));
        Self { nets: names, components, notes: Vec::new() }
    }
}

/// Whether somebody gave the net its name. `KiCad` makes up names like "Net-(R1-Pad2)" for the others.
fn is_named(net: Option<&str>) -> bool {
    net.is_some_and(|net| !net.starts_with("unconnected-(") && !net.starts_with("Net-("))
}

fn component(node: sexpr::Node) -> Component {
    let text = |name| node.text(name).unwrap_or_default().to_owned();
    let source = node.child("libsource");
    let from_library = |name| source.and_then(|source| source.text(name)).unwrap_or_default();
    let fields = node.child("fields").into_iter().flat_map(|list| list.children("field"));
    let has_property = |name| node.children("property").any(|property| property.text("name") == Some(name));
    let value = text("value");
    Component {
        reference: text("ref"),
        value: if value == "~" { String::new() } else { value },
        footprint: text("footprint"),
        symbol: format!("{}:{}", from_library("lib"), from_library("part")),
        description: node.text("description").unwrap_or_else(|| from_library("description")).to_owned(),
        fields: fields
            .filter_map(|field| Some((field.text("name")?.to_owned(), field.arg(1)?.to_owned())))
            .filter(|(_, value)| !value.is_empty())
            .collect(),
        fitted: !has_property("dnp") && !has_property("exclude_from_board"),
        ..Component::default()
    }
}

/// `KiCad` 9 and later export "PA5" on pad 21 as "`PA5_21`".
pub fn without_pad<'a>(exported: &'a str, number: &str) -> &'a str {
    exported.strip_suffix(number).and_then(|name| name.strip_suffix('_')).unwrap_or(exported)
}

/// Name of a pin as people read it.
pub fn function_name(name: &str) -> String {
    let name = name.replace("{slash}", "/");
    if name == "~" { String::new() } else { name }
}

/// Sorts "C2" before "C10".
pub fn natural_key(text: &str) -> Vec<(String, u64)> {
    let mut key = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let digits = rest.find(|c: char| c.is_ascii_digit()).unwrap_or(rest.len());
        let (word, tail) = rest.split_at(digits);
        let end = tail.find(|c: char| !c.is_ascii_digit()).unwrap_or(tail.len());
        let (number, tail) = tail.split_at(end);
        key.push((word.to_owned(), number.parse().unwrap_or(0)));
        rest = tail;
    }
    key
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Two resistors, a chip with a no-connect, an unfitted part and a hole.
    pub const SAMPLE: &str = r#"(export (version "E")
      (components
        (comp (ref "R10") (value "10K") (footprint "Resistor_SMD:R_0402") (libsource (lib "Device") (part "R") (description "Resistor")))
        (comp (ref "R2") (value "~") (libsource (lib "Device") (part "R")) (property (name "dnp")))
        (comp (ref "U1") (value "BMP280") (footprint "x:LGA-8_L2.5-W2.0") (fields (field (name "MPN") "BMP280") (field (name "Datasheet")))
          (libsource (lib "easyeda2kicad") (part "BMP280")))
        (comp (ref "H1") (value "MountingHole") (libsource (lib "Mechanical") (part "MountingHole"))))
      (nets
        (net (code "1") (name "GND") (node (ref "R10") (pin "2") (pintype "passive")) (node (ref "U1") (pin "1") (pinfunction "GND_1") (pintype "power_in")))
        (net (code "2") (name "/SDA") (node (ref "R10") (pin "1")) (node (ref "U1") (pin "3") (pinfunction "SDI_3")))
        (net (code "3") (name "unconnected-(U1-SDO-Pad5)") (node (ref "U1") (pin "5") (pinfunction "SDO_5") (pintype "unspecified+no_connect")))))"#;

    #[test]
    fn reads_components_pins_and_nets() {
        let netlist = Netlist::parse(SAMPLE).unwrap();
        let order: Vec<_> = netlist.components.iter().map(|c| c.reference.as_str()).collect();
        assert_eq!(order, ["H1", "R2", "R10", "U1"]);
        assert_eq!(netlist.nets, ["GND", "/SDA"]);
        let chip = &netlist.components[3];
        assert_eq!(chip.symbol, "easyeda2kicad:BMP280");
        assert_eq!(chip.fields.get("MPN").map(String::as_str), Some("BMP280"));
        assert!(!chip.fields.contains_key("Datasheet"));
        let pins: Vec<_> = chip.pins.iter().map(|p| (p.number.as_str(), p.function.as_str(), p.net.as_deref())).collect();
        assert_eq!(pins, [("1", "GND", Some("GND")), ("3", "SDI", Some("/SDA")), ("5", "SDO", None)]);
        assert_eq!(chip.pins[2].kind, "unspecified");
        assert!(!netlist.components[1].fitted && netlist.components[1].value.is_empty());
    }

    #[test]
    fn strips_only_the_pad_suffix() {
        for (exported, pad, name) in
            [("VCAP_1_31", "31", "VCAP_1"), ("VCAP_1", "31", "VCAP_1"), ("PC1", "1", "PC1"), ("CS{slash}DAT3_2", "2", "CS/DAT3")]
        {
            assert_eq!(function_name(without_pad(exported, pad)), name);
        }
    }

    #[test]
    fn a_pad_on_several_units_takes_the_net_somebody_named() {
        let part = Component { reference: "U1".into(), ..Component::default() };
        let pin = || (0, Pin { number: "8".into(), ..Pin::default() });
        let nets = ["unconnected-(U1B-V+-Pad8)", "vcc", "zero"].map(|name| (name.to_owned(), vec![pin()]));
        let netlist = Netlist::assemble(vec![part], nets.into());
        assert_eq!(netlist.components[0].pins[0].net.as_deref(), Some("vcc"));
    }

    #[test]
    fn refuses_other_files() {
        assert!(Netlist::parse("(kicad_sch (version 1))").is_err());
    }
}
