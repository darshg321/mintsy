//! Supplies: what their capacitors stand.
use crate::circuit::{Class, Role};
use crate::{Area, Basis, Board, Place, Remark, Sure, Verdict};
use kicad::layout::Pad;

pub fn look(board: &Board, out: &mut Vec<Remark>) {
    ratings(board, out);
}

/// Voltage across a capacitor when the board is on, as far as it is known.
fn across(board: &Board, pads: &[Pad]) -> Option<f64> {
    let volts = |pad: &Pad| match board.circuit.net(pad.net)?.role {
        Role::Ground => Some(0.0),
        _ => board.circuit.net(pad.net)?.volts,
    };
    let mut known = pads.iter().filter(|pad| pad.layers != 0).filter_map(volts);
    Some((known.next()? - known.next()?).abs())
}

/// What the capacitors stand, against what is across them.
fn ratings(board: &Board, out: &mut Vec<Remark>) {
    /// The smallest usual rating is 6.3 V, which is enough up to here.
    const LOW: f64 = 5.1;
    /// Part of the rating that a supply may use: spikes and plugging in take the rest.
    const SHARE: f64 = 0.8;
    // voltage and place; voltage over the rating, the rating, and place
    let mut silent: Vec<(f64, Place)> = Vec::new();
    let mut tight: Vec<(f64, f64, Place)> = Vec::new();
    for (index, part) in board.fitted().filter(|(index, _)| board.circuit.classes[*index] == Class::Capacitor) {
        let pads = board.layout.pads_of(index);
        let Some(volts) = across(board, pads).filter(|volts| *volts > LOW) else { continue };
        let nets = pads.iter().filter_map(|pad| board.net(pad.net)).collect();
        let place = Place { nets, value: Some((volts * 100.0).round() / 100.0), ..crate::making::place(board, index) };
        match board.circuit.value(part, "volts_max") {
            Some(rating) if volts > rating * SHARE => tight.push((volts / rating, rating, place)),
            Some(_) => {}
            None => silent.push((volts, place)),
        }
    }
    if !tight.is_empty() {
        tight.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (share, rating, _) = tight[0];
        let volts = tight[0].2.value.unwrap_or(0.0);
        let verdict = if share > 1.0 { Verdict::Serious } else { Verdict::Worth };
        let title = format!("Capacitors rated close to or below their voltage: {}", tight.len());
        let why = format!(
            "One for {rating} V has {volts:.1} V across it. Plugging in and load steps go above that, and a ceramic capacitor that breaks down \
             is a short; near its rating it also has lost most of its capacitance."
        );
        let places = tight.into_iter().map(|(.., place)| place).collect();
        out.push(
            Remark::new("capacitor-rating", Area::Supplies, verdict, title, why)
                .found("voltage over the rating, the worst", (share * 100.0).round(), "%")
                .counts("usual limit", SHARE * 100.0, "%")
                .improve("Take parts with at least one and a half times the voltage.")
                .sure(Sure::Likely, Basis::Datasheet)
                .source(
                    "rating from the value or the fields of the part; usual derating, NASA EEE-INST-002 asks for even more room",
                )
                .places(places),
        );
    }
    if !silent.is_empty() {
        silent.sort_by(|a, b| b.0.total_cmp(&a.0));
        let highest = silent[0].0;
        let title = format!("Capacitors that do not say what voltage they stand: {}", silent.len());
        let why = format!(
            "They have up to {highest:.1} V across them, and the schematic does not say what they must stand. Whoever orders the parts can pick \
             one for 6.3 V, which is usual for small sizes."
        );
        out.push(
            Remark::new("capacitor-rating-missing", Area::Supplies, Verdict::Minor, title, why)
                .found("highest voltage across one of them", highest, "V")
                .improve("Write the voltage into the value (\"100nF 16V\") or a field, and check the parts list against it.")
                .sure(Sure::Certain, Basis::Drawing)
                .places(silent.into_iter().map(|(_, place)| place).collect()),
        );
    }
}
