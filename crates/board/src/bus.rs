//! Bytes, characters and bursts between chips, and what to tell the user when they do not arrive.
use crate::edges::{I2cBits, SpiBits};
use crate::part::Ctx;
use crate::play::I2cMove;
use crate::solver::NONE;
use crate::state::{Core, Pin};
use crate::trace::{I2cKind, TraceEvent};
use crate::{Fabric, Lanes, Level, Ns, PartId, PinEvent, PinId, SerialByte, Severity, Wave};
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
    /// `Fabric::spi_unheard` when it was selected.
    unheard: u32,
    pub bits: SpiBits,
}

pub(crate) struct I2cLink {
    pub part: u32,
    pub clock: u32,
    pub data: u32,
    pub pins: [PinId; 2],
    pub bits: I2cBits,
}

/// Another output at least this strong on a wire drowns a UART.
const FIGHTING_SIEMENS: f64 = 1.0 / 200.0;

impl SpiLink {
    pub fn new(part: u32, pins: [PinId; 4], quad: Option<[PinId; 2]>, core: &Core) -> Self {
        let [select, clock, input, output] = pins;
        // a chip without an output names its input twice
        let sends = if input == output { NONE } else { core.signal(output) };
        let (clock, input, output) = (core.signal(clock), core.signal(input), sends);
        let bits = SpiBits::new(pins, quad);
        Self { part, select, clock, input, output, pins, selected: false, clocked: 0, unheard: 0, bits }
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
        let mut heard = false;
        for index in self.spi_on.range(clock) {
            let index = self.spi_on.at(index) as usize;
            let link = &mut self.spi[index];
            let part = link.part as usize;
            match self.core.level(link.select) {
                Level::High => continue,
                Level::Floating => {
                    self.core.spi_select_floats(PartId(part as u32), link.select);
                    continue;
                }
                Level::Low => {}
            }
            heard = true;
            if !self.core.part_info[part].powered {
                self.core.spi_unpowered(PartId(part as u32));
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
                self.core.spi_wrong_mode(PartId(part as u32), mode);
            }
            let limit = target.max_hz();
            if hz > limit {
                self.core.spi_too_fast(PartId(part as u32), hz, limit);
            }
            let half_duplex = target.lanes() == Lanes { count: 1, reads: false };
            let listening = joined(output, link.input) || half_duplex;
            let talking = joined(input, if half_duplex { link.input } else { link.output });
            let mut sent = if listening { value } else { self.core.idle_byte(Some(link.pins[2])) };
            if !right_mode {
                sent >>= 1; // each side samples while the other one changes its output: everything is a bit late
            }
            let mut received = target.exchange(&mut Ctx { core: &mut self.core, part: PartId(part as u32) }, sent);
            if !right_mode {
                received = received << 1 | 1;
            }
            if self.core.trace.on {
                let (ns, part) = (self.core.now, PartId(part as u32));
                self.core.trace.push(TraceEvent::Spi { ns, part, mosi: sent, miso: received });
            }
            // displays only listen: they have no output, see `SpiTarget::pins`
            let silent = link.pins[3] == link.pins[2];
            if half_duplex && !talking && miso.is_some() {
                self.core.spi_half_duplex(link, miso);
            } else if !listening || (!talking && !silent && miso.is_some()) {
                self.core.spi_miswired(link, [mosi, miso], [output, input]);
            }
            if !talking {
                continue;
            }
            if let Some((other, _)) = answer.replace((part, received)) {
                self.core.spi_contention(PartId(other as u32), PartId(part as u32));
            }
        }
        if !heard {
            self.spi_unheard = self.spi_unheard.wrapping_add(1);
            self.spi_unheard_clock = sck;
        }
        self.settle();
        let played = if self.core.edge_pins > 0 { self.play_spi([sck, mosi, miso], value, hz, mode) } else { None };
        match answer {
            Some((_, byte)) => byte,
            // data in and out on one wire: the master hears itself
            None if joined(output, input) => value,
            None => played.unwrap_or_else(|| self.core.idle_byte(miso)),
        }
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
            self.core.spi_lanes_differ(part, lanes, chip.count, wired);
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
        if self.core.edge_pins > 0 {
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
            (link.clocked, link.unheard) = (0, self.spi_unheard);
            for bus in self.i2c.iter_mut().filter(|bus| bus.part as usize == part && bus.pins.contains(&link.pins[1])) {
                bus.bits.off = true;
            }
        } else if link.clocked == 0 && link.unheard != self.spi_unheard {
            self.core.spi_no_clock(PartId(link.part), link.pins[1], self.spi_unheard_clock);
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
        for link in &self.i2c {
            let part = PartId(link.part);
            if !joined(link.clock, clock) || !joined(link.data, data) {
                if joined(link.clock, data) && joined(link.data, clock) {
                    self.core.i2c_swapped(part, scl, sda);
                    explained = true;
                }
                continue;
            }
            if !self.core.part_info[link.part as usize].powered {
                self.core.i2c_unpowered(part);
                explained = true;
                continue;
            }
            let Some(target) = self.parts[link.part as usize].as_mut().and_then(|p| p.i2c()) else { continue };
            if !target.start(&mut Ctx { core: &mut self.core, part }, address, read) {
                continue;
            }
            match self.i2c_active.iter_mut().find(|(bus, _)| *bus == scl) {
                // the general call is meant for everybody
                _ if address == 0 => self.i2c_active.push((scl, link.part)),
                Some((_, other)) => {
                    let other = PartId(std::mem::replace(other, link.part));
                    self.core.i2c_clash(other, part, address);
                }
                None => self.i2c_active.push((scl, link.part)),
            }
        }
        let first = address << 1 | u8::from(read);
        self.trace_i2c(Some(scl), I2cKind::Start, first);
        let taken = self.i2c_responder(Some(scl)).is_some();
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
    pub fn i2c_write(&mut self, scl: Option<PinId>, value: u8) -> bool {
        self.trace_i2c(scl, I2cKind::Write, value);
        let taken = self.with_i2c(scl, |target, ctx| target.write(ctx, value), |a, b| a | b).unwrap_or(false);
        self.play_i2c_later(scl, I2cMove::Byte { value, taken });
        taken
    }
    pub fn i2c_read(&mut self, scl: Option<PinId>) -> u8 {
        let value = self.with_i2c(scl, |target, ctx| target.read(ctx), |a, b| a & b).unwrap_or(0xFF);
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
        if self.core.trace.on {
            let part = self.i2c_responder(scl).map(PartId);
            self.core.trace.push(TraceEvent::I2c { ns: self.core.now, part, kind, byte });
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
            self.core.serial_collision(last, sender, net);
            byte.value &= 0x55; // two characters on top of each other; low wins
        }
        for index in self.core.paths.signal_pins.range(signal) {
            let listener = PinId(self.core.paths.signal_pins.at(index));
            let far = self.core.net(listener);
            if listener == sender || (far != net && self.core.line_held(sender, far).is_some()) {
                continue;
            }
            let Pin { part, processor, .. } = self.core.pins[listener.0 as usize];
            if processor != NONE {
                self.core.events[processor as usize].push(PinEvent::Serial { at: self.core.at, pin: listener, byte });
                continue;
            }
            if !self.core.part_info[part.0 as usize].powered {
                continue;
            }
            let mut byte = byte;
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
                self.core.wave_unpowered(part);
            }
        }
        if self.core.edges_wanted(signal, sender) {
            self.play_wave(sender, wave);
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

/// What holds a wire so that a UART cannot move it.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Holder {
    Rail,
    Output(PinId),
}

/// Findings about buses. Out of line: the callers are hot and these are not.
impl Core {
    fn line_held(&self, sender: PinId, net: u32) -> Option<Holder> {
        if self.solver.is_stiff(net) {
            return Some(Holder::Rail);
        }
        let others = self.solver.net_pins.of(net).iter().filter(|p| **p != sender.0);
        let rival = others.copied().find(|p| self.solver.drives[*p as usize].siemens >= FIGHTING_SIEMENS)?;
        Some(Holder::Output(PinId(rival)))
    }
    pub(crate) fn part_name(&self, part: PartId) -> String {
        self.part_info[part.0 as usize].reference.clone()
    }

    #[cold]
    pub(crate) fn spi_select_floats(&mut self, part: PartId, select: PinId) {
        if !self.part_info[part.0 as usize].powered {
            return;
        }
        let (name, label, net) = (self.part_name(part), self.label(select), self.net(select));
        let why = if net == NONE {
            "the pad is not connected to anything".to_string()
        } else {
            format!("nothing drives {}", self.net_name(net))
        };
        self.report(Severity::Warning, "spi-select-floating", &[&name], || {
            format!(
                "{label} floats while its bus is in use: {why}, so {name} may or may not answer and can \
                 disturb the other chips on the bus"
            )
        });
    }
    #[cold]
    pub(crate) fn spi_unpowered(&mut self, part: PartId) {
        let (name, why) = (self.part_name(part), self.power_problem(part));
        self.report(Severity::Error, "chip-unpowered", &[&name], || {
            format!("the firmware talks to {name} but it cannot answer: {why}")
        });
    }
    #[cold]
    fn spi_wrong_mode(&mut self, part: PartId, mode: u8) {
        let name = self.part_name(part);
        self.report(Severity::Error, "spi-mode", &[&name], || {
            format!("{name} does not support SPI mode {mode}: both sides read bits while they change and get garbage")
        });
    }
    #[cold]
    pub(crate) fn spi_too_fast(&mut self, part: PartId, hz: u32, limit: u32) {
        let name = self.part_name(part);
        self.report(Severity::Warning, "spi-too-fast", &[&name], || {
            format!("{name} is clocked at {:.2} MHz but rated for {:.2} MHz", f64::from(hz) / 1e6, f64::from(limit) / 1e6)
        });
    }
    #[cold]
    pub(crate) fn spi_contention(&mut self, first: PartId, second: PartId) {
        let names = [self.part_name(first), self.part_name(second)];
        self.report(Severity::Error, "spi-contention", &[&names[0], &names[1]], || {
            format!("{} and {} are selected together and answer on the same MISO line", names[0], names[1])
        });
    }
    #[cold]
    pub(crate) fn spi_half_duplex(&mut self, link: &SpiLink, miso: Option<PinId>) {
        let name = self.part_name(PartId(link.part));
        let own = self.label(link.pins[2]);
        let problem = miso.map_or_else(
            || "that line is still being driven from the other side".to_string(),
            |pin| format!("the firmware listens on {}", self.label(pin)),
        );
        self.report(Severity::Warning, "spi-half-duplex", &[&name], || {
            format!("{name} is in half duplex mode and answers on {own}, but {problem}: nothing arrives")
        });
    }
    #[cold]
    fn spi_lanes_differ(&mut self, part: PartId, master: u8, chip: u8, wired: bool) {
        let name = self.part_name(part);
        self.report(Severity::Error, "spi-lanes", &[&name], || {
            if wired {
                format!(
                    "the firmware moves a byte to or from {name} on {master} data line(s), but at that point the chip uses {chip} \
                     or sends the other way: both get garbage"
                )
            } else {
                format!("the {master} data lines of the bus do not reach the same data lines of {name}: both get garbage")
            }
        });
    }
    /// Data in or data out does not reach the bus master. `master` holds MOSI and MISO, `signals` their signals.
    #[cold]
    fn spi_miswired(&mut self, link: &SpiLink, master: [Option<PinId>; 2], signals: [u32; 2]) {
        let name = self.part_name(PartId(link.part));
        let [_, _, input, output] = link.pins.map(|p| (self.label(p), self.net_name(self.net(p)).to_string()));
        let master = master.map(|p| p.map_or_else(|| "nothing".to_string(), |p| self.label(p)));
        if joined(link.input, signals[1]) && joined(link.output, signals[0]) {
            self.report(Severity::Error, "spi-swapped", &[&name], || {
                format!(
                    "MOSI and MISO are swapped at {name}: {} is on the line {} listens to and {} on the one {} drives. The \
                     chip never understands a command",
                    input.0, master[1], output.0, master[0]
                )
            });
            return;
        }
        if !joined(link.input, signals[0]) {
            self.report(Severity::Error, "spi-no-mosi", &[&name], || {
                format!(
                    "{name} is selected and clocked but gets no data: {} is on {}, and the firmware sends on {}",
                    input.0, input.1, master[0]
                )
            });
        }
        if !joined(link.output, signals[1]) {
            self.report(Severity::Error, "spi-no-miso", &[&name], || {
                format!(
                    "the answers of {name} go nowhere: {} is on {}, and the firmware listens on {}",
                    output.0, output.1, master[1]
                )
            });
        }
    }
    #[cold]
    fn spi_no_clock(&mut self, part: PartId, clock: PinId, used: Option<PinId>) {
        let name = self.part_name(part);
        let (label, net) = (self.label(clock), self.net_name(self.net(clock)).to_string());
        let used = used.map_or_else(
            || "an SPI port whose clock is not routed to any pin".to_string(),
            |p| format!("{} on {}", self.label(p), self.net_name(self.net(p))),
        );
        self.report(Severity::Error, "spi-no-clock", &[&name], || {
            format!("{name} was selected but never saw a clock: {label} is on {net}, while the firmware clocked {used}")
        });
    }

    #[cold]
    pub(crate) fn i2c_not_idle(&mut self, scl: PinId, sda: PinId) {
        let names = [scl, sda].map(|p| self.net_name(self.net(p)).to_string());
        let volts = [scl, sda].map(|p| crate::state::show_volts(self.volts(p)));
        self.report(Severity::Error, "i2c-bus-low", &[&names[0], &names[1]], || {
            format!(
                "I2C bus {} / {} does not idle high ({} / {}): missing pull-up resistor or a shorted line",
                names[0], names[1], volts[0], volts[1]
            )
        });
    }
    #[cold]
    pub(crate) fn i2c_swapped(&mut self, part: PartId, scl: PinId, sda: PinId) {
        let name = self.part_name(part);
        let nets = [scl, sda].map(|p| self.net_name(self.net(p)).to_string());
        self.report(Severity::Error, "i2c-swapped", &[&name], || {
            format!("SCL and SDA are swapped at {name}: its clock is on {} and its data on {}", nets[1], nets[0])
        });
    }
    #[cold]
    pub(crate) fn i2c_unpowered(&mut self, part: PartId) {
        let (name, why) = (self.part_name(part), self.power_problem(part));
        self.report(Severity::Warning, "chip-unpowered", &[&name], || {
            format!("the firmware uses the I2C bus of {name} but it cannot answer: {why}")
        });
    }
    #[cold]
    pub(crate) fn i2c_clash(&mut self, first: PartId, second: PartId, address: u8) {
        let names = [self.part_name(first), self.part_name(second)];
        self.report(Severity::Error, "i2c-address-clash", &[&names[0], &names[1]], || {
            format!("{} and {} both answer at 0x{address:02X}", names[0], names[1])
        });
    }

    #[cold]
    fn serial_blocked(&mut self, sender: PinId, rival: Holder, net: u32) {
        let (name, label) = (self.reference(sender).to_string(), self.label(sender));
        let net_name = self.net_name(net).to_string();
        match rival {
            Holder::Rail => self.line_stuck(sender, "serial data"),
            Holder::Output(rival) => {
                let (other, other_label) = (self.reference(rival).to_string(), self.label(rival));
                self.report(Severity::Error, "uart-two-transmitters", &[&name, &other, &net_name], || {
                    format!(
                        "{label} sends serial data on {net_name} while {other_label} drives the same wire: two outputs are \
                         connected together (TX to TX?) and nothing readable arrives"
                    )
                });
            }
        }
    }
    #[cold]
    fn serial_collision(&mut self, first: PinId, second: PinId, net: u32) {
        let names = [first, second].map(|p| self.reference(p).to_string());
        let labels = [first, second].map(|p| self.label(p));
        let net = self.net_name(net).to_string();
        self.report(Severity::Warning, "uart-collision", &[&names[0], &names[1], &net], || {
            format!("{} and {} talk at the same time on {net}; the characters garble each other", labels[0], labels[1])
        });
    }
    #[cold]
    fn serial_mismatch(&mut self, sender: PinId, listener: PinId, byte: SerialByte, baud: u32, inverted: bool) {
        let names = [sender, listener].map(|p| self.reference(p).to_string());
        let labels = [sender, listener].map(|p| self.label(p));
        let polarity = |inverted| if inverted { " inverted" } else { "" };
        self.report(Severity::Warning, "uart-baud-mismatch", &[&names[0], &names[1]], || {
            format!(
                "{} sends at {} baud{} but {} is set to {baud}{}: it reads garbage",
                labels[0],
                byte.baud,
                polarity(byte.inverted),
                labels[1],
                polarity(inverted)
            )
        });
    }
    #[cold]
    fn wave_unpowered(&mut self, part: PartId) {
        let (name, why) = (self.part_name(part), self.power_problem(part));
        // normal on the bench with only USB plugged in, so not an error
        self.report(Severity::Info, "module-unpowered", &[&name], || format!("{name} gets signals but is off: {why}"));
    }
    /// `pin` sends on a wire that is tied to a supply or ground.
    #[cold]
    pub(crate) fn line_stuck(&mut self, pin: PinId, what: &str) {
        let net = self.net(pin);
        if net == NONE {
            return;
        }
        let (name, label) = (self.reference(pin).to_string(), self.label(pin));
        let (net, volts) = (self.net_name(net).to_string(), crate::state::show_volts(self.net_volts(net)));
        self.report(Severity::Error, "signal-stuck", &[&name, &net], || {
            format!("{label} is meant to carry {what}, but {net} is tied to a supply or ground at {volts}: nothing gets through")
        });
    }
}
