//! Whether chips keep their supply when their current jumps, and which of the capacitors have a part in it.
use crate::circuit::{Class, Role};
use crate::numbers::Numbers;
use crate::{Area, Place, Remark, Sure, Verdict};
use kicad::layout::NetId;
use physics::Unit;
use physics::capacitor::{Case, Dielectric, body_inductance, series_resistance, under_voltage};
use physics::rail::{Member, Rail};
use physics::supply::{Placed, Supplies};
use std::collections::BTreeMap;

/// Part of a supply that a jump of the current may take: chips allow 5 % and more.
const ALLOWED: f64 = 0.05;
/// How fast the current of a chip rises at its pins; what is faster comes from the chip itself.
const RISE: f64 = 2e-9;
/// Part of its current that a chip may switch on at once.
const JUMP: f64 = 0.5;
/// How many capacitors of a supply with so many members are left out in turn. Each time costs the third power of the members, so on
/// large supplies some of them speak for all.
fn tries(members: usize) -> usize {
    (16.0 * (50.0 / members.max(1) as f64).powi(3)).clamp(3.0, 16.0) as usize
}

/// Capacitance of a chip itself between supply and ground, all its pins together, in farads. Large processors have more.
const DIE: f64 = 1e-9;
/// A regulator holds its voltage behind this much; it takes microseconds to follow. Slow ones have a figure of their own.
const SOURCE_OHMS: f64 = 0.02;
const SOURCE_HENRY: f64 = 200e-9;
/// After this time a usual regulator has taken over.
const SETTLED: f64 = 20e-6;

/// A supply with its members in the order of the rail.
struct Supply {
    volts: f64,
    /// Pads with their amperes.
    loads: BTreeMap<usize, f64>,
    rail: Rail,
    /// Member of the rail to index in `placed`.
    there: Vec<usize>,
    placed: Vec<Placed>,
    /// Of the copper, between the members.
    ohms: Vec<Vec<f64>>,
    henry: Vec<Vec<f64>>,
}

impl Supply {
    fn new(
        volts: f64,
        loads: BTreeMap<usize, f64>,
        there: Vec<usize>,
        placed: Vec<Placed>,
        ohms: Vec<Vec<f64>>,
        henry: Vec<Vec<f64>>,
    ) -> Option<Self> {
        let members: Vec<Member> = there.iter().map(|own| placed[*own].member).collect();
        Some(Self { volts, loads, rail: Rail::new(&members, &ohms, &henry)?, there, placed, ohms, henry })
    }

    /// The same without one of its members.
    fn without(&self, row: usize) -> Option<Self> {
        let less = |matrix: &Vec<Vec<f64>>| {
            let mut matrix = matrix.clone();
            matrix.remove(row);
            for line in &mut matrix {
                line.remove(row);
            }
            matrix
        };
        let mut there = self.there.clone();
        there.remove(row);
        Self::new(self.volts, self.loads.clone(), there, self.placed.clone(), less(&self.ohms), less(&self.henry))
    }
}

struct Dip {
    volts: f64,
    share: f64,
    amps: f64,
    pad: usize,
}

/// What was found about one supply.
#[derive(Default)]
struct Judged {
    dips: Vec<Dip>,
    /// Its name if everything about it is known, `None` if a part of its current is not, or if its regulator may not hold it.
    name: Option<String>,
    is_open: bool,
    /// Pads of capacitors that could be left out without anybody noticing, and how many were tried.
    idle: Vec<usize>,
    tried: usize,
    left_open: Vec<String>,
}

