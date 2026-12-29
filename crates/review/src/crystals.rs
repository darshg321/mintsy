//! Crystals: whether their capacitors fit, and what the way to the chip adds.
use crate::circuit::{Class, Role};
use crate::numbers::Numbers;
use crate::{Area, Basis, Place, Remark, Sure, Verdict};
use kicad::layout::NetId;

/// Capacitance of a pin with its pad, in farads: usual for oscillator pins (ST AN2867 takes 3 to 5 pF with the board).
const PIN: f64 = 3e-12;
/// Motional and parallel capacitance of usual crystals between 4 and 50 MHz.
const MOTIONAL: f64 = 5e-15;
const PARALLEL: f64 = 2e-12;

pub fn look(numbers: &Numbers, out: &mut Vec<Remark>) {
    let board = numbers.board;
    for (index, part) in board.fitted().filter(|(index, _)| board.circuit.classes[*index] == Class::Crystal) {
        let mut nets: Vec<NetId> = Vec::new();
        for pad in board.layout.pads_of(index) {
            let is_signal = board.circuit.role(pad.net) == Some(Role::Signal);
            nets.extend(pad.net.filter(|net| is_signal && !nets.contains(net)));
        }
        // an oscillator with a supply of its own sends a clock like others
        if board.layout.pads_of(index).iter().any(|pad| board.circuit.role(pad.net) == Some(Role::Supply)) {
            continue;
        }
        let [one, other] = nets[..] else { continue };
        let Some((sides, length)) = side(numbers, one).zip(side(numbers, other)).map(|(a, b)| ([a.0, b.0], a.1.max(b.1))) else {
            continue;
        };
        let name = board.part_name(part);
        let load = sides[0].total * sides[1].total / (sides[0].total + sides[1].total);
        let copper = sides[0].copper + sides[1].copper;
        let place = crate::making::place(board, index);
        trace(&name, length, copper, load, &place, out);
        let bare = sides.iter().filter(|own| !own.is_loaded).count();
        // a ceramic resonator with three pads has them inside
        // a chip that has them inside: its data sheet shows the crystal alone
        let chips = [one, other]
            .into_iter()
            .flat_map(|net| &board.circuit.nets[net].pads)
            .map(|pad| board.layout.part_of(&board.layout.pads[*pad]));
        let is_alone = chips
            .filter_map(|part| board.circuit.known.get(&part.reference))
            .any(|known| known.params.get("crystal_alone").is_some());
        if bare > 0 && !is_alone && board.layout.pads_of(index).iter().filter(|pad| pad.layers != 0).count() != 3 {
            let how = if bare == 1 { "at one of its ends" } else { "at its ends" };
            let why = "A crystal oscillates at its frequency, or at all, only with the capacitance to the ground that it was cut for. Few chips \
                       have it inside; the data sheet of the chip says whether this one has.";
            out.push(
                Remark::new("crystal-load", Area::Crystals, Verdict::Minor, format!("Crystal {name} has no capacitor {how}"), why)
                    .improve("Put a capacitor from each end to the ground: twice the load capacitance of the crystal, less some picofarads.")
                    .sure(Sure::Likely, Basis::Drawing)
                    .source("ST AN2867, Oscillator design guide, load capacitors")
                    .places(vec![place.clone()]),
            );
        }
        let wanted =
            board.circuit.value(part, "load_farads").or_else(|| board.circuit.value(part, "load_pf").map(|pf| pf * 1e-12));
        if let Some(wanted) = wanted.filter(|_| sides.iter().all(|own| own.has_capacitor)) {
            fit(&name, load, wanted, &place, out);
        }
    }
}

#[derive(Clone, Copy)]
struct Side {
    /// Everything between this end of the crystal and ground, in farads.
    total: f64,
    copper: f64,
    has_capacitor: bool,
    /// Capacitors without a value too.
    is_loaded: bool,
}

