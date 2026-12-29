//! Node voltages: an exact nodal solve of only what changed.
//!
//! Every net is a node. A pin is a voltage behind a resistance, a load or a current; parts between two nets
//! are edges. Supply rails tie the whole board together through pull-ups, so solving "everything connected"
//! would mean the whole board for each chip select. Nets are therefore split in two kinds: *stiff* ones, held
//! by a driver of an ohm or less (directly or through a fuse, bead or switched-on FET), and the rest. A change
//! on a signal net solves that net and what hangs on it with the rails as fixed voltages; the rails are only
//! solved again when the current drawn from them moved enough to matter. The two halves repeat until both
//! agree to within `TOLERANCE`, which takes an extra round or two because their coupling is weak.
//!
//! A high output does not make current, it passes on what its chip gets from its supply: see `feeds`.
//!
//! A logic output is a resistor only near its rail. With volts across it, because another output pulls the other way, its
//! transistor saturates, and the stronger of the two wins more clearly than two resistors would say.
//!
//! Most wires between chips have nothing on them but pins. They need no equations: their voltage follows at once when a
//! pin changes.
use crate::feeds::Feed;
use crate::{PartId, PinId};
use std::collections::BTreeMap;

pub(crate) const NONE: u32 = u32::MAX;
/// A driver at least this strong makes its net stiff.
pub(crate) const STIFF: f64 = 1.0;
/// Stiffness spreads through connections at least this good.
const STRONG: f64 = 0.1;
/// Insulation of a net with a diode or FET on it. Decides which way "no current" leans, so that a diode does
/// not hold up the voltage on its own anode.
const LEAK: f64 = 1e-9;
/// Everything hanging on a rail is solved again when the rail moved by this much. Dozens of pull-ups hang on a
/// rail, so this must not happen on every edge of a signal: 3.3 V / 10k into 50 mOhm is 16 uV.
pub(crate) const TOLERANCE: f64 = 200e-6;
/// The rail alone is cheap: solve it again when the current drawn from it moves it by this share of the above.
pub(crate) const RAIL_SHARE: f64 = 0.1;
/// Outputs that fight each other take milliamperes from their supplies and stop again with every edge. Their supplies hear of it at
/// once when it moves them by this much, and otherwise when small changes are caught up with.
pub(crate) const FED_TOLERANCE: f64 = 2e-3;
/// Conductance of logic outputs: transistors, unlike pull-ups and supplies.
const LOGIC: std::ops::Range<f64> = 1.0 / 250.0..STIFF;
/// Up to this many volts across it an output is as good as a resistor. Data sheets give its resistance at 0.4 to 0.5 V.
const KNEE: f64 = 0.5;
/// Volts across it at which it carries all the current it can, as a share of the high level: gate voltage minus threshold.
/// An estimate from the square law of a MOS transistor with a threshold of a quarter of the supply; data sheets seldom tell.
const SATURATES: f64 = 0.75;
/// High level of an output that is low, when no other output on the wire tells.
const USUAL: f64 = 3.3;
/// Rounds until fighting outputs agree on a voltage, and how closely.
const FIGHT_ROUNDS: usize = 60;
const FIGHT_CLOSE: f64 = 1e-3;
/// Current that is worth solving a rail again for when it has to be exact.
pub(crate) const EXACT_AMPS: f64 = 1e-7;
/// Times that a solution may take for each net before it counts as endless, at first and after that has happened once. A handful is
/// normal.
const ROUNDS: usize = 1000;
const ROUNDS_FAILED: usize = 50;
/// Smaller moves are not worth waking anybody, usually and when it has to be exact: a supply of 20 milliohms gives 5 uA more
/// when it sags by a tenth of a microvolt.
const NOTICE: f64 = 1e-7;
const NOTICE_EXACT: f64 = 1e-9;

/// What one pin does to its net. Zero siemens means the pin does not drive.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Drive {
    pub volts: f64,
    pub siemens: f64,
    /// Supply current taken by the part, as a conductance to ground so it can never pull a rail below zero.
    pub load: f64,
    /// Current forced into the net, for regulators in current limit.
    pub amps: f64,
}

/// A resistor, or a branch that a part switches: at zero current `volts(a) - volts(b) == emf`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Edge {
    pub a: u32,
    pub b: u32,
    /// Zero = open.
    pub siemens: f64,
    pub emf: f64,
    pub part: PartId,
    /// Set for branches, clear for resistors.
    pub switched: bool,
    /// The charge of a capacitor on a signal wire (`charge.rs`). It never moves a supply.
    pub keeps: bool,
}

impl Edge {
    pub fn new(a: u32, b: u32, siemens: f64, part: PartId) -> Self {
        Self { a, b, siemens, emf: 0.0, part, switched: false, keeps: false }
    }
}