pub fn look(numbers: &Numbers, out: &mut Vec<Remark>) {
    let Some(supplies) = numbers.supplies() else { return };
    let nets = numbers.board.circuit.nets.iter().enumerate().filter(|(_, net)| net.role == Role::Supply);
    let nets: Vec<NetId> = nets.map(|(id, _)| id).collect();
    let mut all = Judged::default();
    // supplies that could not be judged, and the names of the others
    let (mut open, mut judged) = (0, Vec::new());
    for own in host::thread::each(&nets, |net| judge(numbers, supplies, *net)) {
        all.dips.extend(own.dips);
        all.idle.extend(own.idle);
        all.tried += own.tried;
        open += usize::from(own.is_open);
        judged.extend(own.name);
        own.left_open.into_iter().for_each(|question| numbers.leave_open(question));
    }
    let Judged { mut dips, idle, tried, .. } = all;
    if dips.is_empty() {
        return;
    }
    dips.sort_by(|a, b| b.share.total_cmp(&a.share));
    jumps(numbers, &dips, (open, judged), out);
    // nobody shall take out capacitors, or stop adding some, while a regulator lacks its own
    if numbers.held().lacking.is_empty() {
        spare(numbers, &idle, tried, dips[0].share, out);
    }
}

fn judge(numbers: &Numbers, supplies: &Supplies, id: NetId) -> Judged {
    let board = numbers.board;
    let mut found = Judged::default();
    let volts = board.circuit.nets[id].volts.map(f64::abs).filter(|volts| *volts > 0.5);
    let Some((volts, placed)) = volts.and_then(|volts| Some((volts, members(numbers, id, volts)?))) else { return found };
    let name = &board.layout.nets[id];
    let Some(supply) = solve(numbers, supplies, id, volts, placed) else {
        found.left_open.push(format!("how the supply {name} holds its voltage: its copper gave no answer"));
        return found;
    };
    if board.stated.keys().any(|own| own == name || own.ends_with(&format!(":{name}"))) {
        found.left_open.push(format!("whether {name} dips: how fast the stated current changes is not known"));
    }
    found.dips = worst(numbers, &supply);
    // where only regulators take from it nothing jumps
    let deepest = found.dips.iter().map(|dip| dip.volts).fold(0.0, f64::max);
    if deepest <= 0.0 {
        found.dips.clear();
        return found;
    }
    // those of which nobody knows what they need are named together
    if let Some(part) = numbers.lacking_at(id) {
        let part = board.part_name(&board.layout.parts[part]);
        found.left_open.push(format!("whether {name} holds its voltage, while {part} lacks a capacitor that it needs"));
    }
    // a dip that the known currents make is one; that there is none says nothing while others are not known, or while the regulator
    // itself lacks what it needs
    if numbers.demand(id).is_open() || !numbers.is_held(id) {
        found.is_open = true;
        found.dips.retain(|dip| dip.share > ALLOWED);
        return found;
    }
    found.name = Some(crate::circuit::plain(name).to_owned());
    // which capacitors could be left out without anybody noticing
    let capacitors = supply.there.iter().enumerate().filter(|(_, own)| {
        let own = &supply.placed[**own];
        is_capacitor(&own.member) && !serves_regulator(numbers, id, own.supply)
    });
    let capacitors: Vec<usize> = capacitors.map(|(row, _)| row).collect();
    for row in capacitors.iter().copied().step_by(capacitors.len().div_ceil(tries(supply.there.len())).max(1)) {
        found.tried += 1;
        let deeper = supply.without(row).and_then(|less| worst(numbers, &less).iter().map(|dip| dip.volts).reduce(f64::max));
        if deeper.is_some_and(|deeper| (deeper - deepest) < 0.02 * deepest.max(ALLOWED * volts)) {
            found.idle.push(supply.placed[supply.there[row]].supply);
        }
    }
    found
}

