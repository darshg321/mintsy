//! Bytes, characters and bursts between chips, and what to tell the user when they do not arrive.
use crate::edges::{I2cBits, SpiBits};
use crate::part::Ctx;
use crate::play::{I2C_HERTZ, I2cMove};
use crate::solver::NONE;
use crate::state::{Core, Pin};
use crate::trace::{I2cKind, TraceEvent};
use crate::transfer::{Adrift, SpiKind, lagging};
use crate::{Fabric, Lanes, Level, Ns, PartId, PinEvent, PinId, SerialByte, Severity, Stream, Wave};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum I2cResult {
    Ack,
    Nack,
    /// A line is stuck low or has no pull-up.
    BusFault,
}

/// Where an SPI chip hangs, as signal ids so that one comparison tells whether two pins are connected.
pub(crate) struct SpiLink {
    pub part: u32,
    pub select: PinId,
    pub clock: u32,
    pub input: u32,
    pub output: u32,
    pub pins: [PinId; 4],
    /// The select pin was low and the chip knows about it.
    pub selected: bool,
    /// Bytes clocked into the chip since it was selected.
    pub clocked: u32,
    /// The byte under way reaches it bit by bit, see `behind_logic`.
    pub by_bits: bool,
    /// `Fabric::spi_unheard` when it was selected.
    unheard: u32,
    pub bits: SpiBits,
    /// How the last byte arrived, by its number in `transfer.rs`, and where the chip is if it was not as sent.
    pub way: u32,
    adrift: Adrift,
}

pub(crate) struct I2cLink {
    pub part: u32,
    pub clock: u32,
    pub data: u32,
    pub pins: [PinId; 2],
    pub bits: I2cBits,
}

impl SpiLink {
    pub fn new(part: u32, pins: [PinId; 4], quad: Option<[PinId; 2]>, core: &Core) -> Self {
        let [select, clock, input, output] = pins;
        // a chip without an output names its input twice
        let sends = if input == output { NONE } else { core.signal(output) };
        let (clock, input, output) = (core.signal(clock), core.signal(input), sends);
        let bits = SpiBits::new(pins, quad);
        Self {
            part,
            select,
            clock,
            input,
            output,
            pins,
            selected: false,
            clocked: 0,
            by_bits: false,
            unheard: 0,
            bits,
            way: NONE,
            adrift: Adrift::default(),
        }
    }
}
impl I2cLink {
    pub fn new(part: u32, pins: [PinId; 2], core: &Core) -> Self {
        let [clock, data] = pins.map(|pin| core.signal(pin));
        Self { part, clock, data, pins, bits: I2cBits::default() }
    }
}

pub(crate) fn joined(a: u32, b: u32) -> bool {
    a == b && a != NONE
}

impl Core {
    /// Pins on this wire that want its bytes bit by bit.
    fn bit_listeners(&self, signal: u32, sender: Option<PinId>) -> impl Iterator<Item = PinId> {
        let pins = self.paths.signal_pins.of(signal).iter().map(|pin| PinId(*pin));
        pins.filter(move |pin| Some(*pin) != sender && self.pin_info[pin.0 as usize].hears_bits())
    }
    /// Whether everybody who wants the bits at these pins is one of the parts with these clock pins.
    fn all_shift(&self, clocks: &[PinId], moving: &[PinId]) -> bool {
        let part_of = |pin: PinId| self.pins[pin.0 as usize].part;
        let mut heard = moving.iter().flat_map(|pin| self.bit_listeners(self.signal(*pin), Some(*pin)));
        heard.all(|pin| clocks.iter().any(|clock| part_of(*clock) == part_of(pin)))
    }
    /// Pins of a part that drive their wire now.
    fn outputs_of(&self, part: PartId) -> impl Iterator<Item = PinId> {
        let pins = self.part_info[part.0 as usize].pins.iter().copied();
        pins.filter(|pin| self.solver.drives[pin.0 as usize].siemens > 0.0)
    }
    /// Whether the part with one clock pin drives a wire whose bits go into the part with the other one.
    fn feeds_bits(&self, giver: PinId, taker: PinId) -> bool {
        let [giver, taker] = [giver, taker].map(|pin| self.pins[pin.0 as usize].part);
        self.outputs_of(giver).any(|pin| {
            self.bit_listeners(self.signal(pin), Some(pin)).any(|listener| self.pins[listener.0 as usize].part == taker)
        })
    }
}

