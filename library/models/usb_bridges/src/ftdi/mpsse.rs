//! The Multi-Protocol Synchronous Serial Engine: a stream of commands from the computer that shifts data, moves pins
//! and waits for them.
//!
//! Signals, speed and timing are from the FT2232H datasheet, 4.6, the commands from FTDI's application note `AN_108`,
//! version 1.5. What neither settles is known from pyftdi, libftdi and icestorm, which work with the real chip, or is
//! marked "not verified".
//!
//! Every bit is made on the wires: data moves shortly after a clock edge, the input is sampled just before one. Whole
//! bytes that look like SPI go through the board as bytes, which is the same thing much faster.
use super::fifo::Fifo;
use super::pads::Pads;
use board::{Clock, Ctx, Ns, PinId};

/// Bits of a shift command.
const WRITE_FALLING: u8 = 0x01;
const BITS: u8 = 0x02;
const READ_FALLING: u8 = 0x04;
const LSB_FIRST: u8 = 0x08;
const WRITE: u8 = 0x10;
const READ: u8 = 0x20;
const TMS: u8 = 0x40;

/// Pads.
const TCK: usize = 0;
const TDI: usize = 1;
const TDO: usize = 2;
const MODE_SELECT: usize = 3;
/// What the wait commands watch, and the returned clock of adaptive clocking.
const GPIOL1: usize = 5;
const GPIOL3: usize = 7;

/// In front of an unknown command that is sent back, `AN_108` section 3.1.
const BAD_COMMAND: u8 = 0xFA;

/// FT2232H datasheet, table 4.3, t4: data moves 1 to 7.15 ns after the clock edge.
const DATA_DELAY: Ns = 4;
/// A command that sets pins. Measured on an FT2232H by the author of pyftdi (`Ftdi.mpsse_bit_delay`).
const SET_TIME: Ns = 500;
/// A command that looks at pins: they have settled by then. Not verified.
const LOOK_TIME: Ns = 50;
/// The clock of the shifter before it is divided, with and without "divide by 5".
const CLOCK_HZ: [u32; 2] = [60_000_000, 12_000_000];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// At a byte boundary, waiting for data from the computer or for room to put data for it.
    Stalled,
    /// Data for this bit goes out, then the clock edge named here follows.
    Data {
        leading: bool,
    },
    Leading,
    Trailing,
    /// Third phase: the clock is back at rest and the data stays.
    Hold,
    /// Eight bits as one byte end now.
    Byte,
    /// The board has that byte.
    Answer,
}

#[derive(Debug, Clone, Copy)]
struct Shift {
    op: u8,
    /// Bits not yet shifted.
    left: u32,
    /// Of these, the ones in the present byte.
    unit: u8,
    output: u8,
    input: u8,
    step: Step,
    /// Stop as soon as GPIOL1 has this level.
    until: Option<bool>,
}

#[derive(Debug, Clone, Copy)]
enum Work {
    /// Ready for the next command.
    Idle,
    /// Pins settle after a command.
    Pause,
    /// Read the low (0) or high (8) pads into the buffer.
    Look(u8),
    /// Wait for GPIOL1, and `clocking` meanwhile.
    Wait {
        level: bool,
        clock: bool,
        clocking: bool,
        checked: bool,
    },
    Shift(Shift),
}

pub(super) struct Mpsse {
    token: u32,
    /// Has the commands of the H series, and the open-drain outputs of the FT232H.
    drive_zero: bool,
    slow: bool,
    divisor: u16,
    three_phase: bool,
    adaptive: bool,
    loopback: bool,
    work: Work,
    /// Half periods are counted from here.
    pace: Clock,
    tick: u64,
    /// Stands still until the returned clock follows.
    awaits_return: bool,
}

/// Bytes of a command without the data that follows a "bytes" shift. `None` for commands that do not exist.
fn length(op: u8, drive_zero: bool) -> Option<usize> {
    Some(match op {
        // shifting: length in bytes or bits, then data
        0x10..=0x3F if op & BITS == 0 => 3,
        0x10..=0x3F => 2 + usize::from(op & WRITE != 0),
        0x4A | 0x4B | 0x6A | 0x6B | 0x6E | 0x6F | 0x80 | 0x82 | 0x86 | 0x8F | 0x9C | 0x9D => 3,
        0x9E if drive_zero => 3,
        0x8E => 2,
        0x81 | 0x83 | 0x84 | 0x85 | 0x87..=0x8D | 0x94..=0x97 => 1,
        _ => return None,
    })
}