/// Whether a capacitor stands at the input or output of a converter or regulator, which needs it to work, whatever the chips draw: every one
/// of some size there, as nobody can tell from outside which of them it counts on.
fn serves_regulator(numbers: &Numbers, net: NetId, pad: usize) -> bool {
    const SMALL: f64 = 0.9e-6;
    let board = numbers.board;
    let part = board.layout.part_of(&board.layout.pads[pad]);
    if board.circuit.value(part, "farads").is_some_and(|farads| farads < SMALL) {
        return false;
    }
    let is_one = |pad: &usize| {
        let part = board.layout.pads[*pad].part;
        let known = board.circuit.known.get(&board.layout.parts[part].reference);
        numbers.class(*pad) == Class::Inductor || known.is_some_and(|known| known.category == "regulators")
    };
    board.circuit.nets[net].pads.iter().any(is_one)
}

fn is_capacitor(member: &Member) -> bool {
    matches!(member, Member::Capacitor { .. })
}

/// The ground pad of a part that is nearest to one of its supply pads.
fn back(numbers: &Numbers, pad: usize) -> Option<usize> {
    let layout = &numbers.board.layout;
    let own = &layout.pads[pad];
    let grounds = layout.part_of(own).pad_range().filter(|other| layout.pads[*other].net == numbers.ground);
    grounds.min_by(|a, b| layout.pads[*a].at.distance(own.at).total_cmp(&layout.pads[*b].at.distance(own.at)))
}

/// What the entry of a regulator says about its speed, or that of a usual one.
fn held_by(numbers: &Numbers, source: usize) -> Member {
    let board = numbers.board;
    let part = board.layout.part_of(&board.layout.pads[source]);
    Member::Source { ohms: SOURCE_OHMS, henry: board.circuit.value(part, "source_nh").map_or(SOURCE_HENRY, |nh| nh * 1e-9) }
}

/// Everything between a supply and the ground that has a part in it: the source, the capacitors, the chips.
fn members(numbers: &Numbers, net: NetId, volts: f64) -> Option<Vec<Placed>> {
    let board = numbers.board;
    let layout = &board.layout;
    let pads = &board.circuit.nets[net].pads;
    let source = numbers.source(net)?;
    let loads: BTreeMap<usize, f64> = numbers.demand(net).loads.iter().copied().collect();
    // a source without a ground of its own, like a coil, stands on the ground next to it
    let nearest_ground = |pad: usize| {
        let at = layout.pads[pad].at;
        let grounds = numbers.ground.map(|ground| &board.circuit.nets[ground].pads)?;
        grounds.iter().copied().min_by(|a, b| layout.pads[*a].at.distance(at).total_cmp(&layout.pads[*b].at.distance(at)))
    };
    let mut placed = vec![Placed {
        supply: source,
        ground: back(numbers, source).or_else(|| nearest_ground(source))?,
        member: held_by(numbers, source),
    }];
    for pad in pads.iter().copied().filter(|pad| *pad != source) {
        let part = layout.part_of(&layout.pads[pad]);
        let Some(ground) = back(numbers, pad).filter(|_| part.is_fitted) else { continue };
        let member = match numbers.class(pad) {
            Class::Capacitor => {
                let Some(farad) = board.circuit.value(part, "farads") else { continue };
                let code = crate::making::chip(part).map_or("0805", |size| crate::making::CHIPS[size]);
                let Some(case) = Case::imperial(code).or_else(|| Case::imperial("0805")) else { continue };
                // large values are never made of the ceramic that does not change
                let kind = if farad > 2e-9 { Dielectric::Ferroelectric } else { Dielectric::Stable };
                Member::Capacitor {
                    farad: under_voltage(farad, volts, kind, case).value,
                    ohms: series_resistance(farad).value,
                    henry: body_inductance(case).value * 0.5,
                }
            }
            Class::Processor | Class::Chip if loads.contains_key(&pad) => {
                let part = layout.pads[pad].part;
                let pins = loads.keys().filter(|own| layout.pads[**own].part == part).count().max(1) as f64;
                Member::Load { farad: DIE / pins, ohms: 0.1, henry: 1e-9 }
            }
            _ => continue,
        };
        placed.push(Placed { supply: pad, ground, member });
    }
    // a supply without any capacitor is the worst of all, so it is looked at too
    placed.iter().any(|own| is_load(&own.member)).then(|| nearest(layout, placed))
}

