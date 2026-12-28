//! Sound between chips: I2S frames and PDM bits from and to a processor, and analog sound along wires.
use crate::bus::joined;
use crate::paths::Join;
use crate::solver::NONE;
use crate::state::Core;
use crate::{Ctx, Fabric, I2sFrame, I2sPins, Level, Ns, PartId, PinId, Severity, Sound};
use std::rc::Rc;

pub(crate) struct I2sLink {
    part: u32,
    pins: I2sPins,
    /// Signals of clock, select and data.
    signals: [u32; 3],
    /// A wiring mistake has been reported; frames are too many to look again each time.
    told: bool,
}

pub(crate) struct PdmLink {
    part: u32,
    pins: [PinId; 2],
    signals: [u32; 2],
    told: bool,
    /// What it said last, and when: whoever asks for the other clock edge as well gets the same bits.
    bits: Vec<u8>,
    at: Option<Ns>,
}

/// Pins that hear a sound, each with the resistance on the way there.
pub(crate) type Ears = Rc<[(PinId, f64)]>;

impl I2sLink {
    pub fn new(part: u32, pins: I2sPins, core: &Core) -> Self {
        Self { part, pins, signals: [pins.clock, pins.select, pins.data].map(|pin| core.signal(pin)), told: false }
    }
}
impl PdmLink {
    pub fn new(part: u32, pins: [PinId; 2], core: &Core) -> Self {
        Self { part, pins, signals: pins.map(|pin| core.signal(pin)), told: false, bits: Vec::new(), at: None }
    }
}

impl Fabric {
    /// I2S frames of a processor, both ways at once: the ones that end now, all in the format of the first. `pins` are bit
    /// clock, word select and data out, `input` is data in, each `None` when it is not on a pad. `answers` gets the left
    /// and right samples from `input`.
    pub fn i2s_frames(&mut self, pins: [Option<PinId>; 3], input: Option<PinId>, frames: &[I2sFrame], answers: &mut [[i32; 2]]) {
        let signal = |pin: Option<PinId>| pin.map_or(NONE, |p| self.core.signal(p));
        let ([clock, select, out], back) = (pins.map(signal), signal(input));
        // a data line that nobody drives rests where its pull resistor holds it
        let idle = if input.is_some_and(|pin| self.core.level(pin) == Level::High) { -1 } else { 0 };
        answers.fill([idle; 2]);
        let mut talking = [None; 2];
        for link in &mut self.i2s {
            let part = PartId(link.part);
            let data = if link.pins.sends { back } else { out };
            let wired = [clock, select, data].iter().zip(link.signals).all(|(master, own)| joined(*master, own));
            if !wired {
                if !link.told {
                    link.told = self.core.i2s_miswired(link, pins, input, [clock, select, out, back]);
                }
                continue;
            }
            if !self.core.part_info[link.part as usize].powered {
                self.core.spi_unpowered(part);
                continue;
            }
            let Some(target) = self.parts[link.part as usize].as_mut().and_then(|p| p.i2s()) else { continue };
            self.samples.clear();
            self.samples.resize(if link.pins.sends { frames.len() } else { 0 }, [None; 2]);
            target.frames(&mut Ctx { core: &mut self.core, part }, frames, &mut self.samples);
            for (answer, own) in answers.iter_mut().zip(&self.samples) {
                for (answer, own) in answer.iter_mut().zip(own) {
                    *answer = own.unwrap_or(*answer);
                }
            }
            let Some(first) = self.samples.first() else { continue };
            for (talking, sample) in talking.iter_mut().zip(first) {
                if sample.is_some()
                    && let Some(other) = talking.replace(part)
                {
                    self.core.sound_contention(other, part, "I2S data line in the same half of the frame");
                }
            }
        }
        self.settle();
    }

    /// Bits from the microphones on a PDM bus, most significant first: `bits.len() * 8` clocks at `hz`, the last of which
    /// ends now. `rising` asks for those sent on the rising edge of the clock, else on the falling one.
    pub fn pdm_bits(&mut self, clock: Option<PinId>, data: Option<PinId>, hz: u32, rising: bool, bits: &mut [u8]) {
        let signals = [clock, data].map(|pin| pin.map_or(NONE, |p| self.core.signal(p)));
        let mut found: [Option<(usize, PartId)>; 2] = [None; 2];
        for (index, link) in self.pdm.iter_mut().enumerate() {
            let part = PartId(link.part);
            if !joined(signals[0], link.signals[0]) || !joined(signals[1], link.signals[1]) {
                if !link.told {
                    link.told = self.core.pdm_miswired(link, [clock, data], signals);
                }
                continue;
            }
            if !self.core.part_info[link.part as usize].powered {
                self.core.spi_unpowered(part);
                continue;
            }
            let Some(target) = self.parts[link.part as usize].as_mut().and_then(|p| p.pdm()) else { continue };
            if let Some((_, other)) = found[usize::from(target.rising() != rising)].replace((index, part)) {
                self.core.sound_contention(other, part, "PDM data line at the same clock edge");
            }
        }
        // The line keeps its charge for the half clock in which nobody drives it. So a microphone that is alone on it is
        // read at both edges.
        let Some((index, part)) = found[0].or(found[1]) else {
            let high = data.is_none_or(|pin| self.core.level(pin) != Level::Low);
            bits.fill(if high { 0xFF } else { 0 });
            return;
        };
        let link = &mut self.pdm[index];
        if (link.at, link.bits.len()) != (Some(self.core.now), bits.len())
            && let Some(target) = self.parts[link.part as usize].as_mut().and_then(|p| p.pdm())
        {
            link.at = Some(self.core.now);
            link.bits.resize(bits.len(), 0);
            target.bits(&mut Ctx { core: &mut self.core, part }, hz, &mut link.bits);
        }
        bits.copy_from_slice(&link.bits);
        self.settle();
    }