impl Fabric {
    // ---- SPI ---------------------------------------------------------------------------------------------
    /// One SPI byte from a processor. A pin is `None` when the firmware has not routed that signal to a pad. Call it when the
    /// byte ends. Whoever follows single edges on these wires sees them from then on, one byte late like UART characters, and
    /// what the processor does next right after them.
    pub fn spi_transfer(
        &mut self,
        sck: Option<PinId>,
        mosi: Option<PinId>,
        miso: Option<PinId>,
        value: u8,
        hz: u32,
        mode: u8,
    ) -> u8 {
        let signal = |pin: Option<PinId>| pin.map_or(NONE, |p| self.core.signal(p));
        let (clock, output, input) = (signal(sck), signal(mosi), signal(miso));
        let mut answer = None;
        let (mut heard, mut by_bits) = (false, false);
        for index in self.spi_on.range(clock) {
            let index = self.spi_on.at(index) as usize;
            let link = &mut self.spi[index];
            let part = link.part as usize;
            match self.core.level(link.select) {
                Level::High => continue,
                Level::Floating => {
                    self.core.select_floats(PartId(part as u32), link.select);
                    continue;
                }
                Level::Low => {}
            }
            heard = true;
            if !self.core.part_info[part].powered {
                self.core.unpowered(PartId(part as u32), Severity::Error);
                continue;
            }
            link.by_bits = self.core.edge_pins > 0 && self.core.behind_logic(link, [output, input]);
            if link.by_bits {
                by_bits = true;
                continue;
            }
            let Some(target) = self.parts[part].as_mut().and_then(|p| p.spi()) else { continue };
            link.selected = true; // also when it was powered up with its select already low
            if link.bits.on {
                self.core.stop_spi_bits(link);
            }
            link.clocked = link.clocked.saturating_add(1);
            let right_mode = target.supports_mode(mode);
            if !right_mode {
                let takes: Vec<u8> = (0..4).filter(|mode| target.supports_mode(*mode)).collect();
                self.core.spi_disagrees(PartId(part as u32), || [format!("mode {mode}"), format!("modes {takes:?}")]);
            }
            let limit = target.max_hz();
            if hz > limit {
                self.core.too_fast(PartId(part as u32), hz, limit);
            }
            let lanes = target.lanes();
            let half_duplex = lanes == Lanes { count: 1, reads: false };
            let listening = joined(output, link.input) || half_duplex;
            let talking = joined(input, if half_duplex { link.input } else { link.output });
            let mut sent = if listening { value } else { self.core.idle_byte(Some(link.pins[2])) };
            if !right_mode {
                sent >>= 1; // each side samples while the other one changes its output: everything is a bit late
            }
            let bent = if self.core.wires.is_on() && right_mode {
                let clocks = 8 / lanes.count.clamp(1, 8);
                let strength = [sck, mosi].map(|pin| pin.map_or(0.0, |pin| self.core.output_strength(pin)));
                let kind = SpiKind { part: part as u32, sck, mosi, miso, strength, hz, mode, clocks };
                if let Some(bits) = self.core.same_spi(link.way, &kind) {
                    bits.clone()
                } else {
                    let (way, bits) = self.core.spi_way(kind, link.pins, limit);
                    link.way = way;
                    bits
                }
            } else {
                None
            };
            let id = PartId(part as u32);
            let mut received = if let Some(way) = &bent {
                let (answer, bytes) = Self::exchange_bent(&mut self.core, target, id, &mut link.adrift, way, sent);
                link.clocked = (link.clocked - 1).saturating_add(bytes);
                answer
            } else {
                target.exchange(&mut Ctx { core: &mut self.core, part: id }, sent)
            };
            if !right_mode {
                received = received << 1 | 1;
            }
            if self.core.wires.is_on() {
                self.core.wires.transfers.count_spi(link.way, sent, received);
            }
            if self.core.trace.on {
                let (ns, part) = (self.core.now, PartId(part as u32));
                self.core.trace.push(TraceEvent::Spi { ns, part, mosi: sent, miso: received, hz });
            }
            // displays only listen, see `SpiTarget::pins`, and a port with one data line hears nothing but what comes there
            let silent = link.pins[3] == link.pins[2] || joined(input, link.input);
            if !listening || (!talking && !silent && miso.is_some()) {
                self.core.spi_unreachable(link, [sck, mosi, miso]);
            }
            if !talking {
                continue;
            }
            if let Some((other, _)) = answer.replace((part, received)) {
                self.core.both_answer(PartId(other as u32), PartId(part as u32), "selected".to_owned());
            }
        }
        if !heard {
            self.spi_unheard = self.spi_unheard.wrapping_add(1);
            self.spi_unheard_clock = sck;
        }
        self.settle();
        let wanted = self.core.edge_pins > 0 && (by_bits || self.core.bits_wanted([sck, mosi]));
        let played = match (wanted, by_bits) {
            (false, _) => None,
            (true, true) => self.play_spi([sck, mosi, miso], value, hz, mode),
            (true, false) => {
                self.pass_bits([sck, mosi, miso], value, mode).or_else(|| self.play_spi([sck, mosi, miso], value, hz, mode))
            }
        };
        self.spi_answered = answer.is_some() || played.is_some();
        match answer {
            Some((_, byte)) => byte,
            // data in and out on one wire: the master hears itself
            None if joined(output, input) => value,
            None => played.unwrap_or_else(|| self.core.idle_byte(miso)),
        }
    }