/// The pin that last changed what it does to a wire, and how strongly it drives since: zero siemens if it has let go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Mover {
    pub pin: u32,
    pub siemens: f32,
    /// After it has let go: the strongest of those that are left, which move the wire then. `Core::with_holder` fills it in.
    pub held: f32,
}
impl Default for Mover {
    fn default() -> Self {
        Self { pin: NONE, siemens: 0.0, held: 0.0 }
    }
}

/// Lists of ids per net, flattened.
#[derive(Debug, Clone, Default)]
pub(crate) struct Lists {
    start: Vec<u32>,
    items: Vec<u32>,
}

impl Lists {
    pub fn new(count: usize, pairs: impl Iterator<Item = (u32, u32)> + Clone) -> Self {
        let mut start = vec![0; count + 1];
        for (list, _) in pairs.clone() {
            start[list as usize + 1] += 1;
        }
        for i in 0..count {
            start[i + 1] += start[i];
        }
        let mut next = start.clone();
        let mut items = vec![0; start[count] as usize];
        for (list, item) in pairs {
            let slot = &mut next[list as usize];
            items[*slot as usize] = item;
            *slot += 1;
        }
        Self { start, items }
    }
    pub fn range(&self, list: u32) -> std::ops::Range<usize> {
        match self.start.get(list as usize..(list as usize).saturating_add(2)) {
            Some(&[from, to]) => from as usize..to as usize,
            _ => 0..0,
        }
    }
    pub fn at(&self, index: usize) -> u32 {
        self.items[index]
    }
    pub fn of(&self, list: u32) -> &[u32] {
        &self.items[self.range(list)]
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Solver {
    /// NaN = floating.
    pub volts: Vec<f64>,
    pub drives: Vec<Drive>,
    pub edges: Vec<Edge>,
    pub net_pins: Lists,
    pub net_edges: Lists,
    /// Outputs that get what they drive high from a supply net. By pin (`NONE` for pins that are sources of their own), by the
    /// net of the pin and by supply.
    pub feeds: Vec<Feed>,
    /// Who moved each signal last, and how often it was moved. Empty while the wires are ideal, as is the signal of each net.
    pub movers: Vec<Mover>,
    /// Counts up when the resistance between two nets changes.
    pub rewired: u32,
    pub moves: Vec<u64>,
    signals: Vec<u32>,
    pub(crate) feed_of: Vec<u32>,
    pub feeds_on: Lists,
    pub feeds_from: Lists,
    /// Conductance, and current at zero volts, of all pins together that are fed from a stiff net and give or take current.
    pub(crate) drawn: Vec<(f64, f64)>,
    /// Nets that have fed pins, those with one that has been high, and those with one that gave or took current when it was
    /// last looked at.
    pub(crate) feeds_pins: Vec<bool>,
    pub(crate) gives: Vec<bool>,
    pub(crate) draws: Vec<bool>,
    /// Share of its conductance that is left to a pin, see `SATURATES`. And the nets with a pin that has lost some.
    pub(crate) bends: Vec<f64>,
    bent: Vec<bool>,
    pin_net: Vec<u32>,
    /// The 0 V reference, or `NONE`.
    pub(crate) ground: u32,
    leaky: Vec<bool>,
    /// Supplies and ground, and the nets with a charge on them or at their other side.
    supply: Vec<bool>,
    charged: Vec<bool>,
    pub(crate) stiff: Vec<bool>,
    /// Nets that are not part of a circuit: no edges, no output whose supply is weak, and not ground.
    pub(crate) plain: Vec<bool>,
    /// Plain nets whose voltage matters to nobody but the logic levels of their pins.
    pub(crate) signal_only: Vec<bool>,
    /// Rail voltage the signal nets were last solved with.
    pub(crate) published: Vec<f64>,
    /// Change of current drawn from a rail since it was last solved: by parts between nets, and by the outputs that it feeds.
    pub(crate) pending: Vec<f64>,
    pub(crate) pending_fed: Vec<f64>,
    /// Resistance between a stiff net and what holds it, along one path: at least the true source resistance.
    pub(crate) source_ohms: Vec<f64>,
    dirty: Vec<u32>,
    is_dirty: Vec<bool>,
    stiffness_changed: bool,
    /// `TOLERANCE`, except in tests that want to see the exact solution.
    pub(crate) tolerance: f64,
    /// Every change counts, however small: see `catch_up`. And something small has been left alone since.
    pub exact: bool,
    pub leftover: bool,
    /// `solve` has had to give up before, and how many blocks of nets it has solved in all.
    failed: bool,
    pub work: u64,
    /// Nets whose voltage or drivers moved since the list was last taken.
    changed: Vec<u32>,
    is_changed: Vec<bool>,
    /// What pins and edges of plug-ins that are pulled out would do if they were in.
    loose_pins: BTreeMap<usize, Drive>,
    loose_edges: BTreeMap<usize, (f64, f64)>,
    pub(crate) block: Vec<u32>,
    pub(crate) slot: Vec<u32>,
    pub(crate) matrix: Vec<f64>,
    rhs: Vec<f64>,
}

impl Solver {
    /// `pin_net` maps every pin to its net or `NONE`. `edges` is final; branches may start open.
    pub fn build(&mut self, nets: usize, pin_net: Vec<u32>, ground: Option<u32>) {
        let soldered = pin_net.iter().enumerate().filter(|(_, n)| **n != NONE).map(|(pin, net)| (*net, pin as u32));
        self.net_pins = Lists::new(nets, soldered);
        let ends = self.edges.iter().enumerate().filter(|(_, e)| e.a != e.b && e.a != NONE && e.b != NONE);
        self.net_edges = Lists::new(nets, ends.flat_map(|(i, e)| [(e.a, i as u32), (e.b, i as u32)]));
        self.drives.resize(pin_net.len(), Drive::default());
        self.feed_of.resize(pin_net.len(), NONE);
        self.bends = vec![1.0; pin_net.len()];
        self.bent = vec![false; nets];
        self.pin_net = pin_net;
        self.ground = ground.unwrap_or(NONE);
        self.volts = vec![f64::NAN; nets];
        if let Some(ground) = ground {
            self.volts[ground as usize] = 0.0;
        }
        self.supply = vec![false; nets];
        self.charged = vec![false; nets];
        self.leaky = vec![false; nets];
        for edge in self.edges.iter().filter(|e| e.switched) {
            for net in [edge.a, edge.b] {
                if net != NONE {
                    self.leaky[net as usize] = true;
                    self.charged[net as usize] |= edge.keeps;
                }
            }
        }
        self.plain = (0..nets as u32).map(|net| self.is_bare(net)).collect();
        self.signal_only = self.plain.clone();
        self.stiff = vec![false; nets];
        self.published = vec![f64::NAN; nets];
        self.pending = vec![0.0; nets];
        self.pending_fed = vec![0.0; nets];
        self.source_ohms = vec![0.0; nets];
        self.is_dirty = vec![true; nets];
        self.dirty = (0..nets as u32).rev().collect();
        self.is_changed = vec![true; nets];
        self.changed = (0..nets as u32).rev().collect();
        self.slot = vec![NONE; nets];
        self.stiffness_changed = true;
        self.tolerance = TOLERANCE;
        self.list_feeds();
    }

    /// Which nets are supplies or ground. After `build`.
    pub fn set_supplies(&mut self, supply: Vec<bool>) {
        self.supply = supply;
    }
    /// A source of an ohm or less is on this net, or soldered to it through next to nothing: it is a supply, whatever it is called.
    pub fn is_supplied(&self, net: u32) -> bool {
        let mut nets = vec![net];
        let mut next = 0;
        while let Some(net) = nets.get(next).copied() {
            next += 1;
            if self.net_pins.of(net).iter().any(|pin| self.drives[*pin as usize].siemens >= STIFF) {
                return true;
            }
            for edge in self.net_edges.of(net).iter().map(|index| &self.edges[*index as usize]) {
                let other = if edge.a == net { edge.b } else { edge.a };
                if !edge.switched && edge.siemens >= STRONG && other != self.ground && !nets.contains(&other) {
                    nets.push(other);
                }
            }
        }
        false
    }

    /// A wire with nothing on it but pins.
    pub(crate) fn is_bare(&self, net: u32) -> bool {
        net != self.ground && self.net_edges.range(net).is_empty()
    }
    /// What a pin itself puts into its net: a conductance and the current at zero volts.
    fn own(&self, pin: usize) -> (f64, f64) {
        let drive = &self.drives[pin];
        if self.passes_on(pin) {
            (drive.load, drive.amps)
        } else {
            let siemens = drive.siemens * self.bends[pin];
            (siemens + drive.load, siemens * drive.volts + drive.amps)
        }
    }
    /// Outputs on this net fight each other. Their current may be small, since they saturate.
    pub fn is_fought_over(&self, net: u32) -> bool {
        self.bent.get(net as usize).copied().unwrap_or(false)
    }
    /// This pin is one of them.
    pub fn is_bent(&self, pin: usize) -> bool {
        self.bends.get(pin).is_some_and(|bend| *bend < 1.0)
    }
    /// A push-pull output of a chip with a supply worth the name. Without one its transistors do what they like.
    fn is_logic(&self, pin: usize) -> bool {
        LOGIC.contains(&self.drives[pin].siemens) && !self.passes_on(pin)
    }
    /// An output holds this net, not only resistors.
    pub fn is_driven_by_logic(&self, net: u32) -> bool {
        self.net_pins.of(net).iter().any(|pin| self.is_logic(*pin as usize))
    }
    /// Lowest and highest voltage that the logic outputs on a net drive.
    fn logic_range(&self, net: u32) -> (f64, f64) {
        let pins = self.net_pins.of(net).iter().map(|pin| *pin as usize).filter(|pin| self.is_logic(*pin));
        pins.map(|pin| self.drives[pin].volts)
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), volts| (low.min(volts), high.max(volts)))
    }
    /// Bends the outputs on a net to what they carry at this voltage while they fight; into resistors alone the figures of
    /// the data sheets hold as they are. True if that changed anything.
    fn saturate(&mut self, net: u32, volts: f64, fight: bool, high: f64) -> bool {
        let pins = self.net_pins.range(net);
        let all_live = self.plain[net as usize];
        let full = (SATURATES * if high > 0.0 { high } else { USUAL } - KNEE).max(0.1);
        let (mut changed, mut bent) = (false, false);
        for index in pins {
            let pin = self.net_pins.at(index) as usize;
            let drive = &self.drives[pin];
            let drop = (drive.volts - volts).abs();
            let wanted = if fight && drop > KNEE && LOGIC.contains(&drive.siemens) && (all_live || !self.passes_on(pin)) {
                let over = (drop - KNEE).min(full);
                (KNEE + over - over * over / (2.0 * full)) / drop
            } else {
                1.0
            };
            bent |= wanted < 1.0;
            let old = self.bends[pin];
            if (wanted - old).abs() > FIGHT_CLOSE || (wanted == 1.0 && old != 1.0) {
                changed = true;
                self.bends[pin] = if wanted == 1.0 { 1.0 } else { f64::midpoint(old, wanted) };
                if let Some(feed) = self.feeds.get_mut(self.feed_of[pin] as usize).filter(|feed| feed.siemens > 0.0) {
                    feed.siemens = self.drives[pin].siemens * self.bends[pin];
                }
            }
        }
        self.bent[net as usize] = bent || changed;
        changed
    }
    /// The voltage of a net without edges.
    fn plain_volts(&self, net: u32) -> f64 {
        let (mut total, mut current) = (0.0, 0.0);
        for index in self.net_pins.range(net) {
            let pin = self.net_pins.at(index) as usize;
            let (drive, siemens) = (&self.drives[pin], self.drives[pin].siemens * self.bends[pin]);
            total += siemens + drive.load;
            current += siemens * drive.volts + drive.amps;
        }
        if total > 0.0 { current / total } else { f64::NAN }
    }

