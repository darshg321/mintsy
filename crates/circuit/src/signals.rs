//! The signal nets: which pads belong to which pins, what the pins and the parts between the nets are like, and the answers to edges.
use crate::emission::Emitter;
use crate::supply::{RailData, Running};
use crate::{Circuit, figures};
use board::{Air, Arrival, Copper, Field, PinId, Rate, Reply, Source, Supply};
use kicad::layout::{Layout, NetId};
use physics::line::Lines;
use physics::transient::Element;
use physics::wiring::{Pin, Series, Wiring};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Where the pins of the running board are in the layout.
#[derive(Debug, Clone, Default)]
pub struct Places {
    /// Pads of each pin; none for a pin whose net is not the one its pad is drawn on, because a fault or a cable changed it.
    pads: Vec<Vec<usize>>,
    /// Pins at each pad: a plug-in is at the pads of its connector.
    pins: BTreeMap<usize, Vec<PinId>>,
}

impl Places {
    pub(crate) fn new(circuit: &Circuit, layout: &Layout) -> Self {
        let mut pads_of: BTreeMap<(&str, &str), Vec<usize>> = BTreeMap::new();
        for (index, pad) in layout.pads.iter().enumerate() {
            pads_of.entry((layout.part_of(pad).reference.as_str(), pad.number.as_str())).or_default().push(index);
        }
        let net_name = |pad: usize| layout.net_name(layout.pads[pad].net);
        let mut places = Self::default();
        for (part, pins) in circuit.spec.parts.iter().zip(&circuit.pins) {
            for ((pin, _), entry) in pins.iter().zip(&part.pins) {
                let net = entry.net.as_deref().unwrap_or_default();
                let own = pads_of.get(&(part.reference.as_str(), entry.number.as_str())).cloned().unwrap_or_default();
                let mut own: Vec<usize> = own.into_iter().filter(|pad| !net.is_empty() && net_name(*pad) == net).collect();
                if part.external && own.is_empty() && !net.is_empty() {
                    let connectors = circuit.sits_at.get(&part.reference).map_or(&[][..], Vec::as_slice);
                    let near =
                        layout.pads.iter().enumerate().filter(|(_, pad)| connectors.contains(&layout.part_of(pad).reference));
                    own = near.map(|(pad, _)| pad).filter(|pad| net_name(*pad) == net).take(1).collect();
                }
                for pad in &own {
                    places.pins.entry(*pad).or_default().push(*pin);
                }
                if places.pads.len() <= pin.0 as usize {
                    places.pads.resize(pin.0 as usize + 1, Vec::new());
                }
                places.pads[pin.0 as usize] = own;
            }
        }
        places
    }
    pub fn pads(&self, pin: PinId) -> &[usize] {
        self.pads.get(pin.0 as usize).map_or(&[], Vec::as_slice)
    }
    pub fn pins(&self, pad: usize) -> &[PinId] {
        self.pins.get(&pad).map_or(&[], Vec::as_slice)
    }
}

/// What `Wiring` is made from; to find out whether a kept one still fits.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Plan {
    nets: Vec<NetId>,
    pins: Vec<Pin>,
    series: Vec<Series>,
}

