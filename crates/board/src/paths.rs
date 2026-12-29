//! Which pins hear what a pin says. Fixed by the netlist, so everything is worked out once.
use crate::solver::{Lists, NONE};
use crate::state::Core;
use crate::{PartId, PartSpec, PinId, VideoSignal};

/// Series resistance a digital signal still passes through.
const SERIES_OHMS: f64 = 1000.0;
/// Smallest capacitor that couples analog video, and the bits of a fast link into its 50 Ohm: 1 nF cuts at 3 MHz there.
const VIDEO_FARADS: f64 = 50e-9;
const LINK_FARADS: f64 = 1e-9;
/// Sound also passes the input resistors of an amplifier, and capacitors that let at least the high notes through: 10 nF
/// into 20k cuts at 800 Hz.
const SOUND_OHMS: f64 = 220e3;
const SOUND_FARADS: f64 = 10e-9;

/// What passes between two nets. Whatever carries logic carries the rest too, and what carries video carries sound and fast bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Carries {
    Logic,
    Video,
    SoundAndBits,
    Sound,
    /// Only the bits of a fast link, such as HDMI.
    Bits,
}

impl Carries {
    pub fn through_resistor(ohms: f64) -> Option<Self> {
        if ohms <= SERIES_OHMS { Some(Self::Logic) } else { (ohms <= SOUND_OHMS).then_some(Self::Sound) }
    }
    pub fn through_capacitor(farads: f64) -> Option<Self> {
        let least = [(VIDEO_FARADS, Self::Video), (SOUND_FARADS, Self::SoundAndBits), (LINK_FARADS, Self::Bits)];
        least.iter().find(|(least, _)| farads >= *least).map(|(_, carries)| *carries)
    }
    fn video(self) -> bool {
        matches!(self, Self::Logic | Self::Video)
    }
}

/// Two nets that carry the same signal.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Join {
    pub a: u32,
    pub b: u32,
    pub part: PartId,
    pub carries: Carries,
    pub ohms: f64,
}

#[derive(Default)]
pub(crate) struct Paths {
    /// Without those that touch a supply.
    joins: Vec<Join>,
    signal: Vec<u32>,
    /// The nets of each signal.
    pub signal_nets: Lists,
    /// Pins of processors and of parts with a model, per signal.
    pub signal_pins: Lists,
    video: Vec<u32>,
    pub video_pins: Lists,
    link: Vec<u32>,
    pub link_pins: Lists,
}

impl Paths {
    /// `pin_net` and `listening` are per pin, `supply` per net. A rail carries no signals: nothing passes through a
    /// resistor into one, and a wire shorted to one is dead.
    pub fn new(joins: Vec<Join>, pin_net: &[u32], listening: &[bool], supply: &[bool]) -> Self {
        let passes = |j: &&Join| j.a != NONE && j.b != NONE && !supply[j.a as usize] && !supply[j.b as usize];
        let joins: Vec<Join> = joins.iter().filter(passes).copied().collect();
        let signal = groups(supply, &joins.iter().filter(|j| j.carries == Carries::Logic));
        let video = groups(supply, &joins.iter().filter(|j| j.carries.video()));
        let link = groups(supply, &joins.iter().filter(|j| j.carries != Carries::Sound));
        let pins = |group: &[u32]| {
            let pins = pin_net.iter().zip(listening).enumerate().filter(|(_, (net, on))| **net != NONE && **on);
            let pins = pins.map(|(pin, (net, _))| (group[*net as usize], pin as u32));
            Lists::new(supply.len(), pins.filter(|(group, _)| *group != NONE))
        };
        let [signal_pins, video_pins, link_pins] = [&signal, &video, &link].map(|group| pins(group));
        let nets = signal.iter().enumerate().filter(|(_, signal)| **signal != NONE).map(|(net, signal)| (*signal, net as u32));
        let signal_nets = Lists::new(supply.len(), nets);
        Self { joins, signal, signal_nets, signal_pins, video, video_pins, link, link_pins }
    }
    pub fn signal_of(&self, net: u32) -> u32 {
        self.signal.get(net as usize).copied().unwrap_or(NONE)
    }
    pub fn video_of(&self, net: u32) -> u32 {
        self.video.get(net as usize).copied().unwrap_or(NONE)
    }

