//! Supplies that sag and ring. The solver knows the voltages at rest, for direct currents. What a supply does in between, when a chip
//! suddenly takes more, comes from its capacitors, its copper and its regulator as a small linear network. It is advanced only when a
//! current changes, and only a dip that somebody can feel is shown to the board: chips that need more lose their supply, brown-out
//! detectors act.
use crate::copper::Curve;
use crate::finding::Story;
use crate::solver::NONE;
use crate::state::Core;
use crate::{Fabric, Kind, NetId, Ns, PartId, PinId, Sag, Severity};

/// Owner of the timers that follow a dip; the token is the number of the rail.
pub(crate) const RAIL_TIMERS: PartId = PartId(u32::MAX - 5);
/// Changes of a current that are less than this, and less than this share of it, wait until they are more.
const STEP_AMPS: f64 = 1e-3;
const STEP_SHARE: f64 = 0.05;
/// Dips of less than this are not shown to anybody.
const SHOWN: f64 = 0.02;
/// Share of the supply that a processor may lose before its brown-out detector may mind: how it is set is only known to the processor.
const PROCESSOR_SHARE: f64 = 0.04;
/// A dip is looked at again after this part of the time that it lasts already, but not sooner than after this long.
const AGAIN_SHARE: f64 = 0.5;
const AGAIN: Ns = 100;

/// One supply net as a network.
pub trait Supply {
    /// The supply pins of each chip on it.
    fn chips(&self) -> &[Vec<PinId>];
    /// The chip with this number now takes this current.
    fn load(&mut self, chip: usize, amps: f64);
    fn advance(&mut self, seconds: f64);
    /// Volts at a chip now, against what the direct currents alone would leave: negative while the supply sags.
    fn dip(&self, chip: usize) -> f64;
    /// The deepest dip of each chip from here on, and after how many seconds. `None` where it is less than `worth`, which is found out
    /// quickly.
    fn deepest(&self, worth: &[f64]) -> Vec<Option<(f64, f64)>>;
    /// What a switching converter leaves on it at a chip: its frequency, and volts from peak to peak.
    fn ripple(&self, _chip: usize) -> Option<(f64, f64)> {
        None
    }
    /// After so many seconds without a change it is at rest.
    fn calms_after(&self) -> f64;
    /// The dip over time, a value for each step.
    fn course(&self, chip: usize, step: f64, count: usize) -> Vec<f64>;
}

struct Rail {
    supply: Box<dyn Supply>,
    /// Up to when it has been advanced.
    at: Ns,
    amps: Vec<f64>,
    /// When it is at rest again.
    calm_at: Ns,
    /// When the present dip began, and when it is looked at next.
    since: Ns,
    next: Ns,
    /// A dip is being shown.
    low: bool,
    /// The deepest dip that each chip will have until then: whoever looks at a moment would miss it.
    worst: Vec<f64>,
    /// The deepest dip of each chip since the board is on.
    ever: Vec<f64>,
}

#[derive(Default)]
pub(crate) struct Rails {
    list: Vec<Rail>,
    /// Rail and chip of each pin, `NONE` for the others. Empty until the first current changes.
    of: Vec<(u32, u32)>,
    /// What is missing at each pin right now, and the most since a processor looked.
    dips: Vec<f64>,
    lowest: Vec<f64>,
    low: u32,
}

