//! The supply nets as networks: what holds them, their capacitors as they are mounted, the chips, and the copper between them.
use crate::{Circuit, Places, figures};
use board::{PartSpec, PinId, Supply};
use kicad::layout::{Layout, NetId, Pad};
use physics::capacitor::{Case, Dielectric, body_inductance, series_resistance, under_voltage};
use physics::line::Lines;
use physics::rail::{Member, Rail, State};
use physics::supply::{Placed, Supplies};
use std::sync::Arc;

/// Data only, so that it can come from another thread.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RailData {
    rail: Rail,
    /// Chip by chip: its pins, and its loads in the rail.
    pins: Vec<Vec<u32>>,
    loads: Vec<Vec<usize>>,
    /// What a switching converter does to it: frequency, amperes from peak to peak, and the load of the rail at its output.
    ripple: Option<(f64, f64, usize)>,
}

/// Most nets have a handful of capacitors; so many more only cost time.
const MOST_MEMBERS: usize = 80;

pub fn rails(circuit: &Circuit, layout: &Layout, places: &Places, lines: &Lines) -> Vec<RailData> {
    let Some(ground) = circuit.ground.as_deref().and_then(|name| lines.copper.net(name)) else { return Vec::new() };
    let Some(supplies) = Supplies::new(lines, ground) else { return Vec::new() };
    let found = physics::share::each(&circuit.holders, |holder| rail(circuit, layout, places, &supplies, holder, ground));
    found.into_iter().flatten().collect()
}

/// What holds a supply net, as the running board knows it.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Holder {
    pub net: String,
    #[serde(skip)]
    pub pin: PinId,
    pub ohms: f64,
    pub volts: f64,
}

fn nearest(layout: &Layout, from: usize, net: NetId, own_part: bool) -> Option<usize> {
    let at = &layout.pads[from];
    let on_net = |(index, pad): &(usize, &Pad)| pad.net == Some(net) && *index != from && (!own_part || pad.part == at.part);
    let found = layout.pads.iter().enumerate().filter(on_net);
    found.min_by(|a, b| a.1.at.distance(at.at).total_cmp(&b.1.at.distance(at.at))).map(|(index, _)| index)
}