    /// The same for the bits and clocks of fast links.
    pub fn link_of(&self, net: u32) -> u32 {
        self.link.get(net as usize).copied().unwrap_or(NONE)
    }
    pub fn sound_joins(&self) -> impl Iterator<Item = &Join> {
        self.joins.iter().filter(|join| join.carries != Carries::Bits)
    }

    /// Nets and parts between two nets, ends included, as (net) and (part, net) steps.
    fn route(&self, from: u32, to: u32) -> Vec<(Option<PartId>, u32)> {
        let mut steps = vec![(None, from, 0)];
        let mut next = 0;
        while let Some((_, net, _)) = steps.get(next).copied() {
            if net == to {
                let mut route = Vec::new();
                let mut at = next;
                loop {
                    let (part, net, before) = steps[at];
                    route.push((part, net));
                    if part.is_none() {
                        break;
                    }
                    at = before;
                }
                route.reverse();
                return route;
            }
            for join in self.joins.iter().filter(|j| j.carries.video()) {
                let other = match net {
                    n if n == join.a => join.b,
                    n if n == join.b => join.a,
                    _ => continue,
                };
                if self.video_of(other) == self.video_of(net) && !steps.iter().any(|(_, n, _)| *n == other) {
                    steps.push((Some(join.part), other, next));
                }
            }
            next += 1;
        }
        Vec::new()
    }
}

/// Smallest net index reachable from each net, `NONE` for supplies.
fn groups<'a>(supply: &[bool], joins: &(impl Iterator<Item = &'a Join> + Clone)) -> Vec<u32> {
    let mut group: Vec<u32> = supply.iter().enumerate().map(|(net, supply)| if *supply { NONE } else { net as u32 }).collect();
    loop {
        let mut quiet = true;
        for join in joins.clone() {
            let low = group[join.a as usize].min(group[join.b as usize]);
            for net in [join.a, join.b] {
                if group[net as usize] != low {
                    group[net as usize] = low;
                    quiet = false;
                }
            }
        }
        if quiet {
            return group;
        }
    }
}

/// Logic crosses a FET whose gate sits on a rail (the usual I2C level shifter) and a switch drawn closed.
pub(crate) fn joins_by_itself(part: &PartSpec) -> Option<(&'static str, &'static str)> {
    match part.model.as_str() {
        "NMosfet" => Some(("S", "D")),
        "Switch" if part.params.get("closed").and_then(serde_json::Value::as_bool) == Some(true) => Some(("1", "2")),
        _ => None,
    }
}

impl Core {
    /// The signal at a pin with the hops it took: driver, nets, parts in series, this pin.
    pub fn video_at(&self, pin: PinId) -> Option<VideoSignal> {
        let net = self.net(pin);
        let sources = self.paths.video_pins.of(self.paths.video_of(net));
        let source = sources.iter().copied().find(|p| *p != pin.0 && self.pin_info[*p as usize].video.is_some())?;
        let mut signal = self.pin_info[source as usize].video.clone()?;
        let mut hop = |name: String| {
            if signal.path.last() != Some(&name) {
                signal.path.push(name);
            }
        };
        hop(self.short_label(PinId(source)));
        for (part, net) in self.paths.route(self.net(PinId(source)), net) {
            if let Some(part) = part {
                hop(self.part_info[part.0 as usize].reference.clone());
            }
            hop(self.net_name(net).to_string());
        }
        hop(self.short_label(pin));
        Some(signal)
    }
    fn short_label(&self, pin: PinId) -> String {
        format!("{}.{}", self.reference(pin), self.pin_info[pin.0 as usize].name)
    }
}