    /// Gives a byte in one piece to the shift registers that hang on these wires, also to those behind each other, and returns what they
    /// send at `miso`. `None` when somebody has to hear the edges; nothing has been given to anybody then.
    fn pass_bits(&mut self, [sck, mosi, miso]: [Option<PinId>; 3], value: u8, mode: u8) -> Option<u8> {
        let sck = sck?;
        let mut clocks = std::mem::take(&mut self.shifting);
        clocks.clear();
        clocks.extend(self.core.bit_listeners(self.core.signal(sck), Some(sck)));
        let mut moving = std::mem::take(&mut self.bits_moving);
        moving.clear();
        moving.extend(mosi);
        let takes = !clocks.is_empty()
            && clocks.iter().all(|clock| {
                let pin = &self.core.pins[clock.0 as usize];
                let part = pin.part;
                if pin.processor != NONE || !self.core.part_info[part.0 as usize].powered {
                    return false;
                }
                let mut ctx = Ctx { core: &mut self.core, part };
                self.parts[part.0 as usize].as_mut().is_some_and(|model| model.takes_bits(&mut ctx, *clock, mode, &mut moving))
            })
            && self.core.all_shift(&clocks, &moving);
        self.bits_moving = moving;
        let (mut known, mut given) = (std::mem::take(&mut self.bits_known), std::mem::take(&mut self.bits_given));
        known.clear();
        known.extend(mosi.map(|pin| (pin, value)));
        while takes && !clocks.is_empty() {
            // one whose data come from another one has to wait for that one; in a ring anybody may begin
            let core = &self.core;
            let is_first = |taker: &PinId| !clocks.iter().any(|giver| giver != taker && core.feeds_bits(*giver, *taker));
            let clock = clocks.swap_remove(clocks.iter().position(is_first).unwrap_or(0));
            let part = core.pins[clock.0 as usize].part;
            given.clear();
            for pin in core.part_info[part.0 as usize].pins.iter().filter(|pin| **pin != clock) {
                if core.pin_info[pin.0 as usize].hears_bits() {
                    let from = known.iter().find(|(source, _)| core.signal(*source) == core.signal(*pin));
                    given.extend(from.map(|(_, bits)| (*pin, *bits)));
                }
            }
            let mut ctx = Ctx { core: &mut self.core, part };
            if let Some(model) = &mut self.parts[part.0 as usize] {
                model.on_bits(&mut ctx, clock, &given, mode, &mut known);
            }
        }
        let answer = takes.then(|| {
            let sent = miso.and_then(|miso| {
                let same = |(pin, _): &&(PinId, u8)| self.core.signal(*pin) == self.core.signal(miso);
                known.iter().find(same).map(|(_, bits)| *bits)
            });
            sent.unwrap_or(if miso.is_some_and(|pin| self.core.level(pin) == Level::Low) { 0 } else { 0xFF })
        });
        (self.shifting, self.bits_known, self.bits_given) = (clocks, known, given);
        self.settle();
        answer
    }