fn rail(
    circuit: &Circuit,
    layout: &Layout,
    places: &Places,
    supplies: &Supplies,
    holder: &Holder,
    ground: NetId,
) -> Option<RailData> {
    let source = *places.pads(holder.pin).first()?;
    let net = layout.pads[source].net?;
    let back = |pad: usize| nearest(layout, pad, ground, true).or_else(|| nearest(layout, pad, ground, false));
    let owner = circuit.owner(holder.pin)?;
    let henry = figures::source_henry(owner);
    let mut placed =
        vec![Placed { supply: source, ground: back(source)?, member: Member::Source { ohms: holder.ohms.max(0.005), henry } }];
    // chips first, so that a large net loses capacitors and not chips
    let mut chips: Vec<(Vec<u32>, Vec<usize>)> = Vec::new();
    for (part, pins) in circuit.spec.parts.iter().zip(&circuit.pins) {
        if part.reference == owner.reference || !figures::is_chip(part) {
            continue;
        }
        let own: Vec<PinId> = pins
            .iter()
            .zip(&part.pins)
            .filter(|(_, pin)| pin.net.as_deref() == Some(&holder.net) && figures::is_supply_pin(&pin.name))
            .map(|(pin, _)| pin.0)
            .collect();
        let pads: Vec<usize> = own
            .iter()
            .filter_map(|pin| places.pads(*pin).first().copied())
            .filter(|pad| layout.pads[*pad].net == Some(net))
            .collect();
        if pads.is_empty() {
            continue;
        }
        let member = figures::load(part, circuit.spec.processors.contains(&part.reference), pads.len());
        let first = placed.len();
        placed.extend(pads.iter().filter_map(|pad| Some(Placed { supply: *pad, ground: back(*pad)?, member })));
        chips.push((own.iter().map(|pin| pin.0).collect(), (first..placed.len()).collect()));
    }
    if chips.is_empty() {
        return None;
    }
    for (part, pins) in circuit.spec.parts.iter().zip(&circuit.pins).filter(|(part, _)| part.model == "Capacitor") {
        let [(a, _), (b, _)] = pins[..] else { continue };
        let (Some(a), Some(b)) = (places.pads(a).first().copied(), places.pads(b).first().copied()) else { continue };
        let (supply, ground) = match (layout.pads[a].net, layout.pads[b].net) {
            (Some(one), Some(other)) if one == net && other == ground => (a, b),
            (Some(one), Some(other)) if one == ground && other == net => (b, a),
            _ => continue,
        };
        let farad = part.param_f64("farads", 0.0);
        if farad > 0.0 && placed.len() < MOST_MEMBERS {
            let member = capacitor(farad, holder.volts, &layout.part_of(&layout.pads[supply]).footprint, &part.value);
            placed.push(Placed { supply, ground, member });
        }
    }
    // The loop of a regulator damps what its inductance and the capacitors would do together. A large capacitor behind a resistance at the same
    // place does it without a drop at rest.
    let farads: f64 = placed
        .iter()
        .map(|place| match place.member {
            Member::Capacitor { farad, .. } | Member::Load { farad, .. } => farad,
            Member::Source { .. } => 0.0,
        })
        .sum();
    if figures::regulates(owner) && farads > 0.0 {
        let member = Member::Capacitor { farad: 10.0 * farads, ohms: (henry / farads).sqrt(), henry: 1e-12 };
        placed.push(Placed { member, ..placed[0] });
    }
    let ripple = ripple(circuit, owner, holder).inspect(|_| {
        // a place to put its current in
        placed.push(Placed { member: Member::Load { farad: 1e-12, ohms: 1.0, henry: 1e-10 }, ..placed[0] });
    });
    let (rail, there) = supplies.rail(net, &placed)?;
    if there.first() != Some(&0) {
        return None;
    }
    // members that the copper does not reach are left out, and the loads are counted by themselves
    let number = |member: &usize| rail.loads().iter().position(|load| there.get(*load) == Some(member));
    let ripple = ripple.and_then(|(hertz, amps)| Some((hertz, amps, number(&(placed.len() - 1))?)));
    let loads: Vec<Vec<usize>> = chips.iter().map(|(_, members)| members.iter().filter_map(number).collect()).collect();
    let kept = chips.into_iter().zip(loads).filter(|(_, loads)| !loads.is_empty());
    let (pins, loads) = kept.map(|((pins, _), loads)| (pins, loads)).unzip();
    Some(RailData { rail, pins, loads, ripple })
}

/// Frequency of a converter and the ripple of the current through its coil: Vout·(1 - Vout/Vin)/(L·f).
fn ripple(circuit: &Circuit, owner: &PartSpec, holder: &Holder) -> Option<(f64, f64)> {
    let (hertz, usual_henry) = figures::converter(owner)?;
    let net_of = |name: &str| owner.pins.iter().find(|pin| pin.name == name).and_then(|pin| pin.net.clone());
    let input = net_of("VIN")
        .and_then(|net| circuit.holders.iter().find(|holder| holder.net == net))
        .map_or(2.0 * holder.volts, |h| h.volts);
    let switched = net_of("SW");
    let is_coil =
        |part: &&PartSpec| part.model == "Ferrite" && part.pins.iter().any(|pin| pin.net.is_some() && pin.net == switched);
    let coil = circuit.spec.parts.iter().find(is_coil).and_then(|coil| figures::henry(&coil.value));
    let share = (holder.volts / input.max(holder.volts)).min(1.0);
    Some((hertz, holder.volts * (1.0 - share) / (coil.unwrap_or(usual_henry) * hertz)))
}