impl Mpsse {
    pub fn new(token: u32, drive_zero: bool) -> Self {
        // Divide by 5 is on at first, so that software for the older FT2232D gets the clock it expects: AN_108, 3.8.2 and
        // 6.2. That it is on at first is not said in so many words; programs for the H series always choose.
        Self {
            token,
            drive_zero,
            slow: true,
            divisor: 0,
            three_phase: false,
            adaptive: false,
            loopback: false,
            work: Work::Idle,
            pace: Clock { start: 0, rising: true, hertz: CLOCK_HZ[1], divider: 2 },
            tick: 0,
            awaits_return: false,
        }
    }

    /// TCK = 60 MHz / ((1 + divisor) * 2), or 12 MHz with "divide by 5".
    fn set_pace(&mut self, start: Ns) {
        let hertz = CLOCK_HZ[usize::from(self.slow)];
        self.pace = Clock { start, rising: true, hertz, divider: (u32::from(self.divisor) + 1) * 2 };
        self.tick = 0;
    }
    pub fn hz(&self) -> f64 {
        let hertz = f64::from(CLOCK_HZ[usize::from(self.slow)]) / f64::from((u32::from(self.divisor) + 1) * 2);
        if self.three_phase { hertz * 2.0 / 3.0 } else { hertz }
    }
    pub fn awaits_answer(&self) -> bool {
        matches!(self.work, Work::Shift(Shift { step: Step::Answer, .. }))
    }
    pub fn is_busy(&self) -> bool {
        !matches!(self.work, Work::Idle)
    }
    /// The timer comes back `halves` half periods after the last tick.
    fn wait_ticks(&mut self, ctx: &mut Ctx, halves: u64) {
        self.tick += halves;
        let at = self.pace.edge(self.tick);
        ctx.after(at.saturating_sub(ctx.now()), self.token);
    }

    /// Goes on with the commands until one takes time.
    pub fn run(&mut self, ctx: &mut Ctx, pads: &mut Pads, fifo: &mut Fifo) {
        loop {
            let going = match self.work {
                Work::Idle => self.next_command(ctx, pads, fifo),
                Work::Shift(shift) if shift.step == Step::Stalled => {
                    self.set_pace(ctx.now());
                    self.next_unit(ctx, pads, fifo, shift)
                }
                _ => false,
            };
            if !going {
                return;
            }
        }
    }

    /// False when it takes time, or when the next command is not complete yet.
    fn next_command(&mut self, ctx: &mut Ctx, pads: &mut Pads, fifo: &mut Fifo) -> bool {
        let Some(&op) = fifo.to_chip.front() else { return false };
        let Some(length) = length(op, self.drive_zero) else {
            // section 3.1: only an unknown command with bit 7 set is answered; what the others do is not said
            if op & 0x80 == 0 {
                fifo.to_chip.pop_front();
                return true;
            }
            if fifo.room() < 2 {
                return false;
            }
            fifo.to_chip.pop_front();
            return fifo.push(BAD_COMMAND) && fifo.push(op);
        };
        if fifo.to_chip.len() < length || (matches!(op, 0x81 | 0x83) && fifo.room() == 0) {
            return false;
        }
        let mut command = [0; 3];
        for (place, byte) in command.iter_mut().zip(fifo.to_chip.drain(..length)) {
            *place = byte;
        }
        let [_, first, second] = command;
        let count = u32::from(u16::from_le_bytes([first, second])) + 1;
        match op {
            0x80 | 0x82 => {
                let place = if op == 0x80 { 0 } else { 8 };
                let keep = 0xFF00_u16.rotate_left(place);
                pads.out = pads.out & keep | u16::from(first) << place;
                pads.dir = pads.dir & keep | u16::from(second) << place;
                pads.apply(ctx);
                self.pause(ctx, Work::Pause, SET_TIME);
                return false;
            }
            0x81 | 0x83 => {
                self.pause(ctx, Work::Look(if op == 0x81 { 0 } else { 8 }), LOOK_TIME);
                return false;
            }
            0x84 | 0x85 => self.loopback = op == 0x84,
            0x86 => self.divisor = u16::from_le_bytes([first, second]),
            0x87 => fifo.flush = true,
            0x8A | 0x8B => self.slow = op == 0x8B,
            0x8C | 0x8D => self.three_phase = op == 0x8C,
            0x96 | 0x97 => self.adaptive = op == 0x96,
            0x9E => pads.open = u16::from_le_bytes([first, second]),
            0x88 | 0x89 | 0x94 | 0x95 => {
                let work = Work::Wait { level: op & 1 == 0, clock: op >= 0x94, clocking: false, checked: false };
                self.pause(ctx, work, LOOK_TIME);
                return false;
            }
            _ => {
                let bits = match op {
                    0x8E => u32::from(first & 7) + 1,
                    0x8F | 0x9C | 0x9D => count * 8,
                    _ if op & BITS != 0 => u32::from(first & 7) + 1,
                    _ => count * 8,
                };
                let until = matches!(op, 0x9C | 0x9D).then_some(op == 0x9C);
                let op = if op & 0x80 == 0 { op } else { 0 };
                let mut shift = Shift { op, left: bits, unit: 0, output: second, input: 0, step: Step::Stalled, until };
                if op & TMS != 0 {
                    // bit 7 of the data goes to TDI and stays there
                    pads.set(TDI, second & 0x80 != 0);
                    pads.apply(ctx);
                    shift.left = shift.left.min(7);
                }
                self.set_pace(ctx.now());
                return self.next_unit(ctx, pads, fifo, shift);
            }
        }
        true
    }