    /// Whether every chip at this clock says `SpiTarget::is_same_again`, and nobody follows what goes over the wires.
    pub fn is_spi_same_again(&mut self, sck: Option<PinId>) -> bool {
        let clock = sck.map_or(NONE, |pin| self.core.signal(pin));
        if self.core.trace.on || self.core.bits_wanted([sck, None]) {
            return false;
        }
        let mut any = false;
        for index in self.spi_on.range(clock) {
            let link = &self.spi[self.spi_on.at(index) as usize];
            let target = self.parts[link.part as usize].as_mut().and_then(|part| part.spi());
            if link.by_bits || self.core.is_bent(link.way) || !target.is_some_and(|target| target.is_same_again()) {
                return false;
            }
            any = true;
        }
        any
    }

    /// Did a chip put out the byte that `spi_transfer` returned last, or was it only what an idle line reads as?
    pub fn spi_answered(&self) -> bool {
        self.spi_answered
    }

    /// One SPI byte on `lanes` data lines (1, 2 or 4) in one direction: `reads` when the master listens. `data` holds IO0
    /// (data to the chip on one line), IO1 (data from it), IO2 and IO3.
    #[allow(clippy::too_many_arguments)]
    pub fn spi_lanes(
        &mut self,
        sck: Option<PinId>,
        data: [Option<PinId>; 4],
        value: u8,
        lanes: u8,
        reads: bool,
        hz: u32,
        mode: u8,
    ) -> u8 {
        let clock = sck.map_or(NONE, |pin| self.core.signal(pin));
        for index in self.spi_on.range(clock) {
            let link = &self.spi[self.spi_on.at(index) as usize];
            if self.core.level(link.select) != Level::Low {
                continue;
            }
            let part = PartId(link.part);
            let Some(target) = self.parts[part.0 as usize].as_mut().and_then(|p| p.spi()) else { continue };
            let chip = target.lanes();
            let wired = lanes == 1 || self.core.on_lines(link, data.get(..usize::from(lanes)).unwrap_or(&data));
            if chip.count == lanes && (lanes == 1 || chip.reads != reads) && wired {
                continue;
            }
            self.core.spi_disagrees(part, || {
                let way = |takes: bool| if takes { "in" } else { "out" };
                let chip = format!("{} data lines, {}", chip.count, way(chip.reads));
                [format!("{lanes} data lines, {}", way(reads)), if wired { chip } else { "other lines".to_owned() }]
            });
            // too few bits reach the chip, and the master reads what the open lines say
            let clocks = u32::from(8 / lanes.max(1));
            self.spi_clocks(sck, data, clocks, hz, mode);
            return 0xFF;
        }
        let value = if reads { 0xFF } else { value };
        let answer = self.spi_transfer(sck, data[0], if reads || lanes > 1 { data[1] } else { None }, value, hz, mode);
        if reads { answer } else { 0xFF }
    }
    /// SPI clocks without data. Every selected chip counts them on as many lines as it uses at that point.
    pub fn spi_clocks(&mut self, sck: Option<PinId>, data: [Option<PinId>; 4], count: u32, hz: u32, mode: u8) {
        let clock = sck.map_or(NONE, |pin| self.core.signal(pin));
        for index in self.spi_on.range(clock) {
            let index = self.spi_on.at(index) as usize;
            if self.core.level(self.spi[index].select) != Level::Low {
                continue;
            }
            for _ in 0..count {
                self.idle_clock(index);
            }
        }
        if self.core.bits_wanted([sck, data[0]]) {
            for _ in 0..count.div_ceil(8) {
                self.play_spi([sck, data[0], None], 0xFF, hz, mode);
            }
        }
        self.settle();
    }

