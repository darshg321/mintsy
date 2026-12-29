//! What is known about the currents of a board: measured, from the library, stated by somebody, or not known at all. No remark may speak
//! well of copper or capacitors for a current that nobody knows.
use crate::circuit::{Class, Role};
use crate::numbers::Numbers;
use kicad::layout::NetId;
use physics::direct::{Direct, Flow, Network};
use physics::heat::Conductor;
use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError};

/// Supply pins of one chip that are looked at.
const MOST_PINS: usize = 6;
/// On a supply with so many pads fewer of them will do, because the work grows with the third power.
const CROWDED: usize = 80;
const FEW_PINS: usize = 2;
/// Part of its input that a converter passes on.
const EFFICIENCY: f64 = 0.85;
/// Less than this is no reading.
const NOTHING: f64 = 1e-5;
/// Nobody puts more regulators behind each other.
const DEEP: usize = 6;
/// Currents below this warm nothing on any board.
pub const SMALL: f64 = 0.02;

/// A current that nobody knows, and what the copper to it can carry.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Open {
    pub part: String,
    /// What it is, as the schematic says.
    pub value: String,
    pub net: String,
    /// It is a plug: what it takes is not on this board.
    pub is_plug: bool,
    /// A regulator, coil or bead: what flows is what the unknown parts behind it take.
    pub passes_on: bool,
    /// Amperes that the drawn copper takes to it before `until` happens. `None` if no way to it was found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub carries: Option<f64>,
    pub until: &'static str,
}

/// A supply with the currents that were counted there.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Counted {
    pub net: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volts: Option<f64>,
    pub amps: f64,
    /// The pad where it comes from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Who takes how much, the largest first; regulators with what they pass on.
    pub parts: Vec<(String, f64)>,
    /// Whether the currents of all parts are known.
    pub is_complete: bool,
}

/// What the parts on a supply take.
#[derive(Debug, Clone, Default)]
pub struct Demand {
    /// Pads with their amperes, of all whose current is known.
    pub loads: Vec<(usize, f64)>,
    /// Parts whose current nobody knows.
    pub unknown: Vec<usize>,
    /// Regulators, coils and beads that pass on what such parts take.
    pub through: Vec<usize>,
    /// Pads through which current goes on to other supplies. The capacitors behind them take its jumps.
    pub passing: Vec<usize>,
}

impl Demand {
    pub fn is_open(&self) -> bool {
        !(self.unknown.is_empty() && self.through.is_empty())
    }

    pub fn amps(&self) -> f64 {
        self.loads.iter().map(|(_, amps)| amps).sum()
    }
}

/// How the current of one chip is known.
enum Takes {
    Amps(f64),
    Unknown,
}

/// What the copper of a net does with the currents there.
#[derive(Default)]
pub struct Along {
    /// Amperes into the copper at pads, negative where a part takes them, and what is taken in all.
    pub currents: Vec<(usize, f64)>,
    pub total: f64,
    /// `None` if nothing to speak of flows, or if it is not known where that comes from.
    pub flow: Option<Flow>,
    open: Vec<Open>,
}

impl Numbers<'_, '_> {
    /// What the parts on a supply take, with what flows on through regulators, coils and beads to other supplies.
    pub fn demand(&self, net: NetId) -> Arc<Demand> {
        self.demand_within(net, &mut Vec::new()).0
    }