    fn pause(&mut self, ctx: &mut Ctx, work: Work, time: Ns) {
        self.work = work;
        ctx.after(time, self.token);
    }

    pub fn on_timer(&mut self, ctx: &mut Ctx, pads: &mut Pads, fifo: &mut Fifo) {
        match self.work {
            Work::Idle => {}
            Work::Pause => self.work = Work::Idle,
            Work::Look(place) => {
                fifo.push((pads.read(ctx) >> place) as u8);
                self.work = Work::Idle;
            }
            Work::Wait { level, clock, .. } => {
                self.work = Work::Wait { level, clock, clocking: false, checked: true };
                self.watch(ctx, pads);
            }
            Work::Shift(shift) => {
                if self.step(ctx, pads, fifo, shift) {
                    self.run(ctx, pads, fifo);
                }
                return;
            }
        }
        self.run(ctx, pads, fifo);
    }

    /// A pad of the data bus moved.
    pub fn on_level(&mut self, ctx: &mut Ctx, pads: &mut Pads, fifo: &mut Fifo, bit: usize) {
        match self.work {
            Work::Wait { checked: true, .. } if bit == GPIOL1 => {
                self.watch(ctx, pads);
                self.run(ctx, pads, fifo);
            }
            Work::Shift(shift) if bit == GPIOL3 && self.awaits_return => {
                self.set_pace(ctx.now());
                if self.step(ctx, pads, fifo, shift) {
                    self.run(ctx, pads, fifo);
                }
            }
            _ => {}
        }
    }

    /// Wait commands: done, or start the clock if there is one.
    fn watch(&mut self, ctx: &mut Ctx, pads: &mut Pads) {
        let Work::Wait { level, clock, clocking, .. } = self.work else { return };
        if pads.level(ctx, GPIOL1) == level {
            self.stop_clock(ctx, pads);
            self.work = Work::Idle;
        } else if clock && !clocking {
            self.work = Work::Wait { level, clock, clocking: true, checked: true };
            if let Some(pin) = pads.pin(TCK).filter(|_| pads.is_output(TCK)) {
                self.set_pace(ctx.now());
                // Half the rate of a shift: with the shift clock at 30 MHz a real FT2232H put 15 MHz on the pin
                // (measured on one board, the Icey, with 0x95). Other speeds and 0x94 are not verified.
                let divider = self.pace.divider * 2;
                let rising = pads.out >> TCK & 1 == 0;
                ctx.send_clock(pin, Clock { start: self.pace.edge(2), rising, divider, ..self.pace });
                pads.forget(TCK);
            }
        }
    }
    fn stop_clock(&mut self, ctx: &mut Ctx, pads: &mut Pads) {
        if matches!(self.work, Work::Wait { clocking: true, .. }) {
            pads.apply(ctx);
        }
    }
    /// The channel leaves this mode.
    pub fn abort(&mut self, ctx: &mut Ctx, pads: &mut Pads) {
        ctx.cancel(self.token);
        self.stop_clock(ctx, pads);
        self.work = Work::Idle;
    }