    /// A chip select moved.
    pub(crate) fn select_spi(&mut self, index: usize, level: Level) {
        let link = &mut self.spi[index];
        let part = link.part as usize;
        // floating and high both mean "not selected", so moving between them tells the chip nothing
        let selected = level == Level::Low;
        if std::mem::replace(&mut link.selected, selected) == selected {
            return;
        }
        if selected {
            (link.clocked, link.unheard, link.adrift) = (0, self.spi_unheard, Adrift::default());
            for bus in self.i2c.iter_mut().filter(|bus| bus.part as usize == part && bus.pins.contains(&link.pins[1])) {
                bus.bits.off = true;
            }
        } else if link.clocked == 0 && link.unheard != self.spi_unheard {
            self.core.spi_unreachable(link, [self.spi_unheard_clock, None, None]);
        }
        if let Some(target) = self.parts[part].as_mut().and_then(|p| p.spi()) {
            target.select(&mut Ctx { core: &mut self.core, part: PartId(part as u32) }, selected);
        }
        self.select_spi_bits(index, selected);
    }

    // ---- I2C ---------------------------------------------------------------------------------------------
    pub fn i2c_start(&mut self, scl: Option<PinId>, sda: Option<PinId>, address: u8, read: bool) -> I2cResult {
        let (Some(scl), Some(sda)) = (scl, sda) else { return I2cResult::BusFault };
        self.i2c_active.retain(|(bus, _)| *bus != scl);
        // played edges keep the clock low between the bytes
        if !self.plays_i2c(scl) && (self.core.level(scl) != Level::High || self.core.level(sda) != Level::High) {
            self.core.i2c_not_idle(scl, sda);
            return I2cResult::BusFault;
        }
        let (clock, data) = (self.core.signal(scl), self.core.signal(sda));
        for (pin, signal) in [(scl, clock), (sda, data)] {
            if signal == NONE {
                self.core.line_stuck(pin, "I2C");
            }
        }
        let mut explained = clock == NONE || data == NONE; // why nobody answers has been said already
        let sent = address << 1 | u8::from(read);
        self.find_i2c_buses([clock, data]);
        let has_listener = self.has_i2c_listener([clock, data]);
        let slow = self.core.wires.is_on() && self.core.i2c_way(scl, sda, self.i2c_hz(scl), has_listener);
        if has_listener {
            self.core.judge_pulls([scl, sda], self.i2c_hz(scl), slow);
        }
        self.i2c_slow.retain(|bus| *bus != scl);
        let (address, read) = if slow {
            self.i2c_slow.push(scl);
            let heard = lagging(sent, 8, false, true, true);
            (heard >> 1, heard & 1 != 0)
        } else {
            (address, read)
        };
        for link in &self.i2c {
            let part = PartId(link.part);
            if self.core.part_info[link.part as usize].loose {
                continue;
            }
            let is_here = |bus: &[u32; 2]| joined(link.clock, bus[0]) && joined(link.data, bus[1]);
            if !self.i2c_buses.iter().any(is_here) {
                if joined(link.clock, data) && joined(link.data, clock) {
                    self.core.unreachable(part, "I2C", &link.pins, &[Some(scl), Some(sda)]);
                    explained = true;
                }
                continue;
            }
            if !self.core.part_info[link.part as usize].powered {
                self.core.unpowered(part, Severity::Warning);
                explained = true;
                continue;
            }
            let Some(target) = self.parts[link.part as usize].as_mut().and_then(|p| p.i2c()) else { continue };
            if !target.start(&mut Ctx { core: &mut self.core, part }, address, read) {
                continue;
            }
            // only if the master has said how fast it is; dividers do not always hit the round figure
            let hz = self.i2c_rates.iter().find(|(clock, _)| *clock == scl).map(|(_, hz)| *hz);
            if let (Some(hz), Some(limit)) = (hz, self.core.part_info[link.part as usize].i2c_max_hz)
                && f64::from(hz) > limit * 1.05
            {
                self.core.too_fast(part, hz, limit as u32);
            }
            match self.i2c_active.iter_mut().find(|(bus, _)| *bus == scl) {
                // the general call is meant for everybody
                _ if address == 0 => self.i2c_active.push((scl, link.part)),
                Some((_, other)) => {
                    let other = PartId(std::mem::replace(other, link.part));
                    self.core.both_answer(other, part, format!("at 0x{address:02X}"));
                }
                None => self.i2c_active.push((scl, link.part)),
            }
        }
        let first = address << 1 | u8::from(read);
        self.trace_i2c(Some(scl), I2cKind::Start, first);
        // the line that nobody pulls down has not risen yet after a zero
        let taken = self.i2c_responder(Some(scl)).is_some() || (slow && sent & 1 == 0);
        if self.core.edge_pins > 0 {
            self.play_i2c(scl, sda, I2cMove::Start);
            self.play_i2c(scl, sda, I2cMove::Byte { value: first, taken });
            self.i2c_data.retain(|(bus, _)| *bus != scl);
            self.i2c_data.push((scl, sda));
        }
        self.settle();
        if address != 0 && !explained {
            self.core.i2c_asked(scl, address, taken);
        }
        if taken { I2cResult::Ack } else { I2cResult::Nack }
    }
    /// The bus of this clock and data, and all that switches connect with it now, into `i2c_buses`.
    fn find_i2c_buses(&mut self, first: [u32; 2]) {
        let mut buses = std::mem::take(&mut self.i2c_buses);
        buses.clear();
        buses.push(first);
        let (mut at, mut pins) = (0, Vec::new());
        while let Some(bus) = buses.get(at).copied() {
            at += 1;
            for link in self.i2c.iter().filter(|link| joined(link.clock, bus[0]) && joined(link.data, bus[1])) {
                if self.core.part_info[link.part as usize].powered
                    && let Some(target) = self.parts[link.part as usize].as_mut().and_then(|part| part.i2c())
                {
                    target.passes(&mut pins);
                }
            }
            for wires in pins.drain(..) {
                let next = wires.map(|pin| self.core.signal(pin));
                if !buses.contains(&next) {
                    buses.push(next);
                }
            }
        }
        self.i2c_buses = buses;
    }
    /// Whether anybody is there to hear a master: a chip of the bus, or one that the library does not have and that is on both wires. Programs
    /// look for modules that may be plugged in, and how fast the wires rise until then matters to nobody.
    fn has_i2c_listener(&self, bus: [u32; 2]) -> bool {
        let is_there = |link: &I2cLink| {
            let is_on = |bus: &[u32; 2]| joined(link.clock, bus[0]) && joined(link.data, bus[1]);
            !self.core.part_info[link.part as usize].loose && self.i2c_buses.iter().any(is_on)
        };
        self.i2c.iter().any(is_there) || self.core.has_unknown_chip_on(bus)
    }
    /// Speed of the bus whose master has its clock at this pin.
    pub(crate) fn i2c_hz(&self, scl: PinId) -> u32 {
        self.i2c_rates.iter().find(|(clock, _)| *clock == scl).map_or(I2C_HERTZ, |(_, hz)| *hz)
    }
    /// A byte on a bus whose lines rise too slowly.
    fn i2c_heard(&self, scl: Option<PinId>, value: u8) -> u8 {
        if self.i2c_slow.iter().any(|bus| Some(*bus) == scl) { lagging(value, 8, false, true, true) } else { value }
    }
    pub fn i2c_write(&mut self, scl: Option<PinId>, value: u8) -> bool {
        let value = self.i2c_heard(scl, value);
        self.trace_i2c(scl, I2cKind::Write, value);
        let taken = self.with_i2c(scl, |target, ctx| target.write(ctx, value), |a, b| a | b).unwrap_or(false);
        self.play_i2c_later(scl, I2cMove::Byte { value, taken });
        taken
    }
    pub fn i2c_read(&mut self, scl: Option<PinId>) -> u8 {
        let value = self.with_i2c(scl, |target, ctx| target.read(ctx), |a, b| a & b).unwrap_or(0xFF);
        let value = self.i2c_heard(scl, value);
        self.trace_i2c(scl, I2cKind::Read, value);
        // whether the master takes it is only known when it goes on or stops
        self.play_i2c_later(scl, I2cMove::Byte { value, taken: true });
        value
    }
    /// The rest of a transaction that `i2c_start` began to play.
    fn play_i2c_later(&mut self, scl: Option<PinId>, what: I2cMove) {
        if self.core.edge_pins > 0
            && let Some((scl, sda)) = self.i2c_data.iter().find(|(bus, _)| Some(*bus) == scl).copied()
            && self.plays_i2c(scl)
        {
            self.play_i2c(scl, sda, what);
            self.settle();
        }
    }
    pub fn i2c_stop(&mut self, scl: Option<PinId>) {
        self.trace_i2c(scl, I2cKind::Stop, 0);
        self.with_i2c(scl, |target, ctx| target.stop(ctx), |(), ()| ());
        self.play_i2c_later(scl, I2cMove::Stop);
        self.i2c_active.retain(|(bus, _)| Some(*bus) != scl);
    }
    fn i2c_responder(&self, scl: Option<PinId>) -> Option<u32> {
        self.i2c_active.iter().find(|(bus, _)| Some(*bus) == scl).map(|(_, part)| *part)
    }
    /// Lets the chip that was addressed act, or all of them after a general call.
    fn with_i2c<R>(
        &mut self,
        scl: Option<PinId>,
        mut action: impl FnMut(&mut dyn crate::I2cTarget, &mut Ctx) -> R,
        both: impl Fn(R, R) -> R,
    ) -> Option<R> {
        let mut result = None;
        for index in 0..self.i2c_active.len() {
            let (bus, part) = self.i2c_active[index];
            if Some(bus) != scl || !self.core.part_info[part as usize].powered {
                continue;
            }
            let Some(target) = self.parts[part as usize].as_mut().and_then(|p| p.i2c()) else { continue };
            let own = action(target, &mut Ctx { core: &mut self.core, part: PartId(part) });
            result = Some(match result {
                Some(other) => both(other, own),
                None => own,
            });
        }
        if result.is_some() {
            self.settle();
        }
        result
    }
    fn trace_i2c(&mut self, scl: Option<PinId>, kind: I2cKind, byte: u8) {
        if let Some(scl) = scl.filter(|_| self.core.wires.is_on()) {
            self.core.wires.transfers.count_i2c(scl);
        }
        if self.core.trace.on {
            let part = self.i2c_responder(scl).map(PartId);
            let hz = scl.map_or(I2C_HERTZ, |scl| self.i2c_hz(scl));
            self.core.trace.push(TraceEvent::I2c { ns: self.core.now, part, kind, byte, hz });
        }
    }

