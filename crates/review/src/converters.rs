//! Switching converters: the loop from the chip through its input capacitor, in which the current jumps with every cycle.
use crate::circuit::{Class, Role};
use crate::numbers::Numbers;
use crate::{Area, Basis, Place, Remark, Sure, Verdict};
use kicad::layout::NetId;
use physics::rail::Member;
use physics::supply::{Placed, Supplies};

/// How fast integrated switches turn on, in seconds.
const SWITCH: f64 = 5e-9;
/// Part of the input voltage that may ring on top of it.
const RING: f64 = 0.3;

/// A coil on a line of its own with a chip makes that a converter; one in a supply is a filter.
pub fn is_converter(numbers: &Numbers, part: usize) -> bool {
    let board = numbers.board;
    board.layout.parts[part].pad_range().any(|pad| {
        let net = board.circuit.net(board.layout.pads[pad].net).filter(|net| net.role == Role::Signal && net.pads.len() < 8);
        net.is_some_and(|net| net.pads.iter().any(|other| numbers.class(*other) == Class::Inductor))
    })
}

pub fn look(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    let Some(supplies) = numbers.supplies() else { return };
    for (index, _) in board.fitted().filter(|(index, _)| board.circuit.classes[*index] == Class::Chip) {
        let pads = board.layout.parts[index].pad_range();
        if !is_converter(numbers, index) {
            continue;
        }
        let ground = pads.clone().find(|pad| board.layout.pads[*pad].net == numbers.ground);
        let supply = pads.clone().filter(|pad| board.circuit.role(board.layout.pads[*pad].net) == Some(Role::Supply));
        // the input is the supply with the highest voltage at the chip
        let volts = |pad: &usize| board.circuit.net(board.layout.pads[*pad].net).and_then(|net| net.volts).unwrap_or(0.0);
        let Some((input, ground)) = supply.max_by(|a, b| volts(a).total_cmp(&volts(b))).zip(ground) else { continue };
        let Some(net) = board.layout.pads[input].net else { continue };
        if let Some((henry, capacitor)) = nearest(numbers, supplies, net, input, ground) {
            out.extend(remark(numbers, index, net, volts(&input), henry, capacitor));
        }
    }
}

/// The smallest loop through a capacitor of the input, in henries with the capacitor itself.
fn nearest(numbers: &Numbers, supplies: &Supplies, net: NetId, input: usize, ground: usize) -> Option<(f64, usize)> {
    let layout = &numbers.board.layout;
    let load = Member::Load { farad: 1e-9, ohms: 0.1, henry: 1e-9 };
    let mut placed = vec![Placed { supply: input, ground, member: load }];
    // the one with the smallest loop is among the nearest
    let away = |pad: usize| layout.pads[pad].at.distance(layout.pads[input].at);
    let pads = numbers.board.circuit.nets[net].pads.iter().copied().filter(|pad| numbers.class(*pad) == Class::Capacitor);
    let mut pads: Vec<usize> = pads.filter(|pad| away(*pad) < 25.0).collect();
    pads.sort_by(|a, b| away(*a).total_cmp(&away(*b)));
    for pad in pads.into_iter().take(5) {
        let other = layout.part_of(&layout.pads[pad]).pad_range().find(|other| layout.pads[*other].net == numbers.ground);
        if let Some(ground) = other {
            placed.push(Placed { supply: pad, ground, member: load });
        }
    }
    let loops = supplies.loops(net, &placed);
    let found = loops.into_iter().enumerate().skip(1).filter_map(|(at, own)| Some((own?.inductance.value, placed[at].supply)));
    // the body of the capacitor adds about half a nanohenry
    found.min_by(|a, b| a.0.total_cmp(&b.0)).map(|(henry, pad)| (henry + 0.5e-9, pad))
}

fn remark(numbers: &Numbers, chip: usize, net: NetId, volts: f64, henry: f64, capacitor: usize) -> Option<Remark> {
    let board = numbers.board;
    let name = board.part_name(&board.layout.parts[chip]);
    let known = board.circuit.known.get(&board.layout.parts[chip].reference);
    let most = known.and_then(|known| known.params.get("amps_max")).and_then(serde_json::Value::as_f64);
    let demand = numbers.demand(net);
    let drawn = || {
        let pads = board.layout.parts[chip].pad_range();
        let own: f64 = demand.loads.iter().filter(|(pad, _)| pads.contains(pad)).map(|(_, amps)| amps).sum();
        (own > 0.0 && !(demand.unknown.contains(&chip) || demand.through.contains(&chip))).then_some(own)
    };
    let place_of = |pad: usize| board.part_name(board.layout.part_of(&board.layout.pads[pad]));
    if volts <= 0.0 {
        numbers.silent.borrow_mut().push(format!(
            "whether the input capacitor of converter {name} stands near enough: the loop through {} has {:.1} nH, but nobody knows the voltage of {}",
            place_of(capacitor),
            henry * 1e9,
            board.layout.nets[net]
        ));
        return None;
    }
    // what flows in the coil, which jumps in the loop, is no less than what the input gives
    let Some(amps) = most.or_else(drawn) else {
        let until = RING * volts * SWITCH / henry;
        let part = place_of(capacitor);
        numbers.silent.borrow_mut().push(format!(
            "whether the input capacitor of converter {name} stands near enough: the loop through {part} has {:.1} nH, which is enough for {} \
             switched at once; how much {name} switches is not known",
            henry * 1e9,
            physics::readable(until, physics::Unit::Ampere)
        ));
        return None;
    };
    let ring = henry * amps / SWITCH;
    let share = ring / volts;
    let capacitor = board.part_name(board.layout.part_of(&board.layout.pads[capacitor]));
    let place = crate::making::place(board, chip);
    let place = Place { parts: vec![name.clone(), capacitor.clone()], ..place };
    let matters = share > RING;
    let title = if matters {
        format!("The input capacitor of converter {name} is far away")
    } else {
        format!("Converter {name} has its input capacitor near")
    };
    let why = format!(
        "The loop through {capacitor} has {:.1} nH. When {amps} A jump there within {:.0} ns, {ring:.1} V ring on top of the {volts:.1} V at \
         its input, with every cycle.",
        henry * 1e9,
        SWITCH * 1e9
    );
    let verdict = if matters { Verdict::Worth } else { Verdict::Fine };
    let remark = Remark::new("converter-loop", Area::Supplies, verdict, title, why)
        .found("ringing over the input voltage", (share * 100.0).round(), "%")
        .counts("switches have room for", RING * 100.0, "%")
        .sure(Sure::Rough, Basis::Computed)
        .source("inductance of the drawn copper; TI SLYT614, Five steps to a great PCB layout for a step-down converter: the input capacitor comes first")
        .places(vec![place]);
    Some(if matters {
        remark.improve("Put a ceramic capacitor right across its input and ground pins, on the same side of the board.")
    } else {
        remark
    })
}