    // ---- shifting ------------------------------------------------------------------------------------------
    /// Starts on the next byte, or on what is left of the last one. True when the command is done.
    fn next_unit(&mut self, ctx: &mut Ctx, pads: &mut Pads, fifo: &mut Fifo, mut shift: Shift) -> bool {
        shift.unit = shift.left.min(8) as u8;
        shift.input = 0;
        if shift.until.is_some_and(|level| pads.level(ctx, GPIOL1) == level) || shift.left == 0 {
            pads.apply(ctx);
            self.work = Work::Idle;
            return true;
        }
        let streams = shift.op & WRITE != 0 && shift.op & BITS == 0;
        shift.step = Step::Stalled;
        if (shift.op & READ != 0 && fifo.room() == 0) || (streams && fifo.to_chip.is_empty()) {
            pads.apply(ctx);
            self.work = Work::Shift(shift);
            return false;
        }
        if streams {
            shift.output = fifo.to_chip.pop_front().unwrap_or_default();
        }
        if shift.unit == 8 && shift.op & BITS == 0 && self.spi_mode(pads, &shift).is_some() {
            shift.step = Step::Byte;
            self.wait_ticks(ctx, 16);
            self.work = Work::Shift(shift);
            return false;
        }
        self.next_bit(ctx, pads, shift);
        false
    }

    /// The SPI mode of a shift that a chip cannot tell from a byte of an SPI master.
    fn spi_mode(&self, pads: &Pads, shift: &Shift) -> Option<u8> {
        let plain = !self.three_phase && !self.adaptive && !self.loopback && shift.until.is_none();
        let wired = pads.pin(TCK).is_some() && pads.is_output(TCK) && (shift.op & WRITE == 0 || pads.is_output(TDI));
        if !plain || !wired {
            return None;
        }
        let rests_high = pads.out >> TCK & 1 == 1;
        // data that moves with the first edge of the clock is taken at the second: CPHA = 1
        let late = shift.op & WRITE != 0 && (shift.op & WRITE_FALLING != 0) == rests_high;
        let read_at_first = (shift.op & READ_FALLING != 0) == rests_high;
        let readable = shift.op & READ == 0 || !late || !read_at_first;
        readable.then_some(u8::from(rests_high) << 1 | u8::from(late))
    }

    fn bit_out(shift: &Shift, pads: &Pads) -> (usize, bool) {
        if shift.op & TMS != 0 {
            (MODE_SELECT, shift.output & 1 != 0)
        } else if shift.op & WRITE == 0 {
            (TDI, pads.out >> TDI & 1 == 1)
        } else if shift.op & LSB_FIRST != 0 {
            (TDI, shift.output & 1 != 0)
        } else {
            (TDI, shift.output & 0x80 != 0)
        }
    }

    /// The clock is at rest and the bit before is over.
    fn next_bit(&mut self, ctx: &mut Ctx, pads: &mut Pads, mut shift: Shift) {
        let rests_high = pads.out >> TCK & 1 == 1;
        let with_second = (shift.op & WRITE_FALLING != 0) != rests_high;
        let (pad, high) = Self::bit_out(&shift, pads);
        // With three phases the data is there for the whole clock pulse, whatever edge the command names.
        if (with_second || self.three_phase) && (pads.out >> pad & 1 == 1) != high {
            shift.step = Step::Data { leading: true };
            ctx.after(DATA_DELAY, self.token);
        } else {
            shift.step = Step::Leading;
            self.wait_ticks(ctx, 1);
        }
        self.work = Work::Shift(shift);
    }