    // ---- UART --------------------------------------------------------------------------------------------
    pub(crate) fn carry_serial(&mut self, sender: PinId, mut byte: SerialByte) {
        let sent = byte;
        let net = self.core.net(sender);
        let signal = self.core.signal(sender);
        if signal == NONE {
            self.core.line_stuck(sender, "serial data");
            return;
        }
        if self.core.trace.on {
            self.core.trace.push(TraceEvent::Serial { ns: self.core.now, net: crate::NetId(net), byte });
        }
        if let Some(rival) = self.core.line_held(sender, net) {
            self.core.serial_blocked(sender, rival, net);
            return;
        }
        let (last, until) = self.talking[signal as usize];
        self.talking[signal as usize] = (sender, self.core.now + byte.duration());
        if last != sender && until > self.core.now {
            self.core.talk_at_once(last, sender, net, Severity::Warning);
            byte.value &= 0x55; // two characters on top of each other; low wins
        }
        if self.core.wires.is_on() {
            self.core.wires.transfers.count_serial(sender, byte.baud);
        }
        for index in self.core.paths.signal_pins.range(signal) {
            let listener = PinId(self.core.paths.signal_pins.at(index));
            let far = self.core.net(listener);
            if listener == sender || (far != net && self.core.line_held(sender, far).is_some()) {
                continue;
            }
            let Pin { part, processor, .. } = self.core.pins[listener.0 as usize];
            let mut byte = byte;
            if self.core.wires.is_on()
                && let Some(ones_late) = self.core.serial_way(sender, listener, byte.baud)
            {
                byte = byte.lagging(ones_late);
            }
            if processor != NONE {
                self.core.events[processor as usize].push(PinEvent::Serial { at: self.core.at, pin: listener, byte });
                continue;
            }
            if !self.core.part_info[part.0 as usize].powered {
                continue;
            }
            if let Some((baud, inverted)) = self.core.pin_info[listener.0 as usize].listens
                && !byte.matches(baud, inverted)
            {
                self.core.serial_mismatch(sender, listener, byte, baud, inverted);
                let Some(value) = byte.heard_at(baud, inverted) else { continue };
                byte = SerialByte { value, baud, inverted, ..byte };
            }
            self.call(part.0 as usize, |part, ctx| part.on_serial(ctx, listener, byte));
        }
        if self.core.edges_wanted(signal, sender) {
            self.play_serial(sender, sent);
        }
    }