    /// `on_the_way`: supplies that this one feeds in the end. One that is fed by a supply that it feeds itself, through a switch or two diodes,
    /// is left out there, and so is one that lies too deep. What was found on such a way is not kept. The second value says whether that has
    /// happened.
    fn demand_within(&self, net: NetId, on_the_way: &mut Vec<NetId>) -> (Arc<Demand>, bool) {
        let known = || self.shared.demands.lock().unwrap_or_else(PoisonError::into_inner);
        // one that was cut is the whole answer about itself, and too much as a part of another one
        if let Some(own) = known().get(&net).filter(|(_, is_cut)| !is_cut || on_the_way.is_empty()) {
            return own.clone();
        }
        let mut is_cut = false;
        on_the_way.push(net);
        let mut demand = self.chips(net);
        for (fed, own) in self.board.circuit.nets.iter().enumerate().filter(|(id, own)| *id != net && own.role == Role::Supply) {
            let Some(way) = self.fed_through(fed).filter(|way| way.net == net) else { continue };
            if on_the_way.contains(&fed) || on_the_way.len() >= DEEP {
                is_cut = true;
                continue;
            }
            let (behind, was_cut) = self.demand_within(fed, on_the_way);
            is_cut |= was_cut;
            let volts = own.volts.zip(self.board.circuit.nets[net].volts).map(|(out, from)| (out / from).abs());
            let share = if way.converts { volts.unwrap_or(1.0) / EFFICIENCY } else { 1.0 };
            let part = self.board.layout.pads[way.pads[0]].part;
            demand.passing.extend(&way.pads);
            // a part that feeds others takes little for itself: what flows is what they take
            demand.unknown.retain(|own| *own != part);
            // from one voltage to another the current follows only if both are known
            let is_lost = way.converts && volts.is_none() && behind.amps() > 0.0;
            if (behind.is_open() || is_lost) && !demand.through.contains(&part) && self.stated(part, net).is_none() {
                demand.through.push(part);
            }
            let amps = if is_lost { 0.0 } else { behind.amps() * share };
            // what was measured there already has the part of it that the simulation knows
            let there: f64 = demand.loads.iter().filter(|(pad, _)| way.pads.contains(pad)).map(|(_, amps)| amps).sum();
            if amps > there {
                demand.loads.retain(|(pad, _)| !way.pads.contains(pad));
                demand.loads.extend(way.pads.iter().map(|pad| (*pad, amps / way.pads.len() as f64)));
            }
        }
        // somebody who says what flows over the whole supply has answered for all that are left
        let name = &self.board.layout.nets[net];
        if let Some(total) = self.board.stated.get(name).copied() {
            let rest = (total - demand.amps()).max(0.0);
            let pads: Vec<usize> =
                demand.unknown.iter().chain(&demand.through).flat_map(|part| self.supply_pads(*part, net)).collect();
            if pads.is_empty() {
                let scale = total / demand.amps().max(NOTHING);
                demand.loads.iter_mut().for_each(|(_, amps)| *amps *= scale.max(1.0));
            }
            demand.loads.extend(pads.iter().map(|pad| (*pad, rest / pads.len() as f64)));
            demand.unknown.clear();
            demand.through.clear();
        }
        on_the_way.pop();
        let found = (Arc::new(demand), is_cut);
        if !is_cut || on_the_way.is_empty() {
            known().insert(net, found.clone());
        }
        found
    }

    /// The currents that this review counted with, for whoever wants to check them.
    pub fn counted(&self) -> Vec<Counted> {
        let layout = &self.board.layout;
        let supplies = self.board.circuit.nets.iter().enumerate().filter(|(_, net)| net.role == Role::Supply);
        let counted = supplies.map(|(id, net)| {
            let demand = self.demand(id);
            let mut parts: BTreeMap<String, f64> = BTreeMap::new();
            for (pad, amps) in &demand.loads {
                *parts.entry(self.board.part_name(layout.part_of(&layout.pads[*pad]))).or_default() += amps;
            }
            let mut parts: Vec<(String, f64)> = parts.into_iter().collect();
            parts.sort_by(|a, b| b.1.total_cmp(&a.1));
            let from = self.source(id).map(|pad| self.board.pad_name(&layout.pads[pad]));
            Counted {
                net: layout.nets[id].clone(),
                volts: net.volts,
                amps: demand.amps(),
                from,
                parts,
                is_complete: !demand.is_open(),
            }
        });
        counted.filter(|own| own.amps > NOTHING).collect()
    }

    /// The pads with which a part takes its supply from this net. A pin that is only tied to it, like an enable, takes nothing.
    pub fn supply_pads(&self, part: usize, net: NetId) -> Vec<usize> {
        let layout = &self.board.layout;
        let all = layout.parts[part].pad_range();
        let is_fed = |pad: &usize| layout.pads[*pad].pin_type == "power_in";
        let of_supply = |pad: &usize| is_fed(pad) && self.board.circuit.role(layout.pads[*pad].net) == Some(Role::Supply);
        // a schematic that names the supply pins of a part names all of them
        let are_named = all.clone().any(|pad| of_supply(&pad));
        all.filter(|pad| layout.pads[*pad].net == Some(net) && (is_fed(pad) || !are_named)).collect()
    }