/// A capacitor as it is at this voltage. The size is read from the footprint; ceramic unless it is polarised.
fn capacitor(farad: f64, volts: f64, footprint: &str, value: &str) -> Member {
    let code = ["0201", "0402", "0603", "0805", "1206", "1210", "1812"]
        .into_iter()
        .find(|code| footprint.contains(&format!("_{code}_")));
    if footprint.contains("CP_") {
        // an aluminium or tantalum capacitor: some tenths of an ohm and the inductance of its leads
        return Member::Capacitor { farad, ohms: figures::ELECTROLYTIC_OHMS, henry: figures::ELECTROLYTIC_HENRY };
    }
    let stable = farad <= 1e-9 || ["C0G", "NP0", "COG"].iter().any(|kind| value.contains(kind));
    let dielectric = if stable { Dielectric::Stable } else { Dielectric::Ferroelectric };
    let case = code.and_then(Case::imperial).or_else(|| Case::imperial("0603"));
    let (left, henry) =
        case.map_or((farad, 0.6e-9), |case| (under_voltage(farad, volts, dielectric, case).value, body_inductance(case).value));
    Member::Capacitor { farad: left, ohms: series_resistance(farad).value, henry }
}

/// After so many times its slowest time constant a rail is at rest to a ten-thousandth.
const CALM: f64 = 9.0;

/// A chip that goes to another mode takes its new current within about this long: clocks and charge pumps start one after the other, and
/// its own capacitance delivers what is faster. An estimate. In steps, seconds.
const RAMP: f64 = 100e-9;
const STEPS: usize = 8;

/// A supply on its way to rest.
pub(crate) struct Running {
    data: Arc<RailData>,
    chips: Vec<Vec<PinId>>,
    /// Hertz and volts from peak to peak at each chip.
    ripples: Vec<Option<(f64, f64)>>,
    calms_after: f64,
    state: State,
    /// Where it is going: only its values at rest are of use.
    goal: State,
    /// Current of each load now, and the steps that are still to come, the next one first.
    amps: Vec<f64>,
    pending: Vec<Step>,
}

/// A current that changes, seconds from now.
#[derive(Debug, Clone, Copy)]
struct Step {
    after: f64,
    load: usize,
    amps: f64,
}

impl Running {
    pub fn new(data: Arc<RailData>) -> Self {
        let chips = data.pins.iter().map(|pins| pins.iter().map(|pin| PinId(*pin)).collect()).collect();
        let at_chip = |loads: &Vec<usize>| {
            let (hertz, amps, from) = data.ripple?;
            let (real, imaginary) = data.rail.transfer(*loads.first()?, from, hertz);
            Some((hertz, amps * real.hypot(imaginary)))
        };
        Self {
            state: data.rail.start(),
            goal: data.rail.start(),
            amps: vec![0.0; data.rail.loads().len()],
            pending: Vec::new(),
            chips,
            ripples: data.loads.iter().map(at_chip).collect(),
            calms_after: CALM * data.rail.slowest(),
            data,
        }
    }
    /// A copy to look ahead with.
    fn walk(&self) -> Self {
        Self {
            data: self.data.clone(),
            chips: Vec::new(),
            ripples: Vec::new(),
            calms_after: 0.0,
            state: self.state.clone(),
            goal: self.goal.clone(),
            amps: self.amps.clone(),
            pending: self.pending.clone(),
        }
    }
    /// The mean of the pins of a chip: they are joined inside of it.
    fn mean(&self, chip: usize, volts: impl Fn(usize) -> f64) -> f64 {
        let loads = &self.data.loads[chip];
        loads.iter().map(|load| volts(*load)).sum::<f64>() / loads.len() as f64
    }
}

