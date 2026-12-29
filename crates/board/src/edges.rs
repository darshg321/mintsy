//! What chips make of bus pins that move one by one: an FPGA, a logic chip or firmware that bit-bangs. The fabric collects
//! the bits into bytes for `SpiTarget` and `I2cTarget` and puts their answers on the wires at the right edges. Bytes that
//! a peripheral sends in one piece take the short way in `bus.rs` and never come here.
use crate::bus::{I2cLink, SpiLink, joined};
use crate::part::Ctx;
use crate::solver::NONE;
use crate::state::{Core, Pin};
use crate::trace::{I2cKind, TraceEvent};
use crate::{Fabric, Lanes, Level, Ns, PartId, PinId, Severity};

/// Output resistance of a chip that answers.
const OUTPUT_OHMS: f64 = 30.0;
/// Edges of a byte: so many clocks that a chip cannot hear are no accident.
const STRAYS: u8 = 16;
/// So many bits that move at the wrong clock edge are a wrong SPI mode.
const SLIPS: u8 = 3;
/// Starts and stops on an I2C bus after which the ratio to the clocks says whether the two lines are the right way round.
const CONDITIONS: u16 = 16;
/// Times a line without a pull-up was let go before it is reported.
const LET_GO: u16 = 16;

/// The bits of an SPI chip.
pub(crate) struct SpiBits {
    /// Its last clock was an edge and not a whole byte. Also before the first clock, since its first bit has to be on the
    /// wire by then.
    pub on: bool,
    /// Bits of the present byte that have been clocked, and what came in.
    count: u8,
    shift: u8,
    /// The byte that goes out.
    out: u8,
    lanes: Lanes,
    /// IO0 (data in), IO1 (data out), IO2, IO3. The last two only for chips with quad modes.
    data: [Option<PinId>; 4],
    /// Which of them it drives.
    driven: u8,
    /// Takes bits in when the clock rises (modes 0 and 3) and changes its output when it falls.
    rising: bool,
    started: Ns,
    /// Clocks while its select floats or its supply is missing.
    strays: u8,
    /// Bits that changed between the edge at which the chip takes them and the one at which they should.
    slips: u8,
}

impl SpiBits {
    pub fn new([_, _, input, output]: [PinId; 4], quad: Option<[PinId; 2]>) -> Self {
        Self {
            on: true,
            count: 0,
            shift: 0,
            out: 0xFF,
            lanes: Lanes::default(),
            data: [Some(input), Some(output).filter(|output| *output != input), quad.map(|q| q[0]), quad.map(|q| q[1])],
            driven: 0,
            rising: true,
            started: 0,
            strays: 0,
            slips: 0,
        }
    }
    /// What was told once these had come to a number is told again.
    pub fn tell_again(&mut self) {
        (self.strays, self.slips) = (0, 0);
    }
}

/// How far an I2C chip has got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Waits for a start condition: the bus is free, or somebody else was addressed.
    Idle,
    Address,
    Write,
    Read,
}

/// The bits of an I2C chip.
pub(crate) struct I2cBits {
    step: Step,
    /// Clocks of the present byte, 9 with the acknowledge.
    count: u8,
    byte: u8,
    /// It was addressed and has not seen the stop yet.
    active: bool,
    /// The same pins are its SPI port, and it has been selected.
    pub off: bool,
    conditions: u16,
    clocks: u16,
    let_go: u16,
    pub told: bool,
}

impl I2cBits {
    pub fn tell_again(&mut self) {
        (self.let_go, self.told) = (0, false);
    }
}
impl Default for I2cBits {
    fn default() -> Self {
        Self { step: Step::Idle, count: 0, byte: 0, active: false, off: false, conditions: 0, clocks: 0, let_go: 0, told: false }
    }
}

