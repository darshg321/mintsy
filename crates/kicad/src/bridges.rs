//! Copper of a footprint that joins its own pads: solder jumpers that are closed when the board is made, net ties, shunts with extra
//! pads to measure at. It is part of the component, so it is no short between two nets.
use crate::copper::{self, Islands};
use crate::identify;
use crate::netlist::{Component, Netlist};
use crate::pcb::{Pcb, What};
use library::Library;
use std::collections::BTreeSet;

/// A footprint with more pads than this and without the mark of a net tie is a chip or a connector: copper across its pads is a mistake.
const JUMPER_PADS: usize = 3;

/// Pads of one footprint that its own copper joins, though they are on different nets.
#[derive(Debug)]
pub struct Bridge {
    pub reference: String,
    /// Places in `Pcb::pads`, one for each pad number.
    pub pads: Vec<usize>,
    /// `KiCad` was told that the footprint is a net tie.
    declared: bool,
    /// The items that touch, and where.
    contacts: Vec<((usize, usize), (f64, f64))>,
}

/// Looks at the items of the footprint that was read last, from `first` on, and marks those that belong to a bridge.
pub fn find(pcb: &mut Pcb, first: usize, reference: &str, declared: bool) {
    let items = &pcb.items[first..];
    let has_drawing = items.iter().any(|item| item.what == What::Drawing);
    let nets: BTreeSet<&str> = items.iter().filter(|item| item.pad.is_some()).map(|item| item.net.as_str()).collect();
    if !(has_drawing || declared) || nets.len() < 2 {
        return;
    }
    let number = |at: usize| pcb.items[at].pad.map(|pad| pcb.pads[pad].number.as_str());
    let numbers: BTreeSet<&str> = (first..pcb.items.len()).filter_map(number).collect();
    if !declared && numbers.len() > JUMPER_PADS {
        return;
    }
    // the groups of copper that hang together
    let mut group: Vec<usize> = (0..items.len()).collect();
    let mut contacts = Vec::new();
    for a in 0..items.len() {
        for b in a + 1..items.len() {
            let Some(at) = copper::touching(&items[a], &items[b]) else { continue };
            contacts.push(((first + a, first + b), at));
            let (keep, drop) = (group[a].min(group[b]), group[a].max(group[b]));
            group.iter_mut().filter(|own| **own == drop).for_each(|own| *own = keep);
        }
    }
    let mut found = Vec::new();
    for root in 0..group.len() {
        let members: Vec<usize> = (0..group.len()).filter(|at| group[*at] == root).map(|at| first + at).collect();
        let mut pads: Vec<usize> = members.iter().filter_map(|at| pcb.items[*at].pad).collect();
        let nets: BTreeSet<Option<&str>> = pads.iter().map(|pad| pcb.pads[*pad].net.as_deref()).collect();
        if nets.len() < 2 {
            continue;
        }
        let mut seen = BTreeSet::new();
        pads.retain(|pad| seen.insert(pcb.pads[*pad].number.clone()));
        let contacts = contacts.iter().filter(|((a, _), _)| members.contains(a)).copied().collect();
        found.push((members, Bridge { reference: reference.to_owned(), pads, declared, contacts }));
    }
    for (members, bridge) in found {
        for at in members {
            pcb.items[at].bridge = Some(pcb.bridges.len());
        }
        pcb.bridges.push(bridge);
    }
}

/// Tells the components which of their pads are joined. Where a part is something else than a jumper, a resistor for example, the
/// copper across it is a short after all.
pub fn settle(library: &Library, netlist: &mut Netlist, pcb: &Pcb, islands: &mut Islands) {
    for bridge in &pcb.bridges {
        let part = netlist.components.iter_mut().find(|component| component.reference == bridge.reference);
        let by_design = part.is_some_and(|component| {
            component.bridged.push(bridge.pads.iter().map(|pad| pcb.pads[*pad].number.clone()).collect());
            let is_meant = bridge.declared || is_jumper(library, component);
            if !is_meant {
                component.bridged.pop();
            }
            is_meant
        });
        if !by_design && !bridge.declared {
            islands.short(&bridge.contacts);
        }
    }
}