fn is_load(member: &Member) -> bool {
    matches!(member, Member::Load { .. })
}

/// On large supplies those that count: the source, the chips, and the capacitors nearest to one of them.
fn nearest(layout: &kicad::layout::Layout, mut placed: Vec<Placed>) -> Vec<Placed> {
    /// The work grows with the third power of the members.
    const MOST: usize = 70;
    if placed.len() <= MOST {
        return placed;
    }
    let at = |own: &Placed| layout.pads[own.supply].at;
    let chips: Vec<kicad::layout::Point> = placed.iter().filter(|own| is_load(&own.member)).map(at).collect();
    let rank = |own: &Placed| match own.member {
        Member::Source { .. } => -2.0,
        Member::Load { .. } => -1.0,
        Member::Capacitor { .. } => chips.iter().map(|chip| chip.distance(at(own))).fold(f64::INFINITY, f64::min),
    };
    placed.sort_by(|a, b| rank(a).total_cmp(&rank(b)));
    placed.truncate(MOST);
    placed
}

fn solve(numbers: &Numbers, supplies: &Supplies, net: NetId, volts: f64, placed: Vec<Placed>) -> Option<Supply> {
    let loads = numbers.demand(net).loads.iter().map(|(pad, amps)| (*pad, numbers.jumping(*pad, *amps))).collect();
    let (there, ohms, henry) = supplies.matrices(net, &placed)?;
    Supply::new(volts, loads, there, placed, ohms, henry)
}

/// Steps in which the current rises.
const PARTS: u32 = 16;

/// The deepest point at each chip when all its pins of this supply draw more at once.
fn worst(numbers: &Numbers, supply: &Supply) -> Vec<Dip> {
    let layout = &numbers.board.layout;
    let loads: Vec<usize> = supply.rail.loads().iter().map(|member| supply.placed[supply.there[*member]].supply).collect();
    let mut parts: Vec<usize> = loads.iter().map(|pad| layout.pads[*pad].part).collect();
    parts.dedup();
    let mut dips = Vec::new();
    for part in parts {
        let own: Vec<(usize, f64)> = loads
            .iter()
            .enumerate()
            .filter(|(_, pad)| layout.pads[**pad].part == part)
            .map(|(load, pad)| (load, supply.loads.get(pad).copied().unwrap_or(0.0) * JUMP))
            .collect();
        let amps: f64 = own.iter().map(|(_, amps)| amps).sum();
        let mut state = supply.rail.start();
        let mut deepest = (0.0_f64, own[0].0);
        let mut see = |state: &physics::rail::State| {
            for (load, _) in &own {
                let dip = -supply.rail.volts(state, *load);
                if dip > deepest.0 {
                    deepest = (dip, *load);
                }
            }
        };
        for step in 0..PARTS {
            for (load, amps) in &own {
                supply.rail.load(&mut state, *load, amps * (f64::from(step) + 0.5) / f64::from(PARTS));
            }
            supply.rail.advance(&mut state, RISE / f64::from(PARTS));
            see(&state);
        }
        // a slow regulator swings with the capacitors: a quarter of that is where the voltage is lowest
        let (mut henry, mut farad) = (0.0, 0.0);
        for own in &supply.there {
            match supply.placed[*own].member {
                Member::Source { henry: own, .. } => henry = own,
                Member::Capacitor { farad: own, .. } => farad += own,
                Member::Load { .. } => {}
            }
        }
        let end = SETTLED.max(2.0 * f64::sqrt(henry * farad));
        // evenly in the logarithm up to where the regulator has taken over
        let mut step = RISE / 8.0;
        let mut time = 0.0;
        while time < end {
            supply.rail.advance(&mut state, step);
            time += step;
            step *= 1.12;
            see(&state);
        }
        dips.push(Dip { volts: deepest.0, share: deepest.0 / supply.volts, amps, pad: loads[deepest.1] });
    }
    dips
}