impl Plan {
    pub fn nets(&self) -> &[NetId] {
        &self.nets
    }
    pub fn new(circuit: &Circuit, layout: &Layout, places: &Places) -> Self {
        let mut nets = Vec::new();
        let (mut pins, mut series) = (Vec::new(), Vec::new());
        let net_of = |pin: PinId| places.pads(pin).first().and_then(|pad| layout.pads[*pad].net);
        for (part, own) in circuit.spec.parts.iter().zip(&circuit.pins) {
            for (pin, signal) in own {
                if signal.is_some()
                    && let Some(net) = net_of(*pin)
                {
                    nets.push(net);
                    let farad = figures::input_farad(part);
                    pins.extend(places.pads(*pin).first().map(|pad| Pin { pad: *pad, farad, ohms: None }));
                }
            }
            let element = match part.model.as_str() {
                // to a supply it holds the net, which the board itself knows and tells
                "Resistor" | "Ferrite" if own.iter().all(|(_, signal)| signal.is_some()) => {
                    Element::Resistor(part.param_f64("ohms", 0.0).max(0.1))
                }
                "Capacitor" if own.iter().any(|(_, signal)| signal.is_some()) => {
                    let farads = part.param_f64("farads", 0.0);
                    // from a wire to a supply it keeps the voltage of the wire, which the board does by itself
                    if farads >= board::CHARGES_FROM && own.iter().any(|(_, signal)| signal.is_none()) {
                        continue;
                    }
                    Element::Capacitor(farads)
                }
                _ => continue,
            };
            if let [(a, _), (b, _)] = own[..]
                && let (Some(a), Some(b)) = (places.pads(a).first(), places.pads(b).first())
            {
                series.push(Series { a: *a, b: *b, element });
            }
        }
        nets.sort_unstable();
        nets.dedup();
        Self { nets, pins, series }
    }
    /// `progress` hears which share is done.
    pub fn build(&self, lines: &Lines, progress: &(dyn Fn(f64) + Sync)) -> Wiring {
        Wiring::new_with(lines, &self.nets, &self.pins, &self.series, progress)
    }
}

/// The answers of a `Wiring` in terms of the running board.
pub struct Signals {
    pub(crate) wiring: Wiring,
    pub(crate) places: Places,
    /// Seconds from 0 to 100 % that the outputs of each pin's part need, where the pin itself does not say.
    pub(crate) rise: Vec<f64>,
    pub rails: Vec<Arc<RailData>>,
    pub(crate) emitter: Emitter,
    pub(crate) bounces: Vec<(u32, f64)>,
}

impl Signals {
    pub(crate) fn rise_of(&self, source: &Source) -> f64 {
        source.rise.unwrap_or_else(|| self.rise.get(source.pin.0 as usize).copied().unwrap_or(figures::USUAL_RISE))
    }
    pub fn answer(&self, source: &Source) -> Option<Reply> {
        let pad = *self.places.pads(source.pin).iter().find(|pad| self.wiring.has(**pad))?;
        let places = |held: &[(PinId, f64)]| -> Vec<(usize, f64)> {
            held.iter().filter_map(|(pin, ohms)| Some((*self.places.pads(*pin).first()?, *ohms))).collect()
        };
        let rise = self.rise_of(source);
        let (answer, loose) = self.wiring.answer_with(pad, source.ohms, rise, &places(source.held), &places(source.loose))?;
        let arrivals = |list: Vec<physics::wiring::Arrival>| {
            let pins = list.into_iter().flat_map(|arrival| {
                self.places.pins(arrival.pad).iter().map(move |pin| Arrival { pin: *pin, volts: arrival.volts.clone() })
            });
            pins.collect()
        };
        Some(Reply {
            step: answer.step,
            rise,
            pins: arrivals(answer.pads),
            neighbours: arrivals(answer.victims),
            loose: arrivals(loose),
        })
    }
}

impl Copper for Signals {
    fn answer(&self, source: &Source) -> Option<Reply> {
        Self::answer(self, source)
    }
    fn radiates(&self, source: &Source, swing: f64, rate: Rate, hertz: &[f64]) -> Option<Vec<Field>> {
        self.field(source, swing, rate, hertz)
    }
    fn picks_up(&self, pin: PinId, air: Air) -> Option<f64> {
        self.pick_up(pin, air)
    }
    fn bounces(&self) -> Vec<(PinId, f64)> {
        self.bounces.iter().map(|(pin, volts)| (PinId(*pin), *volts)).collect()
    }
    fn supplies(&self) -> Vec<Box<dyn Supply>> {
        self.rails.iter().map(|data| Box::new(Running::new(data.clone())) as Box<dyn Supply>).collect()
    }
}