    pub(crate) fn touch(&mut self, net: u32) {
        if let Some(flag) = self.is_dirty.get_mut(net as usize)
            && !std::mem::replace(flag, true)
        {
            self.dirty.push(net);
        }
    }
    fn mark_changed(&mut self, net: u32) {
        if let Some(flag) = self.is_changed.get_mut(net as usize)
            && !std::mem::replace(flag, true)
        {
            self.changed.push(net);
        }
    }
    pub fn needs_solving(&self) -> bool {
        !(self.dirty.is_empty() && self.changed.is_empty())
    }
    /// The net that has moved, if it is the only one and nothing else can move because of it.
    pub fn take_single(&mut self) -> Option<u32> {
        match self.changed[..] {
            [net] if self.dirty.is_empty() && self.signal_only[net as usize] => self.next_changed(),
            _ => None,
        }
    }
    /// The same for one that has just moved, whatever else is still to be solved.
    pub fn take_own(&mut self, net: u32) -> bool {
        let is_alone = self.changed.last() == Some(&net) && self.signal_only[net as usize] && !self.is_dirty[net as usize];
        is_alone && self.next_changed().is_some()
    }
    /// Something reacts to the voltage of this net: it always takes the long way through `Fabric::settle`.
    pub fn watch(&mut self, net: u32) {
        if let Some(flag) = self.signal_only.get_mut(net as usize) {
            *flag = false;
        }
    }
    /// Give up on a board that never settles.
    pub fn abandon(&mut self) {
        while let Some(net) = self.dirty.pop() {
            self.is_dirty[net as usize] = false;
        }
        while self.next_changed().is_some() {}
    }
    pub fn next_changed(&mut self) -> Option<u32> {
        let net = self.changed.pop()?;
        self.is_changed[net as usize] = false;
        Some(net)
    }
    pub fn is_ground(&self, net: u32) -> bool {
        net != NONE && net == self.ground
    }
    /// Something strong holds a net below the one or above the other voltage: a pin, a battery, or a net that is beyond them itself. A clamp
    /// that conducts is strong too, but it takes the current away.
    pub fn is_pushed_beyond(&self, net: u32, low: f64, high: f64) -> bool {
        const NO_AMPS: f64 = 1e-5;
        let own = self.volts[net as usize];
        let beyond = |volts: f64| volts < low || volts > high;
        let by_pin = |pin: &u32| {
            let drive = &self.drives[*pin as usize];
            drive.siemens > 1e-3 && beyond(drive.volts)
        };
        let by_edge = |edge: &u32| {
            let edge = &self.edges[*edge as usize];
            let (other, emf) = if edge.a == net { (edge.b, edge.emf) } else { (edge.a, -edge.emf) };
            let to = self.volts[other as usize] + emf;
            let amps = (to - own) * edge.siemens * if own > high { 1.0 } else { -1.0 };
            edge.siemens >= STRONG && (self.is_ground(other) || self.is_stiff(other)) && beyond(to) && amps > -NO_AMPS
        };
        self.net_pins.of(net).iter().any(by_pin) || self.net_edges.of(net).iter().any(by_edge)
    }
    pub fn is_stiff(&self, net: u32) -> bool {
        self.stiff.get(net as usize).copied().unwrap_or(false)
    }