impl Fabric {
    /// A pin that is part of a bus moved.
    pub(crate) fn bus_edge(&mut self, pin: PinId, level: Level) {
        let Pin { part, selects, spi_clock, i2c, ear, .. } = self.core.pins[pin.0 as usize];
        if spi_clock != NONE {
            self.spi_edge(spi_clock as usize, level);
        }
        if selects != NONE && self.core.part_info[part.0 as usize].powered {
            self.select_spi(selects as usize, level);
        }
        if i2c != NONE {
            self.i2c_edge(i2c as usize, pin, level);
        }
        if ear != NONE {
            self.core.ear_edge(ear as usize, level);
        }
    }
    /// Its supply came or went: whatever was under way is over.
    pub(crate) fn reset_bits(&mut self, part: usize) {
        self.i2c_active.retain(|(_, active)| *active as usize != part);
        for link in self.spi.iter_mut().filter(|link| link.part as usize == part) {
            (link.bits.count, link.bits.driven, link.bits.strays, link.selected) = (0, 0, 0, false);
        }
        for link in self.i2c.iter_mut().filter(|link| link.part as usize == part) {
            link.bits = I2cBits::default();
        }
    }

    // ---- SPI ---------------------------------------------------------------------------------------------
    fn spi_edge(&mut self, index: usize, level: Level) {
        let link = &mut self.spi[index];
        if level == Level::Floating || (link.clock == self.expanding && !link.by_bits) {
            return;
        }
        let part = PartId(link.part);
        let select = self.core.level(link.select);
        if select == Level::High {
            return;
        }
        if select == Level::Floating || !self.core.part_info[part.0 as usize].powered {
            // lines also move once or twice while the board gets its supply
            link.bits.strays = link.bits.strays.saturating_add(1);
            if link.bits.strays == STRAYS && select == Level::Floating {
                self.core.select_floats(part, link.select);
            } else if link.bits.strays == STRAYS {
                self.core.unpowered(part, Severity::Error);
            }
            return;
        }
        if !(link.bits.on && link.selected) {
            // bytes came before this, or it got its supply with the select already low
            (link.selected, link.bits.on, link.bits.count) = (true, true, 0);
            self.first_spi_byte(index);
        }
        let SpiLink { bits, clocked, .. } = &mut self.spi[index];
        if (level == Level::High) != bits.rising {
            if (bits.count > 0 || *clocked > 0)
                && bits.lanes == Lanes::default()
                && self.core.takes_one(bits.data[0]) != (bits.shift & 1 != 0)
            {
                bits.slips = bits.slips.saturating_add(1);
                if bits.slips == SLIPS {
                    let taken = bits.rising;
                    let edge = if taken { "rises" } else { "falls" };
                    self.core.spi_disagrees(part, || {
                        [format!("changes data when the clock {edge}"), format!("takes data when the clock {edge}")]
                    });
                }
            }
            if bits.count == 0 {
                self.next_spi_byte(index);
            }
            self.spi_output(index);
            return;
        }
        if bits.count == 0 {
            bits.started = self.core.at;
        }
        if bits.lanes.reads {
            for pin in bits.data.iter().take(usize::from(bits.lanes.count)).rev() {
                bits.shift = bits.shift << 1 | u8::from(self.core.takes_one(*pin));
            }
        }
        bits.count += bits.lanes.count;
        if bits.count >= 8 {
            self.finish_spi_byte(index);
        }
    }

    /// A clock from a master that sends whole bytes, without data: the open lines read as ones.
    pub(crate) fn idle_clock(&mut self, index: usize) {
        let link = &mut self.spi[index];
        let part = PartId(link.part);
        if !self.core.part_info[part.0 as usize].powered {
            return;
        }
        if link.bits.on {
            self.core.stop_spi_bits(link);
            link.bits.count = 0;
        }
        let Some(target) = self.parts[part.0 as usize].as_mut().and_then(|p| p.spi()) else { return };
        link.bits.count += target.lanes().count;
        if link.bits.count >= 8 {
            (link.bits.count, link.selected) = (0, true);
            link.clocked = link.clocked.saturating_add(1);
            target.exchange(&mut Ctx { core: &mut self.core, part }, 0xFF);
        }
    }

    fn first_spi_byte(&mut self, index: usize) {
        let link = &mut self.spi[index];
        let Some(target) = self.parts[link.part as usize].as_mut().and_then(|p| p.spi()) else { return };
        link.bits.rising = target.supports_mode(0) || target.supports_mode(3);
        self.next_spi_byte(index);
    }
    /// The first edge of a transaction, or the end of a byte: what comes next, and how?
    fn next_spi_byte(&mut self, index: usize) {
        let link = &mut self.spi[index];
        let Some(target) = self.parts[link.part as usize].as_mut().and_then(|p| p.spi()) else { return };
        link.bits.lanes = target.lanes();
        link.bits.out = target.next_out(&Ctx { core: &mut self.core, part: PartId(link.part) });
    }