impl Core {
    /// Volts that a supply pin lacks for a moment.
    pub fn dip(&self, pin: PinId) -> f64 {
        if self.wires.rails.low == 0 { 0.0 } else { self.wires.rails.dips.get(pin.0 as usize).copied().unwrap_or(0.0) }
    }
    fn current_at(&self, pin: PinId) -> f64 {
        self.solver.drives[pin.0 as usize].load * self.volts(pin).unwrap_or(0.0)
    }
    fn open_rails(&mut self, supplies: Vec<Box<dyn Supply>>) {
        let mut rails = Rails {
            of: vec![(NONE, NONE); self.pins.len()],
            dips: vec![0.0; self.pins.len()],
            lowest: vec![0.0; self.pins.len()],
            ..Rails::default()
        };
        for mut supply in supplies {
            let mut amps = Vec::new();
            let ever = vec![0.0; supply.chips().len()];
            for (chip, pins) in supply.chips().iter().enumerate() {
                for pin in pins {
                    rails.of[pin.0 as usize] = (rails.list.len() as u32, chip as u32);
                }
                amps.push(pins.iter().map(|pin| self.current_at(*pin)).sum::<f64>());
            }
            // what flows already has flown for long
            amps.iter().enumerate().for_each(|(chip, amps)| supply.load(chip, *amps));
            supply.advance(10.0);
            rails.list.push(Rail {
                supply,
                at: self.at,
                amps,
                calm_at: 0,
                since: 0,
                next: Ns::MAX,
                low: false,
                worst: Vec::new(),
                ever,
            });
        }
        self.wires.rails = rails;
    }
    pub fn sags(&self) -> Vec<Sag> {
        let of = |rail: &Rail| -> Vec<Sag> {
            let chips = rail.supply.chips().iter().zip(&rail.ever);
            let sag = |(pins, dip): (&Vec<PinId>, &f64)| {
                pins.first().map(|pin| Sag { pin: *pin, net: NetId(self.net(*pin)), volts: -dip })
            };
            chips.filter_map(sag).collect()
        };
        self.wires.rails.list.iter().flat_map(of).collect()
    }
    /// A chip takes another current from now on.
    pub fn rail_load(&mut self, pin: PinId, amps: f64) {
        if self.wires.rails.of.is_empty() {
            let supplies = self.wires.supplies();
            self.open_rails(supplies);
        }
        let Some((rail, chip)) = self.wires.rails.of.get(pin.0 as usize).copied().filter(|(rail, _)| *rail != NONE) else {
            return;
        };
        let (at, chip) = (self.at, chip as usize);
        let Rail { supply, at: last, amps: told, calm_at, .. } = &mut self.wires.rails.list[rail as usize];
        let change = (amps - told[chip]).abs();
        if change < STEP_AMPS || change < STEP_SHARE * told[chip].max(amps) {
            return;
        }
        supply.advance(at.saturating_sub(*last) as f64 * 1e-9);
        supply.load(chip, amps);
        *last = at.max(*last);
        *calm_at = *last + (supply.calms_after() * 1e9) as Ns;
        told[chip] = amps;
        self.look_ahead(rail);
    }
    /// How far the supply of a chip may sag before somebody minds, and the least it needs. `None` if it has none now.
    fn margin(&self, pins: &[PinId]) -> Option<(f64, f64)> {
        let pin = *pins.first()?;
        let volts = self.volts(pin)?;
        let info = self.info(pin);
        let least = info.rails.iter().filter(|rail| pins.contains(&rail.supply)).map(|rail| rail.min).reduce(f64::max);
        if self.pins[pin.0 as usize].processor != NONE {
            return Some((PROCESSOR_SHARE * volts, volts * 0.9));
        }
        least.filter(|least| volts > *least).map(|least| (volts - least, least))
    }
    fn look_ahead(&mut self, rail: u32) {
        let entry = &self.wires.rails.list[rail as usize];
        let minds = |pins: &Vec<PinId>| self.margin(pins).map_or(f64::INFINITY, |(worth, _)| worth.max(SHOWN));
        let minds: Vec<f64> = entry.supply.chips().iter().map(minds).collect();
        // only what is clearly deeper than before is worth noting
        let deeper: Vec<f64> = entry.ever.iter().map(|ever| SHOWN.max(-1.05 * ever)).collect();
        let worth: Vec<f64> = minds.iter().zip(&deeper).map(|(minds, deeper)| minds.min(*deeper)).collect();
        let found = entry.supply.deepest(&worth);
        let mut next: Option<(f64, usize, f64)> = None;
        let mut worst = vec![0.0; found.len()];
        for (chip, (dip, after)) in found.into_iter().enumerate().filter_map(|(chip, deepest)| Some((chip, deepest?))) {
            if dip <= -minds[chip] {
                worst[chip] = dip;
                if next.is_none_or(|(first, ..)| after < first) {
                    next = Some((after, chip, dip));
                }
            }
            if dip <= -deeper[chip] {
                self.wires.rails.list[rail as usize].ever[chip] = dip;
            }
        }
        let Some((after, chip, dip)) = next else { return };
        let now = self.at;
        let due = now + (after * 1e9).ceil() as Ns;
        self.tell_of_dip(rail, chip, dip, after);
        let entry = &mut self.wires.rails.list[rail as usize];
        entry.worst = worst;
        if !entry.low {
            entry.since = now;
        }
        if due < entry.next {
            entry.next = due;
            self.schedule(due, RAIL_TIMERS, rail);
        }
    }
    fn tell_of_dip(&mut self, rail: u32, chip: usize, dip: f64, after: f64) {
        const POINTS: usize = 200;
        let supply = &self.wires.rails.list[rail as usize].supply;
        let pins = supply.chips()[chip].clone();
        let (Some((_, least)), Some(volts)) = (self.margin(&pins), self.volts(pins[0])) else { return };
        if volts + dip >= least {
            return; // only its brown-out detector may mind, and says so itself
        }
        let (part, net) = (self.reference(pins[0]).to_owned(), self.net_name(self.net(pins[0])).to_owned());
        let step = (after * 4.0).max(20e-9) / POINTS as f64;
        let course: Vec<f32> = supply.course(chip, step, POINTS).iter().map(|dip| (volts + dip) as f32).collect();
        let curve = Curve::new(self.label(pins[0]), step * 1e9, &course);
        self.report(Severity::Error, Kind::Power, &[&part, &net, "sag"], || {
            Story::new(format!("{net} sags at {part} when the currents on it change"))
                .volts("for a moment", Some(volts + dip))
                .volts("needed", Some(least))
                .curve(curve)
        });
    }
}