    /// Notes from now on who moves which signal. Without signals it does not.
    pub fn follow_movers(&mut self, signals: Vec<u32>) {
        self.movers = vec![Mover::default(); signals.len()];
        self.moves = vec![0; signals.len()];
        self.signals = signals;
    }
    pub fn mover_of(&self, net: u32) -> Option<Mover> {
        let signal = *self.signals.get(net as usize)?;
        self.movers.get(signal as usize).copied().filter(|mover| mover.pin != NONE)
    }
    /// Returns false when nothing changed.
    pub fn set_drive(&mut self, pin: usize, drive: Drive) -> bool {
        if !self.loose_pins.is_empty()
            && let Some(kept) = self.loose_pins.get_mut(&pin)
        {
            *kept = drive;
            return false;
        }
        let feed = self.feed_of[pin];
        let mut drive = drive;
        if feed == NONE && self.drives[pin] == drive || feed != NONE && !self.ask(feed as usize, &mut drive) {
            return false;
        }
        let old = std::mem::replace(&mut self.drives[pin], drive);
        let net = self.pin_net.get(pin).copied().unwrap_or(NONE);
        if let Some(signal) = self.signals.get(net as usize)
            && let Some(mover) = self.movers.get_mut(*signal as usize)
        {
            *mover = Mover { pin: pin as u32, siemens: drive.siemens as f32, held: 0.0 };
            self.moves[*signal as usize] += 1;
        }
        let strong = old.siemens.max(drive.siemens) >= STIFF;
        if !strong && self.plain.get(net as usize) == Some(&true) && !self.is_dirty[net as usize] {
            let (mut total, mut current) = (0.0, 0.0);
            let (mut low, mut high) = (f64::INFINITY, f64::NEG_INFINITY);
            for index in self.net_pins.range(net) {
                let drive = &self.drives[self.net_pins.at(index) as usize];
                total += drive.siemens + drive.load;
                current += drive.siemens * drive.volts + drive.amps;
                if LOGIC.contains(&drive.siemens) {
                    (low, high) = (low.min(drive.volts), high.max(drive.volts));
                }
            }
            let mut volts = if total > 0.0 { current / total } else { f64::NAN };
            let fight = high - low > KNEE;
            if fight || self.bent[net as usize] {
                for _ in 0..FIGHT_ROUNDS {
                    if !self.saturate(net, volts, fight, high) {
                        break;
                    }
                    volts = self.plain_volts(net);
                }
            }
            self.volts[net as usize] = volts;
            // no current flows out of an output that alone decides
            if self.gives[net as usize] && (self.draws[net as usize] || (volts - high).abs() > NOTICE) {
                self.tell(net);
            }
        } else {
            self.stiffness_changed |= strong && old.siemens != drive.siemens;
            self.touch(net);
        }
        self.mark_changed(net);
        true
    }
    pub fn set_edge(&mut self, index: usize, siemens: f64, emf: f64) {
        if !self.loose_edges.is_empty()
            && let Some(kept) = self.loose_edges.get_mut(&index)
        {
            *kept = (siemens, emf);
            return;
        }
        let edge = &mut self.edges[index];
        if (edge.siemens, edge.emf) == (siemens, emf) {
            return;
        }
        if edge.siemens != siemens {
            self.stiffness_changed |= edge.siemens.max(siemens) >= STRONG;
            self.rewired = self.rewired.wrapping_add(1);
        }
        (edge.siemens, edge.emf) = (siemens, emf);
        for net in [edge.a, edge.b] {
            self.touch(net);
            self.mark_changed(net);
        }
    }