/// The model of this component joins the pads by itself.
pub fn is_jumper(library: &Library, component: &Component) -> bool {
    identify::identify(library, component).part.is_some_and(|part| match part.model.as_str() {
        "Switch" => part.params.get("closed").and_then(serde_json::Value::as_bool) == Some(true),
        "Selector" => true,
        _ => false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::copper::compare;

    /// A footprint with pads of 1 mm, 2 mm apart, each on a net of its own, /N1, /N2.. `line` is copper from x = 0 to there.
    fn board(reference: &str, value: &str, pads: usize, line: Option<f64>, extra: &str) -> String {
        let nets: String = (1..=pads).map(|n| format!(r#"(net {n} "/N{n}")"#)).collect();
        let pad = |n: usize| {
            let x = (n - 1) * 2;
            format!(r#"(pad "{n}" smd rect (at {x} 0) (size 1 1) (layers "F.Cu") (net {n} "/N{n}"))"#)
        };
        let pads: String = (1..=pads).map(pad).collect();
        let line = line.map_or(String::new(), |x| {
            format!(r#"(fp_line (start 0 0) (end {x} 0) (stroke (width 0.2) (type solid)) (layer "F.Cu"))"#)
        });
        format!(
            r#"(kicad_pcb (version 20241229) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 "") {nets}
            (footprint "x:own" (layer "F.Cu") (at 10 10) (property "Reference" "{reference}" (at 0 0))
              (property "Value" "{value}" (at 0 0)) {line} {pads} {extra}))"#
        )
    }
    /// Shorts found, and the component as the simulation gets it.
    fn look(text: &str) -> (usize, Component) {
        linked::register();
        let library = Library::built_in().unwrap();
        let pcb = Pcb::parse(text).unwrap();
        let mut netlist = pcb.netlist();
        let mut islands = Islands::find(&pcb);
        settle(library, &mut netlist, &pcb, &mut islands);
        (compare(&netlist, &pcb, &mut islands).shorts, netlist.components.remove(0))
    }
    fn model(component: &Component) -> (String, serde_json::Value) {
        let part = identify::identify(Library::built_in().unwrap(), component).part.unwrap();
        (part.model, part.params.into())
    }

    #[test]
    fn a_jumper_closed_by_its_own_copper_is_no_short() {
        let (shorts, jumper) = look(&board("J18", "", 2, Some(2.0), ""));
        assert_eq!(shorts, 0);
        let (model, params) = model(&jumper);
        assert_eq!((model.as_str(), &params["closed"]), ("Switch", &true.into()));
        // the same one without the copper is open: whatever it is, nothing joins its pads
        let (shorts, jumper) = look(&board("J18", "", 2, Some(0.6), ""));
        assert_eq!((shorts, jumper.bridged.len()), (0, 0));
    }

    #[test]
    fn a_jumper_with_three_pads_is_closed_on_the_side_with_copper() {
        let (shorts, jumper) = look(&board("JP1", "", 3, Some(2.0), ""));
        assert_eq!(shorts, 0);
        let (model, params) = model(&jumper);
        assert_eq!((model.as_str(), &params["position"]), ("Selector", &1.into()));
    }

    #[test]
    fn copper_across_a_resistor_or_a_chip_is_a_short() {
        assert_eq!(look(&board("R7", "10k", 2, Some(2.0), "")).0, 1);
        assert_eq!(look(&board("U7", "NE555", 8, Some(2.0), "")).0, 1);
        // an "R" that is only the drawing of a closed jumper
        assert_eq!(look(&board("R28", "SHORT", 2, Some(2.0), "")).0, 0);
    }

    /// A shunt with pads to measure at (2, 3) inside of those for the current (1, 4), as `KiCad` 7 and later mark it. The
    /// tracks of the measuring pads run over the edge of the large ones.
    #[test]
    fn measuring_pads_belong_to_the_pads_around_them() {
        let pad = |n: usize, x: f64, size: f64| {
            format!(r#"(pad "{n}" smd rect (at {x} 0) (size {size} 1) (layers "F.Cu") (net {n} "/N{n}"))"#)
        };
        let text = format!(
            r#"(kicad_pcb (version 20241229) (layers (0 "F.Cu" signal) (2 "B.Cu" signal)) (net 0 "") (net 1 "/N1") (net 2 "/N2")
            (net 3 "/N3") (net 4 "/N4")
            (footprint "x:shunt" (layer "F.Cu") (at 10 10) (property "Reference" "R42" (at 0 0)) (property "Value" "20m" (at 0 0))
              (net_tie_pad_groups "1, 2" "3, 4") {} {} {} {})
            (segment (start 9.55 10) (end 9.55 14) (width 0.4) (layer "F.Cu") (net 2)))"#,
            pad(1, -1.0, 1.0),
            pad(2, -0.5, 0.2),
            pad(3, 0.5, 0.2),
            pad(4, 1.0, 1.0)
        );
        let (shorts, shunt) = look(&text);
        assert_eq!(shorts, 0);
        assert_eq!(shunt.bridged, [["1", "2"], ["3", "4"]]);
        let netlist =
            Netlist { nets: ["/N1", "/N2", "/N3", "/N4"].map(String::from).into(), components: vec![shunt], notes: vec![] };
        let mut wiring = crate::wiring::Wiring::new(netlist, [].into());
        wiring.join_bridged(Library::built_in().unwrap());
        assert_eq!(wiring.nets.len(), 2, "{:?}", wiring.nets);
    }
}