impl Supply for Running {
    fn chips(&self) -> &[Vec<PinId>] {
        &self.chips
    }
    fn load(&mut self, chip: usize, amps: f64) {
        let share = amps / self.data.loads[chip].len() as f64;
        for load in self.data.loads[chip].clone() {
            let before = self.pending.iter().rev().find(|step| step.load == load).map_or(self.amps[load], |step| step.amps);
            let step = |n: usize| Step {
                after: RAMP * (n as f64 - 0.5) / STEPS as f64,
                load,
                amps: before + (share - before) * n as f64 / STEPS as f64,
            };
            // what was still to come from the last change comes with this one
            self.pending.retain(|step| step.load != load);
            self.pending.extend((1..=STEPS).map(step));
            self.data.rail.load(&mut self.goal, load, share);
        }
        self.pending.sort_by(|a, b| a.after.total_cmp(&b.after));
    }
    fn advance(&mut self, seconds: f64) {
        let mut left = seconds;
        let due = self.pending.iter().take_while(|step| step.after <= seconds).count();
        let mut now = 0.0;
        for step in self.pending.drain(..due) {
            self.data.rail.advance(&mut self.state, step.after - now);
            self.data.rail.load(&mut self.state, step.load, step.amps);
            self.amps[step.load] = step.amps;
            left -= step.after - now;
            now = step.after;
        }
        self.pending.iter_mut().for_each(|step| step.after -= seconds);
        self.data.rail.advance(&mut self.state, left.max(0.0));
    }
    fn dip(&self, chip: usize) -> f64 {
        self.mean(chip, |load| self.data.rail.volts(&self.state, load) - self.data.rail.rest(&self.goal, load))
    }
    fn deepest(&self, worth: &[f64]) -> Vec<Option<(f64, f64)>> {
        let rail = &self.data.rail;
        let rest = |chip: usize| self.mean(chip, |load| rail.rest(&self.goal, load));
        // a current that rises slowly makes no deeper dip than one that jumps
        let mut jump = self.state.clone();
        self.pending.iter().for_each(|step| rail.load(&mut jump, step.load, step.amps));
        let may_dip = |chip: &usize| self.mean(*chip, |load| rail.floor(&jump, load)) - rest(*chip) <= -worth[*chip];
        let asked: Vec<usize> = (0..self.data.loads.len()).filter(may_dip).collect();
        let mut found = vec![None; self.data.loads.len()];
        if asked.is_empty() {
            return found;
        }
        // all chips go the same way together
        let (mut walk, mut now) = (self.walk(), 0.0);
        let mut worst: Vec<(f64, f64)> = asked.iter().map(|chip| (walk.dip(*chip), 0.0)).collect();
        while !walk.pending.is_empty() {
            const FINE: f64 = RAMP / (4 * STEPS) as f64;
            walk.advance(FINE);
            now += FINE;
            for (chip, worst) in asked.iter().zip(&mut worst) {
                let dip = walk.dip(*chip);
                if dip < worst.0 {
                    *worst = (dip, now);
                }
            }
        }
        for (chip, worst) in asked.into_iter().zip(worst) {
            let Some(first) = self.data.loads[chip].first() else { continue };
            let (lowest, after) = rail.lowest(&walk.state, *first);
            let later = (lowest - rail.rest(&self.goal, *first), now + after);
            let deepest = if later.0 < worst.0 { later } else { worst };
            found[chip] = (deepest.0 <= -worth[chip]).then_some(deepest);
        }
        found
    }
    fn ripple(&self, chip: usize) -> Option<(f64, f64)> {
        *self.ripples.get(chip)?
    }
    fn calms_after(&self) -> f64 {
        RAMP + self.calms_after
    }
    fn course(&self, chip: usize, step: f64, count: usize) -> Vec<f64> {
        let mut walk = self.walk();
        let next = |_| {
            let dip = walk.dip(chip);
            walk.advance(step);
            dip
        };
        (0..count).map(next).collect()
    }
}