    /// Takes pins and what is between them out of the circuit, or puts them back in as they are by then.
    pub fn plug(&mut self, pins: &[PinId], part: PartId, plugged: bool) {
        let own: Vec<usize> = self.edges.iter().enumerate().filter(|(_, e)| e.part == part).map(|(at, _)| at).collect();
        for index in own {
            if plugged {
                let Some((siemens, emf)) = self.loose_edges.remove(&index) else { continue };
                self.set_edge(index, siemens, emf);
            } else if !self.loose_edges.contains_key(&index) {
                let kept = (self.edges[index].siemens, self.edges[index].emf);
                self.set_edge(index, 0.0, 0.0);
                self.loose_edges.insert(index, kept);
            }
        }
        for pin in pins.iter().map(|pin| pin.0 as usize) {
            if plugged {
                let Some(drive) = self.loose_pins.remove(&pin) else { continue };
                self.set_drive(pin, drive);
            } else if !self.loose_pins.contains_key(&pin) {
                let kept = self.asked(pin);
                self.set_drive(pin, Drive::default());
                self.loose_pins.insert(pin, kept);
            }
            self.mark_changed(self.pin_net[pin]);
        }
    }

    /// Current from `a` to `b` through an edge.
    pub fn edge_amps(&self, index: usize) -> f64 {
        let edge = &self.edges[index];
        if edge.siemens == 0.0 || edge.a == NONE || edge.b == NONE {
            return 0.0;
        }
        let mut across = self.volts[edge.a as usize] - self.volts[edge.b as usize];
        if edge.keeps {
            across = self.volts[edge.a as usize] - finite(self.volts[edge.b as usize]); // a supply that floats is empty
        }
        if across.is_nan() { 0.0 } else { (across - edge.emf) * edge.siemens }
    }
    /// Current a pin pushes into its net.
    pub fn pin_amps(&self, pin: usize) -> f64 {
        let volts = self.volts.get(self.pin_net[pin] as usize).copied().unwrap_or(f64::NAN);
        if volts.is_nan() {
            return 0.0;
        }
        let (siemens, amps) = self.own(pin);
        let fed = if self.passes_on(pin) { self.feed_amps(self.feed_of[pin] as usize) } else { 0.0 };
        amps - volts * siemens + fed
    }