    // ---- bursts ------------------------------------------------------------------------------------------
    pub(crate) fn carry_wave(&mut self, sender: PinId, wave: &Rc<Wave>) {
        let net = self.core.net(sender);
        let signal = self.core.signal(sender);
        if signal == NONE || self.core.solver.is_stiff(net) {
            self.core.line_stuck(sender, "pulses");
            return;
        }
        if self.core.trace.on {
            self.core.trace.push(TraceEvent::Wave { ns: self.core.now, net: crate::NetId(net), wave: wave.clone() });
        }
        if let Some(moves) = self.core.solver.moves.get_mut(signal as usize) {
            *moves += wave.edges.len() as u64;
        }
        let waves = &mut self.waves[signal as usize];
        match waves.iter_mut().find(|(pin, _)| *pin == sender) {
            Some((_, old)) => *old = wave.clone(),
            None => waves.push((sender, wave.clone())),
        }
        for index in self.core.paths.signal_pins.range(signal) {
            let listener = PinId(self.core.paths.signal_pins.at(index));
            let Pin { part, processor, .. } = self.core.pins[listener.0 as usize];
            if listener == sender || processor != NONE {
                continue;
            }
            if self.core.part_info[part.0 as usize].powered {
                self.call(part.0 as usize, |part, ctx| part.on_wave(ctx, listener, wave));
            } else {
                self.core.unpowered(part, Severity::Info);
            }
        }
        if self.core.edges_wanted(signal, sender) {
            self.play_wave(sender, wave);
        }
    }
    pub(crate) fn carry_stream(&mut self, sender: PinId, bits: &Rc<Stream>) {
        let beyond = self.core.paths.link_of(self.core.net(sender));
        if beyond == NONE {
            return;
        }
        for index in self.core.paths.link_pins.range(beyond) {
            let listener = PinId(self.core.paths.link_pins.at(index));
            let part = self.core.pins[listener.0 as usize].part;
            let hears = listener != sender && self.core.pin_info[listener.0 as usize].takes_stream;
            if hears && self.core.part_info[part.0 as usize].powered {
                self.call(part.0 as usize, |part, ctx| part.on_stream(ctx, listener, bits));
            }
        }
    }
    /// Level at an absolute time, including bursts and clocks other pins on this net send.
    pub fn sample(&self, pin: PinId, time: Ns) -> Level {
        let waves = self.waves.get(self.core.signal(pin) as usize).map_or(&[][..], |w| w);
        for (sender, wave) in waves {
            if *sender != pin && time >= wave.start && time < wave.start + wave.length {
                return if wave.level_at(time) { Level::High } else { Level::Low };
            }
        }
        if let Some(clock) = self.core.clock_at(pin) {
            return if clock.level_at(time) { Level::High } else { Level::Low };
        }
        self.core.level(pin)
    }
    /// The burst another pin on this net has on the wire at some moment in `from..to`. Lets a DMA capture be
    /// filled from one `Wave::level_at` loop instead of a `sample` call per sample.
    pub fn wave_between(&self, pin: PinId, from: Ns, to: Ns) -> Option<Rc<Wave>> {
        let waves = self.waves.get(self.core.signal(pin) as usize)?;
        waves.iter().find(|(sender, w)| *sender != pin && w.start < to && w.start + w.length > from).map(|(_, w)| w.clone())
    }
}