/// One end of the crystal, and the length of its copper in millimetres.
fn side(numbers: &Numbers, net: NetId) -> Option<(Side, f64)> {
    let board = numbers.board;
    let own = &board.circuit.nets[net];
    let mut copper = 0.0;
    let mut length = 0.0;
    for track in &own.tracks {
        length += board.layout.tracks[*track].length();
        for stretch in numbers.copper.around(*track) {
            let line = numbers.lines.of(*track, &stretch)?;
            copper += line.capacitance.value * stretch.length_mm() * 1e-3;
        }
    }
    let capacitors: Vec<&usize> = own.pads.iter().filter(|pad| numbers.class(**pad) == Class::Capacitor).collect();
    let is_loaded = !capacitors.is_empty();
    let values: Vec<f64> = capacitors
        .into_iter()
        .filter_map(|pad| board.circuit.value(board.layout.part_of(&board.layout.pads[*pad]), "farads"))
        .collect();
    let total = values.iter().sum::<f64>() + copper + PIN;
    Some((Side { total, copper, has_capacitor: !values.is_empty(), is_loaded }, length))
}

/// "The crystal must stand right at the chip."
fn trace(name: &str, length: f64, copper: f64, load: f64, place: &Place, out: &mut Vec<Remark>) {
    /// Share of the load capacitance that the copper may be without the frequency or the start suffering.
    const SHARE: f64 = 0.25;
    // both sides are in series
    let share = copper / 4.0 / load;
    let matters = share > SHARE || length > 25.0;
    let (verdict, title) = if matters {
        (Verdict::Worth, format!("The way from crystal {name} to its chip is long: {length:.0} mm"))
    } else if length > 5.0 {
        (Verdict::NotHere, format!("Crystal {name} does not stand right at its chip ({length:.1} mm of copper)"))
    } else {
        (Verdict::Fine, format!("Crystal {name} stands at its chip"))
    };
    let why = format!(
        "The copper adds {:.1} pF on both sides together, {:.0} % of what the crystal works into; that shifts the frequency by a few millionths{}.",
        copper * 1e12,
        share * 100.0,
        if matters { " and more, and a long loop picks up noise that the oscillator amplifies" } else { "" }
    );
    let mut remark = Remark::new("crystal-way", Area::Crystals, verdict, title, why)
        .found("copper, as part of the load", (share * 100.0).round(), "%")
        .counts("matters from", SHARE * 100.0, "%")
        .sure(Sure::Likely, Basis::Computed)
        .source("capacitance of the drawn copper; ST AN2867, Oscillator design guide")
        .places(vec![place.clone()]);
    if matters {
        remark = remark.improve("Move the crystal nearer to its pins.");
    }
    out.push(remark);
}

/// The two capacitors against what the crystal was cut for.
fn fit(name: &str, load: f64, wanted: f64, place: &Place, out: &mut Vec<Remark>) {
    /// Millionths that nobody notices: crystals themselves are sold with 10 to 50.
    const NOTICED: f64 = 50.0;
    let pull = |farad: f64| MOTIONAL / 2.0 / (PARALLEL + farad) * 1e6;
    let shift = pull(load) - pull(wanted);
    let matters = shift.abs() > NOTICED;
    let (verdict, title) = if matters {
        (Verdict::Minor, format!("The capacitors of crystal {name} do not fit it"))
    } else {
        (Verdict::Fine, format!("The capacitors of crystal {name} fit"))
    };
    let why = format!(
        "It sees {:.1} pF and is cut for {:.1} pF, which moves its frequency by about {shift:.0} millionths. USB and serial lines stand \
         thousands, radio only 10 to 20.",
        load * 1e12,
        wanted * 1e12
    );
    out.push(
        Remark::new("crystal-load", Area::Crystals, verdict, title, why)
            .found("shift of the frequency", shift.round(), "ppm")
            .counts("crystals differ by themselves by up to", NOTICED, "ppm")
            .sure(Sure::Rough, Basis::Computed)
            .source("ST AN2867; motional capacitance taken as 5 fF, pins as 3 pF")
            .places(vec![place.clone()]),
    );
}