    /// The chips on a net with what each takes itself.
    fn chips(&self, net: NetId) -> Demand {
        let layout = &self.board.layout;
        let source = self.source(net);
        let mut parts: Vec<usize> = self.board.circuit.nets[net]
            .pads
            .iter()
            .filter(|pad| Some(**pad) != source)
            .map(|pad| layout.pads[*pad].part)
            .collect();
        parts.sort_unstable();
        parts.dedup();
        let mut demand = Demand::default();
        // a chip alone with its capacitors, and nothing that feeds it, makes this supply itself
        let is_other = |part: &&usize| !matches!(self.board.circuit.classes[**part], Class::Capacitor | Class::TestPoint);
        if source.is_none() && parts.iter().filter(is_other).count() < 2 {
            return demand;
        }
        for part in parts.into_iter().filter(|part| layout.parts[*part].is_fitted) {
            let pads = self.supply_pads(part, net);
            if pads.is_empty() {
                continue;
            }
            let is_fed = || pads.iter().any(|pad| layout.pads[*pad].pin_type == "power_in");
            let is_chip = match self.board.circuit.classes[part] {
                Class::Chip | Class::Processor => true,
                // a module or a motor that says it wants to be fed
                Class::Other => is_fed(),
                _ => false,
            };
            // the source of a net gives, whatever else it is
            if !is_chip || source.is_some_and(|source| layout.pads[source].part == part) {
                continue;
            }
            // a chip with dozens of supply pins is well described by some of them
            let most = if self.board.circuit.nets[net].pads.len() > CROWDED { FEW_PINS } else { MOST_PINS };
            let step = pads.len().div_ceil(most).max(1);
            let kept: Vec<usize> = pads.iter().copied().step_by(step).collect();
            let measured: f64 = pads.iter().map(|pad| self.amps(*pad)).sum::<f64>().max(0.0);
            match self.takes(part, net, measured) {
                Takes::Amps(amps) if amps > measured => {
                    demand.loads.extend(kept.iter().map(|pad| (*pad, amps / kept.len() as f64)));
                }
                Takes::Amps(_) => {
                    let scale = pads.len() as f64 / kept.len() as f64;
                    demand
                        .loads
                        .extend(kept.into_iter().map(|pad| (pad, self.amps(pad) * scale)).filter(|(_, amps)| *amps > NOTHING));
                }
                Takes::Unknown => demand.unknown.push(part),
            }
        }
        demand
    }

    /// What somebody has stated for this part at this supply ("U2:/5V"), or for the part alone: then it is the supply to which its largest
    /// pads lead, and the others get next to nothing.
    fn stated(&self, part: usize, net: NetId) -> Option<f64> {
        let layout = &self.board.layout;
        let reference = &layout.parts[part].reference;
        if let Some(amps) = self.board.stated.get(&format!("{reference}:{}", layout.nets[net])) {
            return Some(*amps);
        }
        let amps = *self.board.stated.get(reference)?;
        let nets = layout.pads_of(part).iter().filter_map(|pad| pad.net);
        let nets = nets.filter(|net| self.board.circuit.nets[*net].role == Role::Supply);
        let area = |net: NetId| -> f64 {
            self.supply_pads(part, net).iter().map(|pad| layout.pads[*pad].size[0] * layout.pads[*pad].size[1]).sum()
        };
        let main = nets.max_by(|a, b| area(*a).total_cmp(&area(*b)));
        Some(if main == Some(net) { amps } else { 0.0 })
    }

    /// What a chip takes at full work.
    fn takes(&self, part: usize, net: NetId, measured: f64) -> Takes {
        /// Kinds of entries whose chips take some milliamperes at most by themselves, taken for one without a figure.
        const SMALL: [&str; 9] = ["analog", "logic", "memory", "sensors", "expanders", "usb", "regulators", "power", "displays"];
        const GUESS: f64 = 0.005;
        if let Some(amps) = self.stated(part, net) {
            return Takes::Amps(amps);
        }
        let own = &self.board.layout.parts[part];
        let is_small = is_small(&own.value, &own.description);
        let Some(known) = self.board.circuit.known.get(&own.reference) else {
            return if is_small { Takes::Amps(GUESS.max(measured)) } else { Takes::Unknown };
        };
        // rows of megahertz and the milliamperes at them
        let rows = known.params.get("run_ma").and_then(|rows| rows.as_array());
        let most = rows.into_iter().flatten().filter_map(|row| row.as_array()?.last()?.as_f64()).fold(0.0, f64::max) * 1e-3;
        let number = |name: &str| known.params.get(name).and_then(serde_json::Value::as_f64).unwrap_or(0.0);
        let figure = most.max(number("peak_ma") * 1e-3).max(number("supply_amps")).max(measured);
        if figure > NOTHING {
            Takes::Amps(figure)
        } else if SMALL.contains(&known.category.as_str()) || is_small {
            Takes::Amps(GUESS)
        } else {
            Takes::Unknown
        }
    }