    /// Puts the next bit or bits on the data lines and lets go of the others.
    fn spi_output(&mut self, index: usize) {
        let link = &mut self.spi[index];
        let bits = &mut link.bits;
        if let (Lanes { count: 1, reads: true }, Some(output), 2) = (bits.lanes, bits.data[1], bits.driven) {
            let high = bits.out << bits.count & 0x80 != 0;
            let volts = if high { self.core.part_info[link.part as usize].io_volts } else { 0.0 };
            self.core.drive(output, volts, OUTPUT_OHMS);
            return;
        }
        let (first, width): (u8, u8) = match (bits.lanes.count, bits.lanes.reads) {
            (1, true) => (1, 1),
            (1, false) => (0, 1),
            (count, false) => (0, count),
            (_, true) => (0, 0),
        };
        let value = bits.out.checked_shr(u32::from(8 - bits.count.min(8)).saturating_sub(u32::from(width))).unwrap_or(0);
        let mask = ((1_u8 << width) - 1) << first;
        for (lane, pin) in bits.data.iter().enumerate() {
            let Some(pin) = *pin else { continue };
            if mask >> lane & 1 != 0 {
                let high = value >> (lane - usize::from(first)) & 1 != 0;
                let volts = if high { self.core.part_info[link.part as usize].io_volts } else { 0.0 };
                self.core.drive(pin, volts, OUTPUT_OHMS);
            } else if bits.driven >> lane & 1 != 0 {
                self.core.release(pin);
            }
        }
        bits.driven = mask;
    }

    fn finish_spi_byte(&mut self, index: usize) {
        let link = &mut self.spi[index];
        let part = PartId(link.part);
        let bits = &mut link.bits;
        let value = if bits.lanes.reads { bits.shift } else { 0xFF };
        let first = link.clocked == 0;
        link.clocked = link.clocked.saturating_add(1);
        bits.count = 0;
        let (clocks, elapsed, out) =
            (u64::from(8 / bits.lanes.count.max(1)) - 1, self.core.at.saturating_sub(bits.started), bits.out);
        let Some(target) = self.parts[link.part as usize].as_mut().and_then(|p| p.spi()) else { return };
        // times are whole nanoseconds, so allow for two of them
        let (hz, limit) = (clocks * 1_000_000_000 / (elapsed + 2), target.max_hz());
        if hz > u64::from(limit) {
            self.core.too_fast(part, hz as u32, limit);
        }
        if first && matches!(value, 0 | 0xFF) {
            self.core.check_spi_data(link);
        } else if bits.lanes == (Lanes { count: 1, reads: false }) && self.core.driver(link.input, part).is_some() {
            self.core.spi_unreachable(link, [None; 3]);
        }
        target.exchange(&mut Ctx { core: &mut self.core, part }, value);
        if self.core.trace.on {
            self.core.trace.push(TraceEvent::Spi { ns: self.core.now, part, mosi: value, miso: out, hz: 0 });
        }
    }

    /// The select pin moved while its master moves single pins.
    pub(crate) fn select_spi_bits(&mut self, index: usize, selected: bool) {
        let link = &mut self.spi[index];
        if !link.bits.on {
            return;
        }
        link.bits.count = 0;
        if !selected {
            self.core.release_spi_bits(link);
            return;
        }
        let (part, clock, output) = (link.part, link.clock, link.output);
        // in mode 0 the first bit is taken by the first edge
        self.first_spi_byte(index);
        self.spi_output(index);
        let rival = |other: &&SpiLink| {
            other.part != part && other.selected && other.clock == clock && joined(other.output, output) && other.bits.driven != 0
        };
        if let Some(rival) = self.spi.iter().find(rival) {
            self.core.both_answer(PartId(rival.part), PartId(part), "selected".to_owned());
        }
    }

