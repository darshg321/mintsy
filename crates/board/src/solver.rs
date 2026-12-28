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
//! A high output does not make current, it passes on what its chip gets from its supply. Where that matters the pin is *fed*:
//! an edge from the supply net carries what it drives high, so that no chip can keep its own dead supply up.
//!
//! A logic output is a resistor only near its rail. With volts across it, because another output pulls the other way, its
//! transistor saturates, and the stronger of the two wins more clearly than two resistors would say.
//!
//! Most wires between chips have nothing on them but pins. They need no equations: their voltage follows at once when a
//! pin changes.
use crate::{PartId, PinId};
use std::collections::BTreeMap;

pub(crate) const NONE: u32 = u32::MAX;
/// A driver at least this strong makes its net stiff.
const STIFF: f64 = 1.0;
/// Stiffness spreads through connections at least this good.
const STRONG: f64 = 0.1;
/// Insulation of a net with a diode or FET on it. Decides which way "no current" leans, so that a diode does
/// not hold up the voltage on its own anode.
const LEAK: f64 = 1e-9;
/// Everything hanging on a rail is solved again when the rail moved by this much. Dozens of pull-ups hang on a
/// rail, so this must not happen on every edge of a signal: 3.3 V / 10k into 50 mOhm is 16 uV.
const TOLERANCE: f64 = 200e-6;
/// The rail alone is cheap: solve it again when the current drawn from it moves it by this share of the above.
const RAIL_SHARE: f64 = 0.1;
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
/// Smaller moves are not worth waking anybody.
const NOTICE: f64 = 1e-7;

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
    /// Leads from a supply (`a`) to an output that it feeds.
    pub feed: bool,
    /// Current through a feed that its supply was last told about.
    pub told: f64,
}

impl Edge {
    pub fn new(a: u32, b: u32, siemens: f64, part: PartId) -> Self {
        Self { a, b, siemens, emf: 0.0, part, switched: false, feed: false, told: 0.0 }
    }
}

/// Lists of ids per net, flattened.
#[derive(Debug, Default)]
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

