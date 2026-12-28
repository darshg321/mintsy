//! Currents: what warms the copper, and what voltage it costs.
use crate::circuit::Role;
use crate::numbers::Numbers;
use crate::{Area, Place, Remark, Verdict};
use physics::Unit;
use physics::direct::Network;
use physics::heat::Conductor;
use std::collections::BTreeMap;

/// Currents below this warm nothing on any board.
const SMALL: f64 = 0.02;
/// Rise of a trace that designers allow it; IPC-2152 has its curves from 1 to 100 K.
pub const WARM: f64 = 20.0;
/// With 50 °C around it this comes to the temperature that usual FR-4 stands for years (its RTI is 130 °C).
const HOT: f64 = 70.0;
/// Part of a supply that its copper may take; chips allow 5 to 10 % for everything together.
pub const DROP: f64 = 0.02;

pub fn look(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    // rise, amperes, what is asked of the conductor, place
    let mut warm: Vec<(f64, f64, Place)> = Vec::new();
    // share of the supply, volts, place
    let mut drops: Vec<(f64, f64, Place)> = Vec::new();
    // supplies with a part whose current nobody knows: nothing good can be said about them
    let mut open = 0;
    let mut looked = 0;
    for (id, net) in board.circuit.nets.iter().enumerate().filter(|(_, net)| net.role != Role::Ground) {
        // a supply as it is at full work, other lines as they were measured
        let currents: Vec<(usize, f64)> = if net.role == Role::Supply {
            let measured = net.pads.iter().map(|pad| (*pad, numbers.amps(*pad))).filter(|(_, amps)| *amps > 1e-4);
            let mut loads: BTreeMap<usize, f64> = measured.collect();
            let demand = numbers.demand(id);
            open += usize::from(!demand.unknown.is_empty());
            for (pad, amps) in demand.loads.iter().copied() {
                loads.entry(pad).and_modify(|own| *own = own.max(amps)).or_insert(amps);
            }
            loads.into_iter().map(|(pad, amps)| (pad, -amps)).collect()
        } else {
            net.pads.iter().map(|pad| (*pad, -numbers.amps(*pad))).filter(|(_, amps)| amps.abs() > 1e-4).collect()
        };
        let most = currents.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)).filter(|(_, amps)| *amps > 0.0);
        let Some(source) = most.map(|(pad, _)| pad).or_else(|| numbers.source(id)) else { continue };
        let total: f64 = currents.iter().map(|(_, amps)| (-amps).max(0.0)).sum();
        if total < SMALL {
            continue;
        }
        let network = Network::new(numbers.copper, id);
        let Some(direct) = network.from_pad(source) else { continue };
        let currents: Vec<(usize, f64)> = currents.into_iter().filter(|(pad, _)| direct.is_connected(*pad)).collect();
        let flow = direct.flow(&currents);
        looked += 1;
        let place = |at| Place { nets: vec![board.layout.nets[id].clone()], ..Place::at(at) };
        for own in flow.tracks.iter().filter(|own| own.amps.abs() > SMALL) {
            let track = &board.layout.tracks[own.track];
            let rise = numbers.copper.rise(Conductor::Track(own.track), own.amps.abs()).value;
            warm.push((
                rise,
                own.amps.abs(),
                Place { layer: board.layer_name(track.layer), ..place(track.start.middle(track.end)) },
            ));
        }
        for own in flow.vias.iter().filter(|own| own.amps.abs() > SMALL) {
            let rise = numbers.copper.rise(Conductor::Via(own.via), own.amps.abs()).value;
            warm.push((rise, own.amps.abs(), place(board.layout.vias[own.via].at)));
        }
        if let Some(volts) = net.volts.filter(|volts| volts.abs() > 0.5).filter(|_| net.role == Role::Supply) {
            for (pad, drop) in flow.pads.iter().filter(|(pad, _)| currents.iter().any(|(own, amps)| own == pad && -amps > 0.005))
            {
                let own = &board.layout.pads[*pad];
                let spot = Place {
                    parts: vec![board.pad_name(own)],
                    value: Some((drop.value.abs() * 1e4).round() / 1e4),
                    ..place(own.at)
                };
                drops.push((drop.value.abs() / volts.abs(), drop.value.abs(), spot));
            }
        }
    }
    let (sure, basis) = numbers.basis();
    let how = numbers.currents();
    if looked == 0 {
        return;
    }
    let known = if open > 0 { ", as far as the currents are known" } else { "" };
    warm.sort_by(|a, b| b.0.total_cmp(&a.0));
    if let Some((rise, amps, worst)) = warm.first() {
        let count = warm.iter().filter(|(rise, ..)| *rise > WARM).count();
        let verdict = if *rise > HOT {
            Verdict::Serious
        } else if count > 0 {
            Verdict::Worth
        } else {
            Verdict::Fine
        };
        let (title, why) = if count > 0 {
            (
                format!("Copper that gets warm: {rise:.0} °C above the air at the worst place"),
                format!("There {amps:.2} A flow through a narrow place; the currents are {how}."),
            )
        } else {
            (
                if *rise < 0.1 {
                    format!("The copper stays cool{known}: less than 0.1 °C warmer")
                } else {
                    format!("The copper stays cool{known}: at most {rise:.1} °C warmer")
                },
                format!(
                    "The most loaded place carries {amps:.2} A; the currents are {how}. Every trace that is wider than it needs to be is only wide."
                ),
            )
        };
        let places = warm
            .iter()
            .take(count.max(1))
            .map(|(rise, _, place)| Place { value: Some((rise * 10.0).round() / 10.0), ..place.clone() });
        let mut remark = Remark::new("copper-heat", Area::Heat, verdict, title, why)
            .found("rise of the warmest trace or via", (rise * 10.0).round() / 10.0, "K")
            .counts("allowed to a trace", WARM, "K")
            .sure(sure, basis)
            .source("IPC-2152, computed from the copper around the trace")
            .places(places.collect());
        if count > 0 {
            remark = remark.improve("Make the trace wider there, use an area, or put more vias side by side.");
        } else {
            remark.places = vec![worst.clone()];
        }
        out.push(remark);
    }
    drops.sort_by(|a, b| b.0.total_cmp(&a.0));
    let Some((share, volts, _)) = drops.first() else { return };
    let count = drops.iter().filter(|(share, ..)| *share > DROP).count();
    let shown = physics::readable(*volts, Unit::Volt);
    let (verdict, title) = if count == 0 {
        (Verdict::Fine, format!("The copper of the supplies takes at most {shown}{known}"))
    } else {
        let verdict = if *share > 2.5 * DROP { Verdict::Worth } else { Verdict::Minor };
        (verdict, format!("The copper of a supply takes {shown} on the way"))
    };
    let why = format!("That is {:.1} % of the supply at the pad that loses most; the currents are {how}.", share * 100.0);
    let mut remark = Remark::new("supply-drop", Area::Heat, verdict, title, why)
        .found("lost in the copper", (share * 1000.0).round() / 10.0, "%")
        .counts("a copper path may take", DROP * 100.0, "%")
        .sure(sure, basis)
        .source("resistance of the drawn copper at 20 °C; budget of 2 % out of the 5 to 10 % that chips allow")
        .places(drops.iter().take(count.max(1)).map(|(.., place)| place.clone()).collect());
    if count > 0 {
        remark = remark.improve("Widen the path from the source to this pad, or feed it from an area.");
    }
    out.push(remark);
}