    // ---- I2C ---------------------------------------------------------------------------------------------
    fn i2c_edge(&mut self, index: usize, pin: PinId, level: Level) {
        let link = &mut self.i2c[index];
        let bits = &mut link.bits;
        if bits.off || link.clock == self.expanding || self.core.is_played(link.clock) {
            return;
        }
        let [clock, data] = link.pins;
        if level == Level::Floating {
            bits.let_go = bits.let_go.saturating_add(1);
            if bits.let_go == LET_GO {
                self.core.i2c_not_idle(clock, data);
            }
            return;
        }
        let part = PartId(link.part);
        let clock_high = self.core.pins[clock.0 as usize].last_level == Level::High;
        if pin == data && clock_high {
            let start = level == Level::Low;
            if !self.core.part_info[part.0 as usize].powered {
                if start && !std::mem::replace(&mut bits.told, true) {
                    self.core.unpowered(part, Severity::Warning);
                }
                return;
            }
            bits.conditions += 1;
            if bits.conditions == CONDITIONS {
                // a chip that is wired correctly sees nine clocks or more between a start and a stop
                if bits.clocks < 2 * CONDITIONS {
                    self.core.unreachable(part, "I2C", &[clock, data], &[]);
                }
                (bits.conditions, bits.clocks) = (0, 0);
            }
            self.i2c_condition(index, start);
        } else if pin == clock && self.core.part_info[part.0 as usize].powered {
            if level == Level::Low {
                self.i2c_clock_falls(index);
                return;
            }
            bits.clocks = bits.clocks.saturating_add(1);
            let high = self.core.pins[data.0 as usize].last_level != Level::Low;
            match bits.step {
                Step::Address | Step::Write if bits.count < 8 => bits.byte = bits.byte << 1 | u8::from(high),
                // the master does not want another byte
                Step::Read if bits.count == 8 && high => bits.step = Step::Idle,
                _ => {}
            }
            bits.count = (bits.count + 1).min(9);
        }
    }

    /// Start (again) or stop.
    fn i2c_condition(&mut self, index: usize, start: bool) {
        let link = &mut self.i2c[index];
        let was_active = std::mem::take(&mut link.bits.active);
        (link.bits.count, link.bits.step) = (0, if start { Step::Address } else { Step::Idle });
        if was_active && !start {
            self.with_i2c_link(index, I2cKind::Stop, |target, ctx| (target.stop(ctx), 0));
        }
    }

    /// The only time a chip changes its data pin.
    fn i2c_clock_falls(&mut self, index: usize) {
        let I2cLink { bits, .. } = &mut self.i2c[index];
        let (step, count, byte) = (bits.step, bits.count, bits.byte);
        match (step, count) {
            // nothing to say, or the master acknowledges
            (Step::Idle, _) | (Step::Read, 8) => self.i2c_pull(index, false),
            (Step::Address, 8) => {
                let (address, read) = (byte >> 1, byte & 1 != 0);
                let taken = self.with_i2c_link(index, I2cKind::Start, |target, ctx| (target.start(ctx, address, read), byte));
                // the clock has just been pulled low by the master; every chip on the bus says whether it answers
                let I2cLink { part, clock, .. } = self.i2c[index];
                if let Some(master) = self.core.driver(clock, PartId(part)).filter(|_| address != 0) {
                    self.core.i2c_asked(master, address, taken == Some(true));
                }
                self.i2c_answer(index, taken.unwrap_or(false));
                if taken == Some(true) {
                    self.check_i2c_clash(index, address);
                }
            }
            (Step::Write, 8) => {
                let taken = self.with_i2c_link(index, I2cKind::Write, |target, ctx| (target.write(ctx, byte), byte));
                self.i2c_answer(index, taken.unwrap_or(false));
            }
            (Step::Address, 9) if byte & 1 == 0 => {
                (self.i2c[index].bits.step, self.i2c[index].bits.count) = (Step::Write, 0);
                self.i2c_pull(index, false);
            }
            (Step::Address | Step::Read, 9) => {
                let next = self.with_i2c_link(index, I2cKind::Read, |target, ctx| {
                    let byte = target.read(ctx);
                    (byte, byte)
                });
                let bits = &mut self.i2c[index].bits;
                (bits.step, bits.count, bits.byte) = (Step::Read, 0, next.unwrap_or(0xFF));
                let low = bits.byte & 0x80 == 0;
                self.i2c_pull(index, low);
            }
            (Step::Write, 9) => {
                self.i2c[index].bits.count = 0;
                self.i2c_pull(index, false);
            }
            (Step::Read, 1..8) => self.i2c_pull(index, byte << count & 0x80 == 0),
            _ => {}
        }
    }
    fn i2c_answer(&mut self, index: usize, taken: bool) {
        let bits = &mut self.i2c[index].bits;
        bits.active |= taken;
        if !taken {
            bits.step = Step::Idle;
        }
        self.i2c_pull(index, taken);
    }
    fn i2c_pull(&mut self, index: usize, low: bool) {
        let data = self.i2c[index].pins[1];
        if low {
            self.core.drive(data, 0.0, OUTPUT_OHMS);
        } else {
            self.core.release(data);
        }
    }
    fn with_i2c_link<R>(
        &mut self,
        index: usize,
        kind: I2cKind,
        action: impl FnOnce(&mut dyn crate::I2cTarget, &mut Ctx) -> (R, u8),
    ) -> Option<R> {
        let part = PartId(self.i2c[index].part);
        let target = self.parts[part.0 as usize].as_mut()?.i2c()?;
        let (result, byte) = action(target, &mut Ctx { core: &mut self.core, part });
        if self.core.trace.on {
            self.core.trace.push(TraceEvent::I2c { ns: self.core.now, part: Some(part), kind, byte, hz: 0 });
        }
        Some(result)
    }
    fn check_i2c_clash(&mut self, index: usize, address: u8) {
        let I2cLink { part, clock, data, .. } = self.i2c[index];
        let same = |other: &&I2cLink| {
            let bits = &other.bits;
            other.part != part && other.clock == clock && other.data == data && bits.active && bits.step == Step::Address
        };
        if let Some(other) = self.i2c.iter().find(same) {
            self.core.both_answer(PartId(other.part), PartId(part), format!("at 0x{address:02X}"));
        }
    }
}