#[derive(Debug, Default)]
pub(crate) struct Solver {
    /// NaN = floating.
    pub volts: Vec<f64>,
    pub drives: Vec<Drive>,
    pub edges: Vec<Edge>,
    pub net_pins: Lists,
    pub net_edges: Lists,
    /// The edge that feeds a pin while it is high, `NONE` for pins that are sources of their own.
    feeds: Vec<u32>,
    /// Share of its conductance that is left to a pin, see `SATURATES`. And the nets with a pin that has lost some.
    bends: Vec<f64>,
    bent: Vec<bool>,
    pin_net: Vec<u32>,
    /// The 0 V reference, or `NONE`.
    ground: u32,
    leaky: Vec<bool>,
    /// Nets with an output that is fed.
    fed: Vec<bool>,
    stiff: Vec<bool>,
    /// Nets without edges, except ground.
    plain: Vec<bool>,
    /// Plain nets whose voltage matters to nobody but the logic levels of their pins.
    signal_only: Vec<bool>,
    /// Rail voltage the signal nets were last solved with.
    published: Vec<f64>,
    /// Change of current drawn from a rail since it was last solved.
    pending: Vec<f64>,
    /// Resistance between a stiff net and what holds it, along one path: at least the true source resistance.
    source_ohms: Vec<f64>,
    dirty: Vec<u32>,
    is_dirty: Vec<bool>,
    stiffness_changed: bool,
    /// `TOLERANCE`, except in tests that want to see the exact solution.
    tolerance: f64,
    /// Nets whose voltage or drivers moved since the list was last taken.
    changed: Vec<u32>,
    is_changed: Vec<bool>,
    /// What pins and edges of plug-ins that are pulled out would do if they were in.
    loose_pins: BTreeMap<usize, Drive>,
    loose_edges: BTreeMap<usize, (f64, f64)>,
    block: Vec<u32>,
    slot: Vec<u32>,
    matrix: Vec<f64>,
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
        self.feeds.resize(pin_net.len(), NONE);
        self.bends = vec![1.0; pin_net.len()];
        self.bent = vec![false; nets];
        self.pin_net = pin_net;
        self.ground = ground.unwrap_or(NONE);
        self.volts = vec![f64::NAN; nets];
        if let Some(ground) = ground {
            self.volts[ground as usize] = 0.0;
        }
        self.leaky = vec![false; nets];
        self.fed = vec![false; nets];
        for edge in self.edges.iter().filter(|e| e.feed) {
            self.fed[edge.b as usize] = true;
        }
        for edge in self.edges.iter().filter(|e| e.switched) {
            for net in [edge.a, edge.b] {
                if net != NONE {
                    self.leaky[net as usize] = true;
                }
            }
        }
        self.plain = (0..nets as u32).map(|net| Some(net) != ground && self.net_edges.range(net).is_empty()).collect();
        self.signal_only = self.plain.clone();
        self.stiff = vec![false; nets];
        self.published = vec![f64::NAN; nets];
        self.pending = vec![0.0; nets];
        self.source_ohms = vec![0.0; nets];
        self.is_dirty = vec![true; nets];
        self.dirty = (0..nets as u32).rev().collect();
        self.is_changed = vec![true; nets];
        self.changed = (0..nets as u32).rev().collect();
        self.slot = vec![NONE; nets];
        self.stiffness_changed = true;
        self.tolerance = TOLERANCE;
    }

    /// What `pin` drives high comes from the net `supply` and stays `drop` volts below it. For logic outputs, which are never
    /// strong enough to make a net stiff. Before `build`.
    pub fn feed(&mut self, pin: usize, supply: u32, net: u32, drop: f64, part: PartId) {
        if self.feeds.len() <= pin {
            self.feeds.resize(pin + 1, NONE);
        }
        self.feeds[pin] = self.edges.len() as u32;
        self.edges.push(Edge { emf: drop, feed: true, ..Edge::new(supply, net, 0.0, part) });
    }
    /// The pin is high and its supply carries the current.
    fn is_fed(&self, pin: usize) -> bool {
        self.edges.get(self.feeds[pin] as usize).is_some_and(|edge| edge.siemens > 0.0)
    }
    /// What a pin itself puts into its net: a conductance and the current at zero volts.
    fn own(&self, pin: usize) -> (f64, f64) {
        let drive = &self.drives[pin];
        if self.is_fed(pin) {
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
    /// Lowest and highest voltage that the logic outputs on a net drive.
    fn logic_range(&self, net: u32) -> (f64, f64) {
        let drives = self.net_pins.of(net).iter().map(|pin| &self.drives[*pin as usize]);
        let volts = drives.filter(|drive| LOGIC.contains(&drive.siemens)).map(|drive| drive.volts);
        volts.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), volts| (low.min(volts), high.max(volts)))
    }
    /// Bends the outputs on a net to what they carry at this voltage while they fight; into resistors alone the figures of
    /// the data sheets hold as they are. True if that changed anything.
    fn saturate(&mut self, net: u32, volts: f64, fight: bool) -> bool {
        let pins = self.net_pins.range(net);
        let is_logic = |drive: &Drive| LOGIC.contains(&drive.siemens);
        let drives = pins.clone().map(|index| &self.drives[self.net_pins.at(index) as usize]).filter(|drive| is_logic(drive));
        let high = drives.map(|drive| drive.volts).fold(0.0, f64::max);
        let full = (SATURATES * if high > 0.0 { high } else { USUAL } - KNEE).max(0.1);
        let (mut changed, mut bent) = (false, false);
        for index in pins {
            let pin = self.net_pins.at(index) as usize;
            let drive = &self.drives[pin];
            let drop = (drive.volts - volts).abs();
            let wanted = if fight && is_logic(drive) && drop > KNEE {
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
                if self.is_fed(pin) {
                    self.edges[self.feeds[pin] as usize].siemens = self.drives[pin].siemens * self.bends[pin];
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
            let (siemens, amps) = self.own(self.net_pins.at(index) as usize);
            total += siemens;
            current += amps;
        }
        if total > 0.0 { current / total } else { f64::NAN }
    }

    fn touch(&mut self, net: u32) {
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
    pub fn is_stiff(&self, net: u32) -> bool {
        self.stiff.get(net as usize).copied().unwrap_or(false)
    }

    /// Returns false when nothing changed.
    pub fn set_drive(&mut self, pin: usize, drive: Drive) -> bool {
        if !self.loose_pins.is_empty()
            && let Some(kept) = self.loose_pins.get_mut(&pin)
        {
            *kept = drive;
            return false;
        }
        let old = std::mem::replace(&mut self.drives[pin], drive);
        if old == drive {
            return false;
        }
        let net = self.pin_net.get(pin).copied().unwrap_or(NONE);
        let feed = self.feeds[pin];
        if let Some(edge) = self.edges.get_mut(feed as usize) {
            let siemens = if drive.volts > 0.0 { drive.siemens * self.bends[pin] } else { 0.0 };
            let supply = edge.a;
            if std::mem::replace(&mut edge.siemens, siemens) != siemens && !self.is_stiff(supply) {
                self.touch(supply); // solved together with the pin until now, or from now on
            }
        }
        let strong = feed == NONE && old.siemens.max(drive.siemens) >= STIFF;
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
                    if !self.saturate(net, volts, fight) {
                        break;
                    }
                    volts = self.plain_volts(net);
                }
            }
            self.volts[net as usize] = volts;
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
        if edge.siemens != siemens && edge.siemens.max(siemens) >= STRONG {
            self.stiffness_changed = true;
        }
        (edge.siemens, edge.emf) = (siemens, emf);
        for net in [edge.a, edge.b] {
            self.touch(net);
            self.mark_changed(net);
        }
    }

    /// Takes pins and what is between them out of the circuit, or puts them back in as they are by then.
    pub fn plug(&mut self, pins: &[PinId], part: PartId, plugged: bool) {
        let own: Vec<usize> =
            self.edges.iter().enumerate().filter(|(_, e)| e.part == part && !e.feed).map(|(at, _)| at).collect();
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
                let kept = self.drives[pin];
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
        let across = self.volts[edge.a as usize] - self.volts[edge.b as usize];
        if across.is_nan() { 0.0 } else { (across - edge.emf) * edge.siemens }
    }
    /// The same without what comes out of the supply of the chip through an edge.
    pub fn own_amps(&self, pin: usize) -> f64 {
        let volts = self.volts.get(self.pin_net[pin] as usize).copied().unwrap_or(f64::NAN);
        let (siemens, amps) = self.own(pin);
        if volts.is_nan() { 0.0 } else { amps - volts * siemens }
    }
    /// Current a pin pushes into its net.
    pub fn pin_amps(&self, pin: usize) -> f64 {
        let volts = self.volts.get(self.pin_net[pin] as usize).copied().unwrap_or(f64::NAN);
        if volts.is_nan() {
            return 0.0;
        }
        let (siemens, amps) = self.own(pin);
        let fed = if self.is_fed(pin) { self.edge_amps(self.feeds[pin] as usize) } else { 0.0 };
        amps - volts * siemens + fed
    }

    pub fn solve(&mut self) {
        if std::mem::take(&mut self.stiffness_changed) {
            self.find_stiff();
        }
        while let Some(net) = self.dirty.pop() {
            if self.is_dirty[net as usize] {
                self.solve_block(net);
            }
        }
    }

    fn find_stiff(&mut self) {
        let mut stack = std::mem::take(&mut self.block);
        stack.clear();
        for net in 0..self.volts.len() as u32 {
            let source = |pin: &u32| if self.feeds[*pin as usize] == NONE { self.drives[*pin as usize].siemens } else { 0.0 };
            let strongest = self.net_pins.of(net).iter().map(source).fold(0.0, f64::max);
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
                if edge.siemens >= STRONG && !edge.feed && self.slot[other as usize] == NONE {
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
                self.pending[net] = 0.0;
                self.touch(net as u32);
            }
        }
        self.block = stack;
    }

    /// Solve `start` together with everything of its own kind that it is joined to.
    fn solve_block(&mut self, start: u32) {
        let stiff = self.stiff[start as usize];
        self.is_dirty[start as usize] = false;
        if start == self.ground {
            self.publish(start, f64::NAN);
            return;
        }
        self.block.clear();
        self.block.push(start);
        self.slot[start as usize] = 0;
        let mut next = 0;
        while let Some(net) = self.block.get(next).copied() {
            next += 1;
            self.is_dirty[net as usize] = false;
            for index in self.net_edges.range(net) {
                let edge = &self.edges[self.net_edges.at(index) as usize];
                let other = if edge.a == net { edge.b } else { edge.a };
                let joins = edge.siemens > 0.0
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
            self.solve_equations();
            let bend = |s: &mut Self| {
                (0..s.block.len()).fold(false, |changed, row| changed | s.saturate(s.block[row], s.rhs[row], fight))
            };
            if !(fight || bent) || !bend(self) {
                break;
            }
        }

        let size = self.block.len();
        for row in 0..size {
            self.slot[self.block[row] as usize] = NONE;
        }
        for row in 0..size {
            let (net, new) = (self.block[row], self.rhs[row]);
            let old = std::mem::replace(&mut self.volts[net as usize], new);
            let moved = old.is_nan() != new.is_nan() || (new - old).abs() > NOTICE;
            if moved {
                self.mark_changed(net);
            }
            if moved || stiff {
                self.publish(net, old);
            }
            // the current of a feed can change while the voltage stays
            if self.fed[net as usize] {
                for index in self.net_edges.range(net) {
                    let index = self.net_edges.at(index) as usize;
                    if self.edges[index].feed {
                        self.publish_feed(index, net);
                    }
                }
            }
        }
    }

    /// The voltages of the nets in `block`, into `rhs`.
    fn solve_equations(&mut self) {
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
                if edge.siemens == 0.0 {
                    continue;
                }
                let (other, emf) = if edge.a == net { (edge.b, edge.emf) } else { (edge.a, -edge.emf) };
                let column = self.slot[other as usize];
                if column == NONE {
                    let volts = self.volts[other as usize];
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
            self.matrix[row * size + row] += total;
            self.rhs[row] = current;
        }
        if !anchored {
            self.rhs.fill(f64::NAN);
        } else if size == 1 {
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
            self.pending[net as usize] = 0.0;
            seen = self.published[net as usize];
            if seen.is_nan() == new.is_nan() && (new.is_nan() || (new - seen).abs() <= self.tolerance) {
                return;
            }
            self.published[net as usize] = new;
        }
        for index in self.net_edges.range(net) {
            let index = self.net_edges.at(index);
            if self.edges[index as usize].feed {
                if self.edges[index as usize].a == net {
                    self.publish_feed(index as usize, net);
                }
                continue;
            }
            let edge = &self.edges[index as usize];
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
                let pending = &mut self.pending[other as usize];
                *pending += if far.is_nan() { 0.0 } else { siemens * (after - before) };
                if pending.abs() * self.source_ohms[other as usize] > self.tolerance * RAIL_SHARE {
                    self.touch(other);
                }
            } else if stiff {
                self.touch(other);
            }
        }
    }
    /// One end of a feed moved. Its conductance changes with every edge of the signal, so the other end is told about the
    /// change of the current itself and not of a voltage.
    fn publish_feed(&mut self, index: usize, net: u32) {
        let amps = self.edge_amps(index);
        let edge = &mut self.edges[index];
        let more = amps - std::mem::replace(&mut edge.told, amps);
        let on = edge.siemens > 0.0;
        let (other, more) = if net == edge.a { (edge.b, more) } else { (edge.a, -more) };
        if self.stiff[other as usize] {
            let pending = &mut self.pending[other as usize];
            *pending += more;
            if pending.abs() * self.source_ohms[other as usize] > self.tolerance * RAIL_SHARE {
                self.touch(other);
            }
        } else if on && self.stiff[net as usize] {
            self.touch(other);
        }
    }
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
mod tests {
    use super::*;

    fn resistor(a: u32, b: u32, ohms: f64) -> Edge {
        Edge::new(a, b, 1.0 / ohms, PartId(0))
    }
    fn drive(volts: f64, ohms: f64) -> Drive {
        Drive { volts, siemens: 1.0 / ohms, ..Drive::default() }
    }
    /// One pin on every net, net 0 is ground.
    fn solver(nets: usize, edges: Vec<Edge>) -> Solver {
        let mut solver = Solver { edges, ..Solver::default() };
        solver.build(nets, (0..nets as u32).collect(), Some(0));
        solver.solve();
        solver
    }

    #[test]
    fn a_ladder_matches_the_textbook() {
        // 10 V - 1k - [1] - 1k - [2] - 1k - ground, with 2k from [1] to ground
        let mut s = solver(4, vec![resistor(3, 1, 1e3), resistor(1, 2, 1e3), resistor(2, 0, 1e3), resistor(1, 0, 2e3)]);
        assert!(s.volts[1].is_nan() || s.volts[1] == 0.0);
        s.set_drive(3, drive(10.0, 1e-6));
        s.solve();
        assert!((s.volts[1] - 5.0).abs() < 1e-4, "{}", s.volts[1]);
        assert!((s.volts[2] - 2.5).abs() < 1e-4);
    }

    #[test]
    fn a_rail_sags_when_signals_draw_current() {
        // 3.3 V behind 1 ohm feeding ten 100 ohm resistors that end in outputs
        let mut s = solver(12, (2..12).map(|n| resistor(1, n, 100.0)).collect());
        s.set_drive(1, drive(3.3, 1.0));
        s.solve();
        for pin in 2..12 {
            s.set_drive(pin, drive(0.0, 10.0));
            s.solve();
        }
        let exact = 3.3 / (1.0 + 11.0) * 11.0;
        assert!((s.volts[1] - exact).abs() < 3e-4, "{} vs {exact}", s.volts[1]);
        for pin in 2..12 {
            s.set_drive(pin, Drive::default());
            s.solve();
        }
        assert!((s.volts[1] - 3.3).abs() < 1e-3);
    }

    #[test]
    fn islands_float_until_something_drives_them() {
        let mut s = solver(4, vec![resistor(1, 2, 10e3)]);
        assert!(s.volts[1].is_nan() && s.volts[2].is_nan() && s.volts[3].is_nan());
        s.set_drive(1, drive(3.3, 30.0));
        s.solve();
        assert!((s.volts[2] - 3.3).abs() < 1e-6);
        assert!(s.volts[3].is_nan());
        s.set_drive(1, Drive::default());
        s.solve();
        assert!(s.volts[1].is_nan() && s.volts[2].is_nan());
    }

    /// Every node at once, as a check on the incremental solution.
    fn whole(s: &Solver) -> Vec<f64> {
        let nets = s.volts.len();
        let mut matrix = vec![0.0; nets * nets];
        let mut rhs = vec![0.0; nets];
        for net in 1..nets {
            let drive = &s.drives[net];
            if s.volts[net].is_nan() {
                let driven = drive.load > 0.0 || drive.siemens > 0.0 && !s.is_fed(net);
                assert!(!driven, "net {net} is driven and must not float");
                matrix[net * nets + net] = 1.0;
                continue;
            }
            let (siemens, amps) = s.own(net);
            matrix[net * nets + net] = siemens + if s.leaky[net] { LEAK } else { 0.0 };
            rhs[net] = amps;
        }
        for e in s.edges.iter().filter(|e| e.a != e.b && e.siemens > 0.0) {
            let floats = [e.a, e.b].map(|net| s.volts[net as usize].is_nan());
            assert_eq!(floats[0], floats[1], "connected nets float together");
            if floats[0] {
                continue;
            }
            for (net, other, emf) in [(e.a as usize, e.b as usize, e.emf), (e.b as usize, e.a as usize, -e.emf)] {
                if net != 0 {
                    matrix[net * nets + net] += e.siemens;
                    matrix[net * nets + other] -= e.siemens;
                    rhs[net] += e.siemens * emf;
                }
            }
        }
        matrix[0] = 1.0;
        eliminate(&mut matrix, &mut rhs);
        rhs
    }

    #[test]
    fn many_small_changes_agree_with_solving_everything_at_once() {
        // the method is exact; the tolerance that keeps signals from waking the rails costs a few of its own size in
        // these circuits, whose rails are fed through many ohms
        check_random_circuits(1e-9, 1e-5);
        check_random_circuits(TOLERANCE, 10.0 * TOLERANCE);
    }

    fn check_random_circuits(tolerance: f64, error_max: f64) {
        let mut seed = 0x1234_5678_u32;
        let mut random = |below: u32| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed % below
        };
        for _ in 0..200 {
            let nets = 3 + random(20);
            let mut edges = Vec::new();
            for n in 0..nets + random(20) {
                let ohms = [0.01, 0.5, 5.0, 33.0, 1e3, 1e4, 1e5][random(7) as usize];
                let mut edge = resistor(random(nets), random(nets), ohms);
                edge.switched = n % 4 == 0;
                edges.push(edge);
            }
            let mut s = Solver { edges, ..Solver::default() };
            // some of the pins are outputs of a chip that runs from net 1
            for net in (2..nets).filter(|net| net % 3 == 0) {
                s.feed(net as usize, 1, net, f64::from(net % 2) * 0.7, PartId(0));
            }
            s.build(nets as usize, (0..nets).collect(), Some(0));
            s.solve();
            s.tolerance = tolerance;
            for _ in 0..60 {
                let net = random(nets) as usize;
                match random(6) {
                    0 => _ = s.set_drive(net, Drive::default()),
                    1 => {
                        let ohms = if s.feeds[net] == NONE { 0.05 } else { 15.0 };
                        s.set_drive(net, drive(f64::from(random(50)) / 10.0, ohms));
                    }
                    2 => _ = s.set_drive(net, Drive { load: f64::from(random(100)) / 50.0, ..s.drives[net] }),
                    3 => {
                        let index = random(s.edges.iter().filter(|edge| !edge.feed).count() as u32) as usize;
                        let siemens = [0.0, 0.02, 20.0][random(3) as usize];
                        s.set_edge(index, siemens, f64::from(random(10)) / 10.0);
                    }
                    _ => _ = s.set_drive(net, drive(f64::from(random(2)) * 3.3, 30.0)),
                }
                s.solve();
                for (net, (got, exact)) in s.volts.iter().zip(whole(&s)).enumerate() {
                    assert!(got.is_nan() || (got - exact).abs() < error_max, "net {net}: {got} but {exact}");
                }
            }
        }
    }

    /// Two outputs of 3.3 V on one wire, 80 ohm up and 30 ohm down, as at 0.4 V in their data sheets. As resistors they would
    /// meet at 0.90 V, between the levels of LVCMOS33 (0.8 V and 2.0 V). The transistor of the weaker one saturates at about
    /// 19 mA, which the other sinks at 0.56 V.
    #[test]
    fn the_stronger_of_two_outputs_wins() {
        for by_edge in [false, true] {
            let edges = if by_edge { vec![resistor(1, 2, 0.001)] } else { vec![resistor(2, 0, 1e9)] };
            let mut s = Solver { edges, ..Solver::default() };
            s.build(3, if by_edge { vec![1, 2] } else { vec![1, 1] }, Some(0));
            s.set_drive(0, drive(3.3, 80.0));
            s.solve();
            assert!((s.volts[1] - 3.3).abs() < 1e-6);
            s.set_drive(1, drive(0.0, 30.0));
            s.solve();
            assert!((0.5..0.6).contains(&s.volts[1]), "{}", s.volts[1]);
            assert!((s.pin_amps(0) - 0.0187).abs() < 0.001 && (s.pin_amps(0) + s.pin_amps(1)).abs() < 2e-4, "{}", s.pin_amps(0));
            // nothing stays behind
            s.set_drive(0, Drive::default());
            s.solve();
            assert!(s.volts[1].abs() < 1e-6);
            s.set_drive(1, Drive::default());
            s.set_drive(0, drive(3.3, 80.0));
            s.solve();
            assert!((s.volts[1] - 3.3).abs() < 1e-6 && s.bends.iter().all(|bend| (bend - 1.0).abs() < 2.0 * FIGHT_CLOSE));
        }
    }
}