/// Between -1 and 1, up and down with the frequency.
fn triangle(now: Ns, hertz: f64) -> f64 {
    let phase = (now as f64 * 1e-9 * hertz).fract();
    if phase < 0.5 { 4.0 * phase - 1.0 } else { 3.0 - 4.0 * phase }
}

impl Fabric {
    /// The lowest voltage at a supply pin since the last call. For processors, which look at their supply now and then: a brown-out detector
    /// does not miss what happened in between.
    pub fn lowest_volts(&mut self, pin: PinId) -> Option<f64> {
        let volts = self.core.volts(pin)?;
        let lowest = self.core.wires.rails.lowest.get_mut(pin.0 as usize).map_or(0.0, std::mem::take);
        Some(volts + lowest.min(self.core.dip(pin)))
    }
    /// The voltage at a pin at this very moment, as a converter samples it: with what the supply does between two changes of current, however
    /// little, and with the ripple of a switching regulator. `volts` leaves out what no chip would mind.
    pub fn volts_now(&mut self, pin: PinId) -> Option<f64> {
        let mut volts = self.core.volts(pin)?;
        if let Some(air) = self.core.wires.air {
            let net = crate::NetId(self.core.net(pin));
            volts += self.picked_up(net) * triangle(self.core.at, air.hertz);
        }
        let of = self.core.wires.rails.of.get(pin.0 as usize).copied();
        let Some((rail, chip)) = of.filter(|(rail, _)| *rail != NONE) else { return Some(volts) };
        let now = self.core.at;
        let entry = &mut self.core.wires.rails.list[rail as usize];
        let dip = if now < entry.calm_at {
            entry.supply.advance(now.saturating_sub(entry.at) as f64 * 1e-9);
            entry.at = entry.at.max(now);
            entry.supply.dip(chip as usize)
        } else {
            0.0
        };
        let ripple = entry.supply.ripple(chip as usize).map_or(0.0, |(hertz, volts)| volts / 2.0 * triangle(now, hertz));
        Some(volts + dip + ripple)
    }
    /// A dip has got to where it matters, or is looked at again.
    pub(crate) fn rail_due(&mut self, rail: u32) {
        let now = self.core.now;
        let Some(entry) = self.core.wires.rails.list.get_mut(rail as usize).filter(|entry| entry.next <= now) else { return };
        entry.supply.advance((now - entry.at.min(now)) as f64 * 1e-9);
        (entry.at, entry.next) = (now, Ns::MAX);
        let was_low = entry.low;
        entry.low = false;
        let worst = std::mem::take(&mut entry.worst);
        let deepest = |chip: usize| worst.get(chip).copied().unwrap_or(0.0);
        let dips: Vec<f64> = (0..entry.supply.chips().len()).map(|chip| entry.supply.dip(chip).min(deepest(chip))).collect();
        for (chip, dip) in dips.into_iter().enumerate() {
            let dip = if dip < -SHOWN { dip } else { 0.0 };
            let entry = &mut self.core.wires.rails.list[rail as usize];
            entry.low |= dip != 0.0;
            let pins = entry.supply.chips()[chip].clone();
            for pin in &pins {
                self.core.wires.rails.dips[pin.0 as usize] = dip;
                let lowest = &mut self.core.wires.rails.lowest[pin.0 as usize];
                *lowest = lowest.min(dip);
            }
        }
        let entry = &mut self.core.wires.rails.list[rail as usize];
        let is_low = entry.low;
        if is_low {
            // from the deepest point back to where it was
            let again = AGAIN.max(((now - entry.since) as f64 * AGAIN_SHARE) as Ns);
            entry.next = now + again;
            self.core.schedule(now + again, RAIL_TIMERS, rail);
        }
        self.core.wires.rails.low = self.core.wires.rails.low + u32::from(is_low) - u32::from(was_low);
        if !(is_low || was_low) {
            return;
        }
        let entry = &self.core.wires.rails.list[rail as usize];
        let pins: Vec<PinId> = entry.supply.chips().iter().filter_map(|pins| pins.first().copied()).collect();
        for pin in &pins {
            self.update_power(self.core.pins[pin.0 as usize].part.0 as usize);
        }
        if let Some(net) = pins.first().map(|pin| self.core.net(*pin))
            && self.core.nets[net as usize].watched
        {
            self.raise_volts(net);
        }
    }
}