impl Core {
    /// The data lines of a master reach those of the chip, one by one.
    pub fn on_lines(&self, link: &SpiLink, master: &[Option<PinId>]) -> bool {
        link.bits
            .data
            .iter()
            .zip(master)
            .all(|(chip, master)| chip.zip(*master).is_some_and(|(chip, master)| joined(self.signal(chip), self.signal(master))))
    }
    /// What a chip makes of a data line at a clock edge: the level from before that edge, in case both moved together. An
    /// open line reads as one, as in `idle_byte`.
    fn takes_one(&self, pin: Option<PinId>) -> bool {
        pin.is_none_or(|pin| self.pins[pin.0 as usize].last_level != Level::Low)
    }
    /// The clock of this chip is on the wire of the master, but one of its data lines goes through a buffer or a gate, which
    /// passes on levels and not bytes. `signals` are those of MOSI and MISO.
    pub fn behind_logic(&self, link: &SpiLink, [output, input]: [u32; 2]) -> bool {
        let own = PartId(link.part);
        let hears = |signal: u32| {
            let mut pins = self.paths.signal_pins.of(signal).iter().copied();
            self.has_edge_pin(signal, None)
                && pins.any(|pin| self.pins[pin as usize].processor == NONE && self.pin_info[pin as usize].hears_bits())
        };
        let sent = !joined(output, link.input) && hears(output) && self.driver(link.input, own).is_some();
        sent || (input != NONE && !joined(input, link.output) && hears(link.output))
    }
    /// A pin of another part that drives this wire.
    fn driver(&self, signal: u32, own: PartId) -> Option<PinId> {
        let pins = self.paths.signal_pins.of(signal).iter().map(|pin| PinId(*pin));
        let mut others = pins.filter(|pin| self.pins[pin.0 as usize].part != own);
        others.find(|pin| self.solver.drives[pin.0 as usize].siemens > 1e-3)
    }
    /// The chip lets go of the data lines.
    pub fn release_spi_bits(&mut self, link: &mut SpiLink) {
        for (lane, pin) in link.bits.data.iter().enumerate() {
            if let Some(pin) = pin.filter(|_| link.bits.driven >> lane & 1 != 0) {
                self.release(pin);
            }
        }
        link.bits.driven = 0;
    }
    /// The chip hears whole bytes from now on.
    #[cold]
    pub fn stop_spi_bits(&mut self, link: &mut SpiLink) {
        self.release_spi_bits(link);
        link.bits.on = false;
    }

    /// The first byte of a transaction was all ones or zeros. Does anybody drive the line?
    #[cold]
    fn check_spi_data(&mut self, link: &SpiLink) {
        let own = PartId(link.part);
        if self.driver(link.input, own).is_some() {
            return;
        }
        let port = self.driver(link.output, own);
        self.spi_unreachable(link, [None, port, None]);
    }
}