    pub(crate) fn carry_sound(&mut self, sender: PinId, sound: &Sound) {
        let known = self.ears.iter().find(|(pin, _)| *pin == sender).map(|(_, ears)| ears.clone());
        let ears = known.unwrap_or_else(|| {
            let ears = self.core.ears_of(sender);
            self.ears.push((sender, ears.clone()));
            ears
        });
        for (pin, ohms) in ears.iter() {
            let part = self.core.pins[pin.0 as usize].part.0 as usize;
            if self.core.part_info[part].powered {
                let sound = Sound { ohms: sound.ohms + ohms, ..sound.clone() };
                self.call(part, |part, ctx| part.on_sound(ctx, *pin, &sound));
            }
        }
    }
}

impl Core {
    /// Who hears a pin: everybody on its net and on the nets behind resistors and coupling capacitors.
    fn ears_of(&self, sender: PinId) -> Ears {
        let start = self.net(sender);
        if start == NONE {
            return Rc::default();
        }
        let mut ohms = vec![f64::INFINITY; self.nets.len()];
        ohms[start as usize] = 0.0;
        let mut quiet = false;
        while !quiet {
            quiet = true;
            for Join { a, b, ohms: step, .. } in self.paths.sound_joins() {
                for (from, to) in [(*a as usize, *b as usize), (*b as usize, *a as usize)] {
                    if ohms[from] + step < ohms[to] {
                        ohms[to] = ohms[from] + step;
                        quiet = false;
                    }
                }
            }
        }
        let own = self.pins[sender.0 as usize].part;
        let pins = self.pins.iter().enumerate().filter(|(_, pin)| pin.net != NONE && pin.part != own);
        pins.map(|(id, pin)| (PinId(id as u32), ohms[pin.net as usize])).filter(|(_, ohms)| ohms.is_finite()).collect()
    }

    #[cold]
    fn sound_contention(&mut self, first: PartId, second: PartId, place: &str) {
        let names = [self.part_name(first), self.part_name(second)];
        self.report(Severity::Error, "sound-contention", &[&names[0], &names[1]], || {
            format!(
                "{} and {} both talk on the {place}: tie the channel select pin of one of them high, of the other one low",
                names[0], names[1]
            )
        });
    }
    /// Says what is wrong if some of the wires of the bus reach the chip. False when it has nothing to do with this bus.
    #[cold]
    fn i2s_miswired(&mut self, link: &I2sLink, master: [Option<PinId>; 3], from: Option<PinId>, signals: [u32; 4]) -> bool {
        let [clock, select, out, input] = signals;
        let [own_clock, own_select, own_data] = link.signals;
        let name = self.part_name(PartId(link.part));
        let label = |pin: Option<PinId>| pin.map_or_else(|| "nothing".into(), |pin| self.label(pin));
        let (needed, other) = if link.pins.sends { (from, out) } else { (master[2], input) };
        let problem = match (joined(clock, own_clock), joined(select, own_select)) {
            (false, false) if joined(clock, own_select) && joined(select, own_clock) => {
                format!("the bit clock and the word select of {name} are swapped")
            }
            (false, false) => return false,
            (true, false) => format!("{} does not get the word select from {}", self.label(link.pins.select), label(master[1])),
            (false, true) => format!("{} does not get the bit clock from {}", self.label(link.pins.clock), label(master[0])),
            (true, true) if needed.is_none() => return false, // the firmware uses the other direction only
            (true, true) if joined(own_data, other) => {
                format!("{} is on the data line for the other direction: data in and out are swapped", self.label(link.pins.data))
            }
            (true, true) => format!("{} is not connected to {}", self.label(link.pins.data), label(needed)),
        };
        self.report(Severity::Warning, "i2s-miswired", &[&name], || format!("{problem}. {name} takes no part in the sound"));
        true
    }
    #[cold]
    fn pdm_miswired(&mut self, link: &PdmLink, master: [Option<PinId>; 2], [clock, data]: [u32; 2]) -> bool {
        let [own_clock, own_data] = link.signals;
        let name = self.part_name(PartId(link.part));
        let label = |pin: Option<PinId>| pin.map_or_else(|| "nothing".into(), |pin| self.label(pin));
        let problem = match (joined(clock, own_clock), joined(data, own_data)) {
            (false, false) if joined(clock, own_data) && joined(data, own_clock) => {
                format!("clock and data of {name} are swapped")
            }
            (false, true) => format!("{} does not get the clock from {}", self.label(link.pins[0]), label(master[0])),
            (true, false) => format!("{} is not connected to {}", self.label(link.pins[1]), label(master[1])),
            _ => return false,
        };
        self.report(Severity::Warning, "pdm-miswired", &[&name], || format!("{problem}: nothing is heard from {name}"));
        true
    }
}