/// `open`: supplies that could not be judged; `judged`: the names of the others.
fn jumps(numbers: &Numbers, dips: &[Dip], (open, judged): (usize, Vec<String>), out: &mut Vec<Remark>) {
    let board = numbers.board;
    let (sure, basis) = numbers.basis();
    let place = |dip: &Dip| {
        let pad = &board.layout.pads[dip.pad];
        Place {
            parts: vec![board.pad_name(pad)],
            nets: board.net(pad.net).into_iter().collect(),
            value: Some((dip.share * 1000.0).round() / 10.0),
            ..Place::at(pad.at)
        }
    };
    let deep = dips.iter().filter(|dip| dip.share > ALLOWED).count();
    let (verdict, title) = match (deep, dips[0].share > 2.0 * ALLOWED) {
        (0, _) if open > 0 => {
            // named, so that nobody takes it for a word about the others
            (Verdict::Fine, format!("The chips at {} keep their supply when their current jumps", crate::few(judged)))
        }
        (0, _) => (Verdict::Fine, "The chips keep their supply when their current jumps".to_owned()),
        (_, true) => (Verdict::Worth, format!("Chips whose supply dips when their current jumps: {deep}")),
        _ => (Verdict::Minor, format!("Chips whose supply dips a little when their current jumps: {deep}")),
    };
    let why = format!(
        "When half of its current ({}) comes on within {}, the deepest dip is {}; it follows from the capacitors, their value at this \
         voltage, and the copper between. Currents are {}.",
        physics::readable(dips[0].amps, Unit::Ampere),
        physics::readable(RISE, Unit::Second),
        physics::readable(dips[0].volts, Unit::Volt),
        numbers.currents()
    );
    let mut remark = Remark::new("supply-dip", Area::Supplies, verdict, title, why)
        .found("deepest dip of a supply", (dips[0].share * 1000.0).round() / 10.0, "%")
        .counts("chips allow", ALLOWED * 100.0, "%")
        // how a chip switches its current is a guess even if the current is measured
        .sure(sure.max(Sure::Rough), basis)
        .source("inductance and resistance of the drawn copper, capacitors under voltage; Hubing et al., power bus decoupling, IEEE Trans. EMC 1995")
        .places(dips.iter().take(deep.max(1)).map(place).collect());
    if deep > 0 {
        remark = remark
            .improve("Bring a capacitor with short, wide connections to both the supply pin and the ground pin of this chip.");
    }
    out.push(remark);
}

/// Capacitors by rule of thumb: how many of them do nothing here.
fn spare(numbers: &Numbers, idle: &[usize], all: usize, deepest: f64, out: &mut Vec<Remark>) {
    if idle.len() < 3 || deepest > ALLOWED {
        return;
    }
    let layout = &numbers.board.layout;
    let place = |pad: &usize| crate::making::place(numbers.board, layout.pads[*pad].part);
    let title = format!("Capacitors at the supplies that change nothing by themselves: {} of {all} tried", idle.len());
    let why = "A capacitor for every supply pin, and a large one for every chip, is a rule of thumb from boards without planes. Here each of \
               these can be missing without a supply dipping visibly deeper. They do no harm; more of them at these supplies would change nothing, \
               and there is no need to bend traces to bring them closer. Those that a regulator needs, and those at supplies with unknown currents, were not tried.";
    out.push(
        Remark::new("spare-capacitors", Area::Supplies, Verdict::NotHere, title, why)
            .found("deepest dip with all of them", (deepest * 1000.0).round() / 10.0, "%")
            .counts("chips allow", ALLOWED * 100.0, "%")
            .sure(Sure::Rough, numbers.basis().1)
            .source("each left out in turn; LearnEMC (T. Hubing), EMC Design Myths")
            .places(idle.iter().map(place).collect()),
    );
}