/// Ground bounce: when outputs switch, their currents come back through the ground pins of the chip, and the inductance of those lifts the
/// chip's own ground: L·di/dt, for each output swing/(R + Z) within the middle of the edge (Johnson and Graham, High-Speed Digital Design,
/// 2.4.1). Chips where all outputs together cannot lift it by half a volt are left out.
pub(crate) fn bounces(circuit: &Circuit, layout: &Layout, places: &Places) -> Vec<(u32, f64)> {
    const LINE_OHMS: f64 = 60.0;
    const OUTPUT_OHMS: f64 = 30.0;
    const WORTH: f64 = 0.5;
    let mut found = Vec::new();
    for (part, pins) in circuit.spec.parts.iter().zip(&circuit.pins).filter(|(part, _)| figures::is_chip(part) && !part.external)
    {
        let grounds = part.pins.iter().filter(|pin| pin.net.is_some() && pin.net == circuit.ground).count();
        let signals: Vec<PinId> = pins.iter().filter(|(_, signal)| signal.is_some()).map(|(pin, _)| *pin).collect();
        let (Some(first), true) = (signals.first(), grounds > 0) else { continue };
        let pad = places.pads(*first).first();
        let footprint = pad.map_or("", |pad| layout.part_of(&layout.pads[*pad]).footprint.as_str());
        let henry = figures::ground_henry(part, footprint) / grounds as f64;
        let rise = figures::output_rise(part, circuit.spec.processors.contains(&part.reference));
        let each = henry * 3.3 / (LINE_OHMS + OUTPUT_OHMS) / (0.6 * rise);
        if each * signals.len() as f64 > WORTH {
            found.push((first.0, each));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A regulator (50 mΩ, 60 nH), a trace (30 mΩ, 80 nH), a chip with 10 nF behind 0.1 Ω and 1 nH, and maybe 4.7 µF beside it.
    fn drawn(with_capacitor: bool) -> Running {
        let mut members =
            vec![Member::Source { ohms: 0.05, henry: 60e-9 }, Member::Load { farad: 10e-9, ohms: 0.1, henry: 1e-9 }];
        let (mut ohms, mut henry) = (vec![vec![0.0, 0.0], vec![0.0, 0.03]], vec![vec![0.0, 0.0], vec![0.0, 80e-9]]);
        if with_capacitor {
            members.push(Member::Capacitor { farad: 4.7e-6, ohms: 5e-3, henry: 0.5e-9 });
            ohms = vec![vec![0.0; 3], vec![0.0, 0.03, 0.03], vec![0.0, 0.03, 0.032]];
            henry = vec![vec![0.0; 3], vec![0.0, 80e-9, 80e-9], vec![0.0, 80e-9, 81e-9]];
        }
        let rail = Rail::new(&members, &ohms, &henry).unwrap();
        Running::new(Arc::new(RailData { rail, pins: vec![vec![1]], loads: vec![vec![0]], ripple: None }))
    }

    /// The chip takes 0.5 A more within 100 ns. The voltages at its die are those of ngspice 42 for the same circuit and a straight ramp.
    #[test]
    fn a_chip_that_takes_more_sags_as_in_ngspice() {
        for (with_capacitor, expected) in [
            (false, [(50e-9, 2.761), (110.5e-9, 1.891), (200e-9, 4.093), (1000e-9, 3.139)]),
            (true, [(50e-9, 3.256), (200e-9, 3.230), (1000e-9, 3.169), (1532.7e-9, 3.157)]),
        ] {
            let mut rail = drawn(with_capacitor);
            rail.load(0, 0.5);
            let rest = rail.data.rail.rest(&rail.goal, 0);
            let mut now = 0.0;
            for (at, volts) in expected {
                rail.advance(at - now);
                now = at;
                let own = 3.3 + rest + rail.dip(0);
                // the ramp is a stair of eight steps here, each in the middle of its part
                assert!(
                    (own - volts).abs() < 0.06 * (3.36 - volts).abs().max(0.3),
                    "{with_capacitor} {at:.1e}: {own:.3} instead of {volts}"
                );
            }
        }
    }

    #[test]
    fn the_deepest_dip_is_found_ahead() {
        let mut rail = drawn(false);
        assert_eq!(rail.deepest(&[0.05]), [None]);
        rail.load(0, 0.5);
        let rest = 3.3 + rail.data.rail.rest(&rail.goal, 0);
        let (dip, after) = rail.deepest(&[0.5])[0].unwrap();
        assert!((rest + dip - 1.891).abs() < 0.08 && (after - 110e-9).abs() < 15e-9, "{} {after:.1e}", rest + dip);
        assert_eq!(rail.deepest(&[3.0]), [None]);
        // in small steps it comes to the same
        let mut walk = rail.walk();
        let lowest = (0..400).map(|_| (walk.advance(1e-9), walk.dip(0)).1).fold(0.0, f64::min);
        assert!((lowest - dip).abs() < 0.03, "{lowest} {dip}");
        // and it ends
        rail.advance(rail.calms_after());
        assert!(rail.dip(0).abs() < 1e-3);
    }
}
