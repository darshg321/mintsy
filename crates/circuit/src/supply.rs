//! The supply nets as networks: what holds them, their capacitors as they are mounted, the chips, and the copper between them.
use crate::{Circuit, Places, figures};
use board::{PinId, Supply};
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
    /// Ohms of the source, which the board counts itself.
    source_ohms: f64,
}

/// Most nets have a handful of capacitors; so many more only cost time.
const MOST_MEMBERS: usize = 80;

pub fn rails(circuit: &Circuit, layout: &Layout, places: &Places, lines: &Lines) -> Vec<RailData> {
    let Some(ground) = circuit.ground.as_deref().and_then(|name| lines.copper.net(name)) else { return Vec::new() };
    let Some(supplies) = Supplies::new(lines, ground) else { return Vec::new() };
    circuit.holders.iter().filter_map(|holder| rail(circuit, layout, places, &supplies, holder, ground)).collect()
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
    let (rail, there) = supplies.rail(net, &placed)?;
    if there.first() != Some(&0) {
        return None;
    }
    // members that the copper does not reach are left out, and the loads are counted by themselves
    let number = |member: &usize| rail.loads().iter().position(|load| there.get(*load) == Some(member));
    let loads: Vec<Vec<usize>> = chips.iter().map(|(_, members)| members.iter().filter_map(number).collect()).collect();
    let kept = chips.into_iter().zip(loads).filter(|(_, loads)| !loads.is_empty());
    let (pins, loads) = kept.map(|((pins, _), loads)| (pins, loads)).unzip();
    Some(RailData { rail, pins, loads, source_ohms: holder.ohms.max(0.005) })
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

/// A supply on its way to rest.
pub(crate) struct Running {
    data: Arc<RailData>,
    chips: Vec<Vec<PinId>>,
    state: State,
}

impl Running {
    pub fn new(data: Arc<RailData>) -> Self {
        let chips = data.pins.iter().map(|pins| pins.iter().map(|pin| PinId(*pin)).collect()).collect();
        Self { state: data.rail.start(), chips, data }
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
        let loads = &self.data.loads[chip];
        for load in loads {
            self.data.rail.load(&mut self.state, *load, amps / loads.len() as f64);
        }
    }
    fn advance(&mut self, seconds: f64) {
        self.data.rail.advance(&mut self.state, seconds);
    }
    fn dip(&self, chip: usize) -> f64 {
        self.mean(chip, |load| self.data.rail.volts(&self.state, load) - self.data.rail.rest(&self.state, load))
    }
    fn deepest(&self, chip: usize, worth: f64) -> Option<(f64, f64)> {
        let rail = &self.data.rail;
        let rest = self.mean(chip, |load| rail.rest(&self.state, load));
        if self.mean(chip, |load| rail.floor(&self.state, load)) - rest > -worth {
            return None;
        }
        let first = *self.data.loads[chip].first()?;
        let (lowest, after) = rail.lowest(&self.state, first);
        let dip = lowest - rail.rest(&self.state, first);
        (dip <= -worth).then_some((dip, after))
    }
    fn course(&self, chip: usize, step: f64, count: usize) -> Vec<f64> {
        let mut walk = Self { data: self.data.clone(), chips: Vec::new(), state: self.state.clone() };
        let next = |_| {
            let dip = walk.dip(chip);
            walk.advance(step);
            dip
        };
        (0..count).map(next).collect()
    }
}