    /// False if the voltages chase each other without end.
    pub fn solve(&mut self) -> bool {
        if std::mem::take(&mut self.stiffness_changed) {
            self.find_stiff();
        }
        let budget = if self.failed { ROUNDS_FAILED } else { ROUNDS } * (self.volts.len() + 10);
        let mut left = budget;
        while let Some(net) = self.dirty.pop() {
            if self.is_dirty[net as usize] {
                self.solve_block(net);
                left -= 1;
                if left == 0 {
                    self.failed = true;
                    break;
                }
            }
        }
        self.work += (budget - left) as u64;
        left > 0
    }

    /// Has everything solved again that was left alone because it was small. After the next `solve` what flows into a net flows
    /// out of it, to within `EXACT_AMPS` or so. Counts until `exact` is cleared.
    pub fn catch_up(&mut self) {
        (self.exact, self.leftover) = (true, false);
        for net in 0..self.volts.len() {
            if self.lags(net) {
                self.touch(net as u32);
            }
        }
    }
    fn lags(&self, net: usize) -> bool {
        self.stiff[net]
            && (self.pending[net].abs().max(self.pending_fed[net].abs()) > EXACT_AMPS
                || (self.volts[net] - self.published[net]).abs() > NOTICE)
    }
    /// Nothing is left for `catch_up`.
    pub fn is_exact(&self) -> bool {
        self.dirty.is_empty() && (0..self.volts.len()).all(|net| !self.lags(net))
    }

    fn find_stiff(&mut self) {
        let mut stack = std::mem::take(&mut self.block);
        stack.clear();
        for net in 0..self.volts.len() as u32 {
            let strongest = self.net_pins.of(net).iter().map(|pin| self.drives[*pin as usize].siemens).fold(0.0, f64::max);
            if net == self.ground || strongest >= STIFF {
                self.source_ohms[net as usize] = if net == self.ground { 0.0 } else { 1.0 / strongest };
                self.slot[net as usize] = 0;
                stack.push(net);
            }
        }
        while let Some(net) = stack.pop() {
            for index in self.net_edges.range(net) {
                let edge = &self.edges[self.net_edges.at(index) as usize];
                let other = if edge.a == net { edge.b } else { edge.a };
                if edge.siemens >= STRONG && self.slot[other as usize] == NONE {
                    self.source_ohms[other as usize] = self.source_ohms[net as usize] + 1.0 / edge.siemens;
                    self.slot[other as usize] = 0;
                    stack.push(other);
                }
            }
        }
        for net in 0..self.volts.len() {
            let stiff = std::mem::replace(&mut self.slot[net], NONE) == 0;
            if stiff != self.stiff[net] {
                self.stiff[net] = stiff;
                self.published[net] = f64::NAN;
                (self.pending[net], self.pending_fed[net]) = (0.0, 0.0);
                self.touch(net as u32);
                self.change_sides(net as u32);
                // small moves of a stiff net are news to its neighbours when it no longer is one
                for index in self.net_edges.range(net as u32) {
                    let edge = &self.edges[self.net_edges.at(index) as usize];
                    self.touch(if edge.a == net as u32 { edge.b } else { edge.a });
                }
            }
        }
        self.find_plain();
        self.block = stack;
    }