    /// The part of a chip's current that jumps within nanoseconds. What a radio takes on top rises within microseconds.
    pub fn jumping(&self, pad: usize, amps: f64) -> f64 {
        /// For a processor whose figure is that of its radio or of its whole work.
        const LOGIC: f64 = 0.05;
        let layout = &self.board.layout;
        if layout.pads[pad].net.is_some_and(|net| self.demand(net).passing.contains(&pad)) {
            return 0.0;
        }
        let net = layout.pads[pad].net.unwrap_or_default();
        // somebody who knows how much it takes has not said how fast that changes
        if self.stated(layout.pads[pad].part, net).is_some() || self.board.stated.contains_key(&layout.nets[net]) {
            return 0.0;
        }
        let known = self.board.circuit.known.get(&layout.part_of(&layout.pads[pad]).reference);
        let has = |name: &str| known.is_some_and(|known| known.params.contains_key(name));
        if has("peak_ma") {
            let pins = self.supply_pads(layout.pads[pad].part, net).len().clamp(1, MOST_PINS) as f64;
            amps.min((LOGIC / pins).max(self.amps(pad)))
        } else {
            amps
        }
    }

    /// Through which part another supply feeds this one.
    pub(crate) fn fed_through(&self, net: NetId) -> Option<&Fed> {
        let find = || (0..self.board.circuit.nets.len()).map(|net| self.find_feed(net)).collect();
        self.shared.feeds.get_or_init(find)[net].as_ref()
    }

    fn find_feed(&self, net: NetId) -> Option<Fed> {
        let layout = &self.board.layout;
        let source = self.source(net)?;
        let part = layout.pads[source].part;
        let volts = |net: NetId| self.board.circuit.nets[net].volts.unwrap_or(0.0).abs();
        let supplies = |part: usize, other_than: NetId| {
            let nets = layout.pads_of(part).iter().filter_map(|pad| pad.net);
            let nets = nets.filter(move |own| *own != other_than && self.board.circuit.nets[*own].role == Role::Supply);
            nets.max_by(|a, b| volts(*a).total_cmp(&volts(*b)))
        };
        let through = |part: usize, converts: bool| {
            let from = supplies(part, net)?;
            Some(Fed { net: from, pads: self.supply_pads(part, from), converts })
        };
        match self.board.circuit.classes[part] {
            Class::Chip => {
                // some have their coil inside
                let known = self.board.circuit.known.get(&layout.parts[part].reference);
                let about = format!("{} {}", known.map_or("", |known| known.about.as_str()), layout.parts[part].description)
                    .to_uppercase();
                let says = ["BUCK", "BOOST", "STEP-DOWN", "STEP-UP", "DC/DC", "DC-DC"].iter().any(|word| about.contains(word));
                through(part, says || crate::converters::is_converter(self, part))
            }
            Class::Inductor | Class::Ferrite | Class::Resistor | Class::Diode | Class::Switch | Class::Other
                if layout.parts[part].pads <= 8 =>
            {
                through(part, false).or_else(|| {
                    // the coil of a converter: its other end is where the chip switches
                    let is_line = |own: &NetId| *own != net && self.board.circuit.nets[*own].role == Role::Signal;
                    let own_nets = layout.pads_of(part).iter().filter_map(|pad| pad.net);
                    let other = own_nets.filter(is_line).find(|_| self.board.circuit.classes[part] == Class::Inductor)?;
                    let pads = self.board.circuit.nets[other].pads.iter();
                    let chip =
                        pads.map(|pad| layout.pads[*pad].part).find(|own| self.board.circuit.classes[*own] == Class::Chip)?;
                    let from = supplies(chip, net)?;
                    Some(Fed { net: from, pads: self.supply_pads(chip, from), converts: true })
                })
            }
            _ => None,
        }
        .filter(|fed| !fed.pads.is_empty())
    }

    /// Every net but the grounds with what its copper does. Solving the copper is what takes time, so once for all who ask.
    pub fn along(&self) -> impl Iterator<Item = (NetId, &Along)> {
        let nets = self.board.circuit.nets.iter().enumerate().filter(|(_, net)| net.role != Role::Ground).map(|(id, _)| id);
        let nets: Vec<NetId> = nets.collect();
        let all = self.shared.along.get_or_init(|| host::thread::each(&nets, |net| self.flow(*net)));
        nets.into_iter().zip(all)
    }

