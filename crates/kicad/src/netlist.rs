//! The schematic as `KiCad` exports it: components, their pins and the nets joining them.
use crate::{cli, sexpr};
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

#[derive(Debug, Clone, Default)]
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
}

#[derive(Debug, Clone, Default)]
pub struct Pin {
    pub number: String,
    /// Pin name from the symbol, without the "_12" pad suffix `KiCad` adds. May be empty.
    pub function: String,
    /// Electrical type from the symbol, e.g. `power_in`.
    pub kind: String,
    pub net: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Netlist {
    pub nets: Vec<String>,
    pub components: Vec<Component>,
}

impl Netlist {
    /// From a `.kicad_sch` (through `kicad-cli`) or an exported `.net` file.
    pub fn load(path: &Path) -> Result<Self> {
        let text = if path.extension().is_some_and(|extension| extension == "net") {
            std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?
        } else {
            cli::export_netlist(path)?
        };
        Self::parse(&text).with_context(|| format!("cannot understand the netlist of {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Self> {
        let root = sexpr::parse(text)?;
        if root.name() != "export" {
            bail!("not a KiCad netlist (starts with '{}')", root.name());
        }
        let mut components: Vec<Component> =
            root.child("components").into_iter().flat_map(|list| list.children("comp")).map(component).collect();
        let index: BTreeMap<String, usize> =
            components.iter().enumerate().map(|(at, component)| (component.reference.clone(), at)).collect();

        let mut nets = Vec::new();
        for net in root.child("nets").into_iter().flat_map(|list| list.children("net")) {
            let name = net.text("name").unwrap_or_default();
            let nodes: BTreeSet<_> = net.children("node").map(|node| (node.text("ref"), node.text("pin"))).collect();
            // KiCad names the net of a lone pin with a no-connect flag "unconnected-(...)"
            let connected = !(name.starts_with("unconnected-") && nodes.len() < 2);
            if connected {
                nets.push(name.to_owned());
            }
            for node in net.children("node") {
                let (Some(reference), Some(number)) = (node.text("ref"), node.text("pin")) else { continue };
                let Some(component) = index.get(reference).and_then(|at| components.get_mut(*at)) else { continue };
                if component.pins.iter().any(|pin| pin.number == number) {
                    continue; // the same pad drawn on several units
                }
                component.pins.push(Pin {
                    number: number.to_owned(),
                    function: function_name(node.text("pinfunction").unwrap_or_default(), number),
                    kind: node.text("pintype").unwrap_or_default().trim_end_matches("+no_connect").to_owned(),
                    net: connected.then(|| name.to_owned()),
                });
            }
        }
        for component in &mut components {
            component.pins.sort_by_cached_key(|pin| natural_key(&pin.number));
        }
        components.sort_by_cached_key(|component| natural_key(&component.reference));
        Ok(Self { nets, components })
    }
}

fn component(node: &sexpr::Node) -> Component {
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
        pins: Vec::new(),
    }
}

/// `KiCad` 9 and later export "PA5" on pad 21 as "`PA5_21`".
fn function_name(exported: &str, number: &str) -> String {
    let name = exported.strip_suffix(number).and_then(|name| name.strip_suffix('_')).unwrap_or(exported);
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
        assert_eq!(function_name("VCAP_1_31", "31"), "VCAP_1");
        assert_eq!(function_name("VCAP_1", "31"), "VCAP_1");
        assert_eq!(function_name("PC1", "1"), "PC1");
        assert_eq!(function_name("CS{slash}DAT3_2", "2"), "CS/DAT3");
    }

    #[test]
    fn refuses_other_files() {
        assert!(Netlist::parse("(kicad_sch (version 1))").is_err());
    }
}