    /// Solve `start` together with everything of its own kind that it is joined to.
    fn solve_block(&mut self, start: u32) {
        let stiff = self.stiff[start as usize];
        self.is_dirty[start as usize] = false;
        if start == self.ground {
            self.publish(start, f64::NAN);
            self.tell(start);
            return;
        }
        self.block.clear();
        self.block.push(start);
        self.slot[start as usize] = 0;
        let mut next = 0;
        while let Some(net) = self.block.get(next).copied() {
            next += 1;
            self.is_dirty[net as usize] = false;
            if !stiff && (self.gives[net as usize] || self.feeds_pins[net as usize]) {
                self.join_fed(net);
            }
            for index in self.net_edges.range(net) {
                let edge = &self.edges[self.net_edges.at(index) as usize];
                let other = if edge.a == net { edge.b } else { edge.a };
                let joins = edge.siemens > 0.0
                    && !edge.keeps
                    && other != self.ground
                    && self.stiff[other as usize] == stiff
                    && (!stiff || edge.siemens >= STRONG);
                if joins && self.slot[other as usize] == NONE {
                    self.slot[other as usize] = self.block.len() as u32;
                    self.block.push(other);
                }
            }
        }

        // outputs on a supply net do not move it
        let ranges = self.block.iter().filter(|_| !stiff).map(|net| (self.logic_range(*net), self.bent[*net as usize]));
        let ((low, high), bent) = ranges
            .fold(((f64::INFINITY, f64::NEG_INFINITY), false), |((low, high), bent), (own, own_bent)| {
                ((low.min(own.0), high.max(own.1)), bent | own_bent)
            });
        let fight = high - low > KNEE;
        for _ in 0..FIGHT_ROUNDS {
            self.solve_equations(stiff);
            let bend = |s: &mut Self| {
                (0..s.block.len()).fold(false, |changed, row| {
                    changed | s.saturate(s.block[row], s.rhs[row], fight, s.logic_range(s.block[row]).1.max(0.0))
                })
            };
            if !(fight || bent) || !bend(self) {
                break;
            }
        }

        let size = self.block.len();
        let notice = if self.exact { NOTICE_EXACT } else { NOTICE };
        for row in 0..size {
            self.slot[self.block[row] as usize] = NONE;
        }
        for row in 0..size {
            let (net, new) = (self.block[row], self.rhs[row]);
            let old = std::mem::replace(&mut self.volts[net as usize], new);
            let moved = old.is_nan() != new.is_nan() || (new - old).abs() > notice;
            if moved {
                self.mark_changed(net);
            }
            if moved || stiff {
                self.publish(net, old);
            }
        }
        for row in 0..size {
            // the current of an output can change while the voltage stays
            let net = self.block[row];
            if self.gives[net as usize] {
                self.tell(net);
            }
        }
    }

    /// The voltages of the nets in `block`, into `rhs`.
    ///
    /// Charges on signal wires do not lift a supply that nothing strong holds. What hangs on a supply is so much more than they have that
    /// they are lost in it. So such a supply is somewhere between nothing and what it has without them, and that is all they see of it.
    fn solve_equations(&mut self, stiff: bool) {
        let is_charge = |index: &u32| self.edges[*index as usize].keeps && self.edges[*index as usize].siemens > 0.0;
        let has_charge = |net: &u32| self.charged[*net as usize] && self.net_edges.of(*net).iter().any(is_charge);
        let apart = !stiff && self.block.iter().any(|net| self.supply[*net as usize]) && self.block.iter().any(has_charge);
        let anchored = self.set_equations(!apart);
        self.solve_matrix(anchored);
        if !apart {
            return;
        }
        let alone = std::mem::take(&mut self.rhs);
        self.set_equations(true);
        self.solve_matrix(true);
        let together = std::mem::take(&mut self.rhs);
        self.set_equations(true);
        let size = self.block.len();
        for row in (0..size).filter(|row| self.supply[self.block[*row] as usize]) {
            self.matrix[row * size..(row + 1) * size].fill(0.0);
            self.matrix[row * size + row] = 1.0;
            let most = finite(alone[row]);
            self.rhs[row] = together[row].clamp(most.min(0.0), most.max(0.0));
        }
        self.solve_matrix(true);
        for (row, _) in alone.iter().enumerate().filter(|(row, volts)| volts.is_nan() && self.supply[self.block[*row] as usize]) {
            self.rhs[row] = f64::NAN;
        }
    }
    /// Fills `matrix` and `rhs`, with the charges of capacitors or without. True if anything holds these nets.
    fn set_equations(&mut self, charges: bool) -> bool {
        let size = self.block.len();
        self.matrix.clear();
        self.matrix.resize(size * size, 0.0);
        self.rhs.clear();
        self.rhs.resize(size, 0.0);
        let mut anchored = false;
        for row in 0..size {
            let net = self.block[row];
            let mut total = if self.leaky[net as usize] { LEAK } else { 0.0 };
            let mut current = 0.0;
            for pin in self.net_pins.of(net) {
                let (siemens, amps) = self.own(*pin as usize);
                anchored |= siemens > 0.0;
                total += siemens;
                current += amps;
            }
            for index in self.net_edges.range(net) {
                let edge = &self.edges[self.net_edges.at(index) as usize];
                if edge.siemens == 0.0 || edge.keeps && !charges {
                    continue;
                }
                let (other, emf) = if edge.a == net { (edge.b, edge.emf) } else { (edge.a, -edge.emf) };
                let column = self.slot[other as usize];
                if column == NONE {
                    let mut volts = self.volts[other as usize];
                    if edge.keeps {
                        volts = finite(volts);
                    }
                    if volts.is_nan() {
                        continue; // nothing on the far side, no current
                    }
                    anchored = true;
                    current += edge.siemens * (volts + emf);
                } else {
                    self.matrix[row * size + column as usize] -= edge.siemens;
                    current += edge.siemens * emf;
                }
                total += edge.siemens;
            }
            if self.gives[net as usize] || self.feeds_pins[net as usize] {
                let (siemens, amps, held) = self.fed_terms(net, row);
                total += siemens;
                current += amps;
                anchored |= held;
            }
            self.matrix[row * size + row] += total;
            self.rhs[row] = current;
        }
        anchored
    }
    fn solve_matrix(&mut self, anchored: bool) {
        if !anchored {
            self.rhs.fill(f64::NAN);
        } else if self.rhs.len() == 1 {
            self.rhs[0] /= self.matrix[0];
        } else {
            eliminate(&mut self.matrix, &mut self.rhs);
        }
    }