    fn flow(&self, id: NetId) -> Along {
        let net = &self.board.circuit.nets[id];
        let is_supply = net.role == Role::Supply;
        // a supply as it is at full work, other lines as they were measured
        let mut currents: Vec<(usize, f64)> = net.pads.iter().map(|pad| (*pad, -self.amps(*pad))).collect();
        currents.retain(|(_, amps)| if is_supply { *amps < -1e-4 } else { amps.abs() > 1e-4 });
        if is_supply {
            let measured = currents.into_iter().map(|(pad, amps)| (pad, -amps)).collect();
            currents = together(measured, &self.demand(id).loads).into_iter().map(|(pad, amps)| (pad, -amps)).collect();
        }
        let most = currents.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)).filter(|(_, amps)| *amps > 0.0);
        let source = most.map(|(pad, _)| pad).or_else(|| self.source(id));
        let total: f64 = currents.iter().map(|(_, amps)| (-amps).max(0.0)).sum();
        let sinks = if is_supply { self.sinks(id) } else { Vec::new() };
        let is_felt = total >= SMALL && source.is_some();
        if !is_felt && sinks.is_empty() {
            return Along::default();
        }
        let network = Network::new(self.copper, id);
        let direct = source.and_then(|source| network.from_pad(source));
        let layout = &self.board.layout;
        let open = sinks.into_iter().map(|(part, is_plug, pads)| {
            let own = &layout.parts[part];
            let (carries, until) = direct.as_ref().and_then(|direct| self.carries(direct, id, &pads)).unzip();
            Open {
                part: self.board.part_name(own),
                value: own.value.clone(),
                net: layout.nets[id].clone(),
                is_plug,
                passes_on: self.demand(id).through.contains(&part),
                carries,
                until: until.unwrap_or_default(),
            }
        });
        let open = open.collect();
        let direct = direct.as_ref().filter(|_| is_felt);
        currents.retain(|(pad, _)| direct.is_some_and(|direct| direct.is_connected(*pad)));
        Along { flow: direct.map(|direct| direct.flow(&currents)), currents, total, open }
    }

    /// The parts on a supply whose current nobody knows, whether each is a plug, and its pads there.
    fn sinks(&self, id: NetId) -> Vec<(usize, bool, Vec<usize>)> {
        let layout = &self.board.layout;
        let demand = self.demand(id);
        let chips = demand.unknown.iter().chain(&demand.through).map(|part| (*part, false, self.supply_pads(*part, id)));
        // what is plugged in takes its current here too, unless it is where the current comes from
        let mut plugs: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for pad in self.board.circuit.nets[id].pads.iter().filter(|pad| self.class(**pad) == Class::Connector) {
            plugs.entry(layout.pads[*pad].part).or_default().push(*pad);
        }
        let from = self.source(id).map(|source| layout.pads[source].part);
        plugs.retain(|part, pads| {
            let is_known = self.board.stated.contains_key(&layout.parts[*part].reference)
                || pads.iter().any(|pad| self.amps(*pad).abs() > 1e-3);
            Some(*part) != from && !is_known && layout.parts[*part].is_fitted
        });
        chips.chain(plugs.into_iter().map(|(part, pads)| (part, true, pads))).collect()
    }

    /// Everything on the board whose current nobody knows, those with the least copper first.
    pub fn open(&self) -> Vec<Open> {
        let mut found: Vec<Open> = self.along().flat_map(|(_, own)| own.open.iter().cloned()).collect();
        found.sort_by(|a, b| {
            (a.is_plug, a.carries.unwrap_or(f64::MAX))
                .partial_cmp(&(b.is_plug, b.carries.unwrap_or(f64::MAX)))
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        found
    }

    /// Amperes that can flow from the source to these pads before the copper gets too warm or loses too much voltage.
    fn carries(&self, direct: &Direct, net: NetId, pads: &[usize]) -> Option<(f64, &'static str)> {
        let pads: Vec<usize> = pads.iter().copied().filter(|pad| direct.is_connected(*pad)).collect();
        let each = -1.0 / pads.len().max(1) as f64;
        let flow = direct.flow(&pads.iter().map(|pad| (*pad, each)).collect::<Vec<_>>());
        let tracks = flow.tracks.iter().map(|own| (Conductor::Track(own.track), own.amps.abs()));
        let vias = flow.vias.iter().map(|own| (Conductor::Via(own.via), own.amps.abs()));
        // the few that carry most of it for their width decide
        let warm = tracks.chain(vias).filter(|(_, share)| *share > 0.02);
        let warm =
            warm.map(|(own, share)| self.copper.capacity(own, crate::heat::WARM).value / share).fold(f64::INFINITY, f64::min);
        let lost = flow.pads.iter().filter(|(pad, _)| pads.contains(pad)).map(|(_, volts)| volts.value.abs()).fold(0.0, f64::max);
        let volts = self.board.circuit.nets[net].volts.map_or(f64::INFINITY, |volts| volts.abs() * crate::heat::DROP);
        let drop = if lost > 0.0 { volts / lost } else { f64::INFINITY };
        if pads.is_empty() || !warm.min(drop).is_finite() {
            return None;
        }
        Some(if warm < drop { (warm, "it gets 20 °C warmer") } else { (drop, "it takes 2 % of the voltage") })
    }
}

/// What was measured, and on top of it what flows at full work. Both see the same current at different places, the coil of a converter and its
/// chip for example, so the sum counts and not each pad.
fn together(measured: BTreeMap<usize, f64>, asked: &[(usize, f64)]) -> BTreeMap<usize, f64> {
    let there: f64 = measured.values().sum();
    let more = asked.iter().map(|(_, amps)| amps).sum::<f64>() - there;
    let over = |(pad, amps): &(usize, f64)| (*pad, (amps - measured.get(pad).copied().unwrap_or(0.0)).max(0.0));
    let excess: Vec<(usize, f64)> = asked.iter().map(over).collect();
    let all: f64 = excess.iter().map(|(_, amps)| amps).sum();
    let mut loads = measured;
    if more > 0.0 && all > 0.0 {
        for (pad, amps) in excess {
            *loads.entry(pad).or_insert(0.0) += amps * more / all;
        }
    }
    loads
}

/// Whether the number or the description of a part that the library does not have says that it is of a kind that takes milliamperes: logic of
/// the 74 series, memories of the 24, 25 and 93 series, expanders, sensors, converters of signals.
fn is_small(value: &str, description: &str) -> bool {
    const KINDS: [&str; 27] = [
        "EEPROM",
        "FLASH MEMORY",
        "SERIAL FLASH",
        "SRAM",
        "TRANSLAT",
        "LEVEL SHIFT",
        " GATE",
        "INVERTER",
        "SCHMITT",
        "FLIP-FLOP",
        "LATCH",
        "SHIFT REGISTER",
        "MULTIPLEXER",
        "EXPANDER",
        "SENSOR",
        "THERMOMETER",
        "ACCELEROMETER",
        "GYROSCOPE",
        "MAGNETOMETER",
        "ADC",
        "ANALOG TO DIGITAL",
        "ANALOG-TO-DIGITAL",
        "COMPARATOR",
        "SUPERVISOR",
        "VOLTAGE REFERENCE",
        "REAL TIME CLOCK",
        "REAL-TIME CLOCK",
    ];
    /// A driver of motors with a gate in its name takes what its motor takes.
    const LARGE: [&str; 9] = ["DRIVER", "REGULATOR", "DC/DC", "DC-DC", "BUCK", "BOOST", "CHARGER", "AMPLIFIER", "SWITCHING"];
    let (value, description) = (value.to_uppercase(), description.to_uppercase());
    // behind the letters of the maker: SN74LVC1G04, AT24C02, W25Q64, 93LC56
    let number = value.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    let follows = |digits: &str, letters: &[&str]| {
        number.strip_prefix(digits).is_some_and(|rest| letters.iter().any(|own| rest.starts_with(own)))
    };
    let is_series = follows("74", &["A", "H", "L", "V", "C", "F"])
        || follows("24", &["C", "L", "A", "F"])
        || follows("25", &["Q", "L", "A", "C", "X"])
        || follows("93", &["C", "L", "A"]);
    // an oscillator says its frequency
    let is_clock = value.ends_with("MHZ") && value.starts_with(|c: char| c.is_ascii_digit());
    is_series
        || is_clock
        || KINDS.iter().any(|kind| description.contains(kind)) && !LARGE.iter().any(|kind| description.contains(kind))
}

/// Where a supply comes from.
pub(crate) struct Fed {
    pub net: NetId,
    pub pads: Vec<usize>,
    /// Another voltage at another current.
    converts: bool,
}