    /// One moment of a shift. True when the command is done.
    fn step(&mut self, ctx: &mut Ctx, pads: &mut Pads, fifo: &mut Fifo, mut shift: Shift) -> bool {
        let clock = pads.out >> TCK & 1 == 1;
        if self.adaptive && matches!(shift.step, Step::Leading | Step::Trailing) && pads.level(ctx, GPIOL3) != clock {
            self.awaits_return = true;
            return false;
        }
        self.awaits_return = false;
        match shift.step {
            Step::Data { leading } => {
                let (pad, high) = Self::bit_out(&shift, pads);
                pads.drive(ctx, pad, high);
                shift.step = if leading { Step::Leading } else { Step::Trailing };
                self.wait_ticks(ctx, 1);
            }
            Step::Leading => {
                // this edge falls when the clock rests high
                self.sample(ctx, pads, &mut shift, clock);
                pads.drive(ctx, TCK, !clock);
                let (pad, high) = Self::bit_out(&shift, pads);
                let with_first = !self.three_phase && (shift.op & WRITE_FALLING != 0) == clock;
                if with_first && (pads.out >> pad & 1 == 1) != high {
                    shift.step = Step::Data { leading: false };
                    ctx.after(DATA_DELAY, self.token);
                } else {
                    shift.step = Step::Trailing;
                    self.wait_ticks(ctx, 1);
                }
            }
            Step::Trailing => {
                self.sample(ctx, pads, &mut shift, clock);
                pads.drive(ctx, TCK, !clock);
                if self.three_phase {
                    shift.step = Step::Hold;
                    self.wait_ticks(ctx, 1);
                } else {
                    return self.bit_done(ctx, pads, fifo, shift);
                }
            }
            Step::Hold => return self.bit_done(ctx, pads, fifo, shift),
            Step::Byte => {
                let Some(mode) = self.spi_mode(pads, &shift) else { return true };
                let reversed = |byte: u8| if shift.op & LSB_FIRST != 0 { byte.reverse_bits() } else { byte };
                let steady = if pads.level(ctx, TDI) { 0xFF } else { 0x00 };
                let value = if shift.op & WRITE != 0 { reversed(shift.output) } else { steady };
                let wires: [Option<PinId>; 3] = [TCK, TDI, TDO].map(|pad| pads.pin(pad));
                ctx.send_spi(wires, value, self.pace.hz() as u32, mode);
                shift.step = Step::Answer;
            }
            Step::Stalled | Step::Answer => return false,
        }
        self.work = Work::Shift(shift);
        false
    }

    fn sample(&self, ctx: &Ctx, pads: &Pads, shift: &mut Shift, falling: bool) {
        if shift.op & READ == 0 || (shift.op & READ_FALLING != 0) != falling {
            return;
        }
        let high = if self.loopback { pads.out >> TDI & 1 == 1 } else { pads.level(ctx, TDO) };
        shift.input = match shift.op & LSB_FIRST {
            0 => shift.input << 1 | u8::from(high),
            _ => shift.input >> 1 | u8::from(high) << 7,
        };
    }

    fn bit_done(&mut self, ctx: &mut Ctx, pads: &mut Pads, fifo: &mut Fifo, mut shift: Shift) -> bool {
        shift.output = if shift.op & LSB_FIRST != 0 { shift.output >> 1 } else { shift.output << 1 };
        shift.unit -= 1;
        shift.left -= 1;
        if shift.unit > 0 && shift.until.is_none_or(|level| pads.level(ctx, GPIOL1) != level) {
            self.next_bit(ctx, pads, shift);
            return false;
        }
        if shift.op & READ != 0 {
            fifo.push(shift.input);
        }
        self.next_unit(ctx, pads, fifo, shift)
    }

    /// The byte that came back during `ctx.send_spi`.
    pub fn on_spi(&mut self, ctx: &mut Ctx, pads: &mut Pads, fifo: &mut Fifo, answer: u8) {
        let Work::Shift(mut shift) = self.work else { return };
        if shift.step != Step::Answer {
            return;
        }
        let lsb_first = shift.op & LSB_FIRST != 0;
        if shift.op & READ != 0 {
            fifo.push(if lsb_first { answer.reverse_bits() } else { answer });
        }
        if shift.op & WRITE != 0 {
            // the last bit stays on the wire, where it shows once the shifting stops
            pads.set(TDI, shift.output & if lsb_first { 0x80 } else { 0x01 } != 0);
        }
        shift.left -= 8;
        if self.next_unit(ctx, pads, fifo, shift) {
            self.run(ctx, pads, fifo);
        }
    }
}