    /// Wake the neighbours that were solved with a voltage that is now out of date.
    fn publish(&mut self, net: u32, old: f64) {
        let new = self.volts[net as usize];
        let stiff = self.stiff[net as usize];
        let mut seen = old;
        if stiff {
            (self.pending[net as usize], self.pending_fed[net as usize]) = (0.0, 0.0);
            let published = self.published[net as usize];
            let limit = if self.exact { NOTICE_EXACT } else { self.tolerance };
            if (new - published).abs() <= limit {
                self.leftover |= !self.exact && (new - published).abs() > NOTICE;
                return;
            }
            // one that has just become stiff has told its neighbours about every move until now
            if !published.is_nan() {
                seen = published;
            }
            self.published[net as usize] = new;
        }
        if self.gives[net as usize] || self.feeds_pins[net as usize] {
            self.publish_feeds(net, seen, new);
        }
        for index in self.net_edges.range(net) {
            let edge = &self.edges[self.net_edges.at(index) as usize];
            let (siemens, other) = (edge.siemens, if edge.a == net { edge.b } else { edge.a });
            if siemens == 0.0 || other == self.ground {
                continue;
            }
            if self.stiff[other as usize] {
                // another rail: only bother it when the extra current would move it
                let far = self.volts[other as usize];
                // a floating net draws nothing, like one that sits where the edge carries no current
                let far = if edge.a == net { far + edge.emf } else { far - edge.emf };
                let before = if seen.is_nan() { far } else { seen };
                let after = if new.is_nan() { far } else { new };
                self.ask_for(other, if far.is_nan() { 0.0 } else { siemens * (after - before) });
            } else if stiff || edge.keeps && self.supply[net as usize] {
                self.touch(other);
            }
        }
    }
}

/// The voltage of something that hangs in the air and has nothing left.
fn finite(volts: f64) -> f64 {
    if volts.is_nan() { 0.0 } else { volts }
}

/// Gaussian elimination in place. The matrix is symmetric and diagonally dominant, so no pivoting is needed.
fn eliminate(matrix: &mut [f64], rhs: &mut [f64]) {
    let size = rhs.len();
    for pivot in 0..size {
        let (done, rest) = matrix.split_at_mut((pivot + 1) * size);
        let pivot_row = &done[pivot * size..];
        for (offset, row) in rest.chunks_exact_mut(size).enumerate() {
            let factor = row[pivot] / pivot_row[pivot];
            if factor != 0.0 {
                for (cell, above) in row[pivot..].iter_mut().zip(&pivot_row[pivot..]) {
                    *cell -= factor * above;
                }
                rhs[pivot + 1 + offset] -= factor * rhs[pivot];
            }
        }
    }
    for row in (0..size).rev() {
        let known: f64 = (row + 1..size).map(|column| matrix[row * size + column] * rhs[column]).sum();
        rhs[row] = (rhs[row] - known) / matrix[row * size + row];
    }
}

#[cfg(test)]
#[path = "solver_tests.rs"]
mod tests;
