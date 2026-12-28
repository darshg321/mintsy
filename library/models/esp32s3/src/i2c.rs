//! I2C0 and I2C1 as bus masters (TRM chapter 27). Owner: espio.
//!
//! The controller works off a list of up to eight commands: START, write and read some bytes from or to its FIFOs, STOP, or
//! END, which pauses with SCL low until the firmware has filled the list again. Each byte is one event, at the moment its
//! acknowledge bit is over. A wire that does not follow gives what the silicon gives: SCL stuck low ends in a time-out, SDA
//! stuck low in a lost arbitration as soon as a one is sent.
use crate::clock::{RC_FAST_HZ, TICK_HZ, Ticks, XTAL, ticks_of};
use crate::events::{NEVER, slot};
use crate::gpio::{Drive, signal};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::{Soc, Unit};
use board::{I2cResult, Kind, Level, PinId, Severity};

// I2C_CTR_REG
const SDA_FORCE_OUT: u32 = 1;
const SCL_FORCE_OUT: u32 = 1 << 1;
const RX_FULL_ACK_LEVEL: u32 = 1 << 3;
const MS_MODE: u32 = 1 << 4;
const TRANS_START: u32 = 1 << 5;
const TX_LSB_FIRST: u32 = 1 << 6;
const RX_LSB_FIRST: u32 = 1 << 7;
const ARBITRATION_EN: u32 = 1 << 9;
const FSM_RST: u32 = 1 << 10;
const CONF_UPGATE: u32 = 1 << 11;

// Interrupts
const RXFIFO_WM: u32 = 1;
const TXFIFO_WM: u32 = 1 << 1;
const RXFIFO_OVF: u32 = 1 << 2;
const END_DETECT: u32 = 1 << 3;
const BYTE_TRANS_DONE: u32 = 1 << 4;
const ARBITRATION_LOST: u32 = 1 << 5;
const MST_TXFIFO_UDF: u32 = 1 << 6;
const TRANS_COMPLETE: u32 = 1 << 7;
const TIME_OUT: u32 = 1 << 8;
const TRANS_START_INT: u32 = 1 << 9;
const NACK: u32 = 1 << 10;
const TXFIFO_OVF: u32 = 1 << 11;
const RXFIFO_UDF: u32 = 1 << 12;
const SCL_ST_TO: u32 = 1 << 13;
const DET_START: u32 = 1 << 15;
const ALL: u32 = 0x3_FFFF;

// I2C_FIFO_CONF_REG
const RX_FIFO_RST: u32 = 1 << 12;
const TX_FIFO_RST: u32 = 1 << 13;
const FIFO_PRT_EN: u32 = 1 << 14;

// I2C_COMDn_REG
const ACK_EN: u32 = 1 << 8;
const ACK_EXP: u32 = 1 << 9;
const ACK_VAL: u32 = 1 << 10;
const DONE: u32 = 1 << 31;

const FIFO: u8 = 32;

/// What the bus is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Idle,
    Start,
    Send,
    Receive,
    Stop,
    /// SCL does not rise.
    Stuck,
    /// Clock pulses to free the bus: half periods left.
    Pulses(u32),
}

/// Registers by their offset: only the ones without a rule of their own are kept in `regs`.
#[derive(Debug, Clone)]
pub(crate) struct I2c {
    regs: [u32; 0x88 / 4],
    commands: [u32; 8],
    raw: u32,
    ena: u32,
    tx: Fifo,
    rx: Fifo,
    step: Step,
    /// Index of the command in progress, and bytes of it that are done.
    command: usize,
    moved: u32,
    /// Between START and STOP, also while an END keeps SCL low.
    active: bool,
    /// The next byte is the one after a START.
    addressing: bool,
    /// The target has stopped listening or never answered.
    refused: bool,
    arbitration_lost: bool,
    /// Last acknowledge bit.
    response: bool,
}

#[derive(Debug, Clone, Default)]
struct Fifo {
    data: [u8; FIFO as usize],
    read: u8,
    write: u8,
    count: u8,
}

impl Fifo {
    fn push(&mut self, value: u8) -> bool {
        self.data[usize::from(self.write)] = value;
        self.write = (self.write + 1) % FIFO;
        let fits = self.count < FIFO;
        self.count = (self.count + 1).min(FIFO);
        fits
    }
    /// The next byte, and whether there was one. An empty FIFO repeats old data.
    fn pop(&mut self) -> (u8, bool) {
        let value = self.data[usize::from(self.read)];
        let some = self.count > 0;
        if some {
            self.read = (self.read + 1) % FIFO;
            self.count -= 1;
        }
        (value, some)
    }
    fn clear(&mut self) {
        (self.read, self.write, self.count) = (0, 0, 0);
    }
}

impl Default for I2c {
    fn default() -> Self {
        let mut regs = [0; 0x88 / 4];
        for (offset, value) in [(0x04, 0x20B), (0x0C, 0x10), (0x18, 0x408B), (0x40, 8), (0x44, 8), (0x48, 8), (0x4C, 8)] {
            regs[offset / 4] = value;
        }
        for (offset, value) in [(0x50, 0x300), (0x54, 0x20_0000), (0x78, 0x10), (0x7C, 0x10)] {
            regs[offset / 4] = value;
        }
        Self {
            regs,
            commands: [0; 8],
            raw: TXFIFO_WM,
            ena: 0,
            tx: Fifo::default(),
            rx: Fifo::default(),
            step: Step::Idle,
            command: 0,
            moved: 0,
            active: false,
            addressing: false,
            refused: false,
            arbitration_lost: false,
            response: false,
        }
    }
}

impl I2c {
    fn reg(&self, offset: usize) -> u32 {
        self.regs[offset / 4]
    }
    fn control(&self) -> u32 {
        self.reg(0x04)
    }
    /// Duration of cycles of `I2C_SCLK` (TRM 27.4.1).
    fn cycles(&self, count: u64) -> Ticks {
        let conf = u64::from(self.reg(0x54));
        let (whole, a, b) = ((conf & 0xFF) + 1, conf >> 8 & 0x3F, (conf >> 14 & 0x3F).max(1));
        let clocks = count * (whole * b + a);
        if conf >> 20 & 1 == 0 { (clocks * XTAL).div_ceil(b) } else { ticks_of(clocks.div_ceil(b), RC_FAST_HZ) }
    }
    fn field(&self, offset: usize) -> u64 {
        u64::from(self.reg(offset) & 0x1FF) + 1
    }
    /// `I2C_SCLK` cycles per period of SCL (TRM 27.4.7).
    fn period(&self) -> u64 {
        self.field(0x00) + self.field(0x38) + u64::from(self.reg(0x38) >> 9 & 0x7F) + 1
    }
    /// Watermark interrupts last as long as their reason.
    fn watermarks(&mut self) {
        let conf = self.reg(0x18);
        if conf & FIFO_PRT_EN != 0 {
            let on = |bit: u32, set: bool| if set { bit } else { 0 };
            self.raw |= on(RXFIFO_WM, u32::from(self.rx.count) > conf & 31);
            self.raw |= on(TXFIFO_WM, u32::from(self.tx.count) < conf >> 5 & 31);
        }
    }
    fn status(&self) -> u32 {
        // the two state machines, as far as they can be told apart from outside (TRM register 27.19)
        let (main, scl) = match self.step {
            Step::Idle if self.active => (0, 3),
            Step::Idle | Step::Pulses(_) => (0, 0),
            Step::Start | Step::Stuck => (0, 1),
            Step::Send => (if self.addressing { 1 } else { 4 }, 5),
            Step::Receive => (3, 5),
            Step::Stop => (0, 6),
        };
        let on = |bit: u32, set: bool| if set { 1 << bit } else { 0 };
        on(0, self.response)
            | on(3, self.arbitration_lost)
            | on(4, self.active)
            | u32::from(self.rx.count) << 8
            | 3 << 14
            | u32::from(self.tx.count) << 18
            | main << 24
            | scl << 28
    }
}

impl Soc {
    fn i2c_pads(&self, n: usize) -> [Option<PinId>; 2] {
        [signal::I2C_SCL, signal::I2C_SDA].map(|s| self.gpio.output_pad(s + n * 2))
    }

    pub(crate) fn i2c_reset(&mut self, mem: &mut Memory, n: usize) {
        self.i2c_drop(n);
        self.i2c[n] = I2c::default();
        self.i2c_lines(mem, n);
        self.i2c_schedule(n, NEVER);
        self.pump(mem);
    }

    /// Give up the transfer without a STOP. The targets see the bus fall idle at the next START.
    fn i2c_drop(&mut self, n: usize) {
        if std::mem::take(&mut self.i2c[n].active) {
            let [scl, _] = self.i2c_pads(n);
            self.fabric.i2c_stop(scl);
        }
        self.i2c[n].step = Step::Idle;
        self.i2c[n].addressing = false;
    }

    /// Resting levels: high while the outputs are forced on, else released (TRM 27.4.6). The pads are open drain in the
    /// first case.
    fn i2c_lines(&mut self, mem: &mut Memory, n: usize) {
        let (control, conf) = (self.i2c[n].control(), self.i2c[n].reg(0x80));
        let master = control & MS_MODE != 0;
        for (line, forced, low) in [
            (signal::I2C_SCL, control & SCL_FORCE_OUT != 0, conf & 1 << 6 != 0),
            (signal::I2C_SDA, control & SDA_FORCE_OUT != 0, conf & 1 << 7 != 0),
        ] {
            let drive = (master && forced).then_some(if low { Drive::Low } else { Drive::High });
            self.gpio_drive(mem, line + n * 2, drive);
        }
    }

    fn i2c_schedule(&mut self, n: usize, at: Ticks) {
        self.events.set(slot::I2C + n, at);
        self.i2c_interrupt(n);
    }
    fn i2c_interrupt(&mut self, n: usize) {
        let on = self.i2c[n].raw & self.i2c[n].ena != 0;
        self.set_source(source::I2C + n, on);
    }
    fn i2c_begin(&mut self, n: usize, step: Step, cycles: u64) {
        self.i2c[n].step = step;
        let at = self.now + self.i2c[n].cycles(cycles);
        self.i2c_schedule(n, at);
    }

    /// Start the command in `command`, or its next byte.
    fn i2c_next(&mut self, n: usize) {
        let i = &mut self.i2c[n];
        let Some(command) = i.commands.get(i.command).copied() else {
            i.step = Step::Idle; // the list ran out without STOP or END
            return self.i2c_schedule(n, NEVER);
        };
        let left = (command & 0xFF).saturating_sub(i.moved);
        match command >> 11 & 7 {
            6 => {
                let [scl, _] = self.i2c_pads(n);
                let low = scl.is_some_and(|pin| self.fabric.level(pin) != Level::High);
                let i = &self.i2c[n];
                let hold = i.field(0x40) + if i.active { i.field(0x44) } else { 0 };
                if low {
                    self.i2c_stuck(n);
                } else {
                    self.i2c_begin(n, Step::Start, hold);
                }
            }
            1 if left > 0 => {
                let cycles = i.period() * 9;
                self.i2c_begin(n, Step::Send, cycles);
            }
            3 if left > 0 => {
                let cycles = i.period() * 9;
                self.i2c_begin(n, Step::Receive, cycles);
            }
            2 => {
                let cycles = i.field(0x4C) + i.field(0x48);
                self.i2c_begin(n, Step::Stop, cycles);
            }
            4 => {
                i.commands[i.command] |= DONE;
                i.raw |= END_DETECT;
                i.step = Step::Idle;
                self.i2c_schedule(n, NEVER);
            }
            _ => self.i2c_done(n),
        }
    }
    fn i2c_done(&mut self, n: usize) {
        let i = &mut self.i2c[n];
        i.commands[i.command] |= DONE;
        i.command += 1;
        i.moved = 0;
        self.i2c_next(n);
    }

    /// The clock line does not rise. Whichever time-out is shorter ends it (TRM 27.4.8).
    fn i2c_stuck(&mut self, n: usize) {
        let i = &self.i2c[n];
        let (limit, state) = (i.reg(0x0C), 1_u64 << (i.reg(0x78) & 0x1F).min(23));
        let wait = if limit >> 5 & 1 != 0 { state.min(1 << (limit & 0x1F)) } else { state };
        self.i2c_begin(n, Step::Stuck, wait);
        let pads = self.i2c_pads(n);
        self.fabric.i2c_start(pads[0], pads[1], 0, false); // says what is wrong with the wires
    }

    /// The outputs drive high instead of letting go, a mistake that hides the answers of the targets.
    fn i2c_push_pull(&mut self, n: usize) -> bool {
        let control = self.i2c[n].control();
        let wrong = control & SDA_FORCE_OUT != 0 && !self.gpio.is_open_drain(signal::I2C_SDA + n * 2);
        if wrong {
            let (chip, name) = (self.name.clone(), format!("I2C{n}"));
            self.fabric.report(Severity::Error, Kind::Conflict, &[&chip, &name], || {
                format!("the {name} data pin of {chip} drives the wire high instead of letting go, so no chip can answer")
            });
        }
        wrong
    }

    /// The step in progress reached its end.
    pub(crate) fn i2c_event(&mut self, mem: &mut Memory, n: usize) {
        self.fabric.advance_to(self.ns());
        match self.i2c[n].step {
            Step::Idle => {}
            Step::Start => {
                let i = &mut self.i2c[n];
                (i.active, i.addressing, i.refused) = (true, true, false);
                i.raw |= DET_START;
                self.i2c_done(n);
            }
            Step::Send => self.i2c_sent(n),
            Step::Receive => self.i2c_received(n),
            Step::Stop => {
                let [scl, _] = self.i2c_pads(n);
                self.fabric.i2c_stop(scl);
                let i = &mut self.i2c[n];
                i.active = false;
                i.step = Step::Idle;
                i.raw |= TRANS_COMPLETE;
                if let Some(command) = i.commands.get_mut(i.command) {
                    *command |= DONE;
                }
                self.i2c_schedule(n, NEVER);
            }
            Step::Stuck => {
                let i = &mut self.i2c[n];
                i.raw |= if i.reg(0x0C) >> 5 & 1 != 0 { TIME_OUT } else { SCL_ST_TO };
                i.step = Step::Idle;
                self.i2c_schedule(n, NEVER);
            }
            Step::Pulses(left) => {
                let level = if left.is_multiple_of(2) { Drive::High } else { Drive::Low };
                self.gpio_drive(mem, signal::I2C_SCL + n * 2, Some(level));
                if left > 0 {
                    let half = self.i2c[n].period() / 2;
                    self.i2c_begin(n, Step::Pulses(left - 1), half);
                } else {
                    self.i2c[n].regs[0x80 / 4] &= !1;
                    self.i2c[n].step = Step::Idle;
                    self.i2c_lines(mem, n);
                    self.i2c_schedule(n, NEVER);
                }
            }
        }
        self.pump(mem);
    }

    /// A byte from the TX FIFO has gone out, with its acknowledge bit.
    fn i2c_sent(&mut self, n: usize) {
        let [scl, sda] = self.i2c_pads(n);
        let i = &mut self.i2c[n];
        let (mut value, some) = i.tx.pop();
        if !some {
            i.raw |= MST_TXFIFO_UDF;
        }
        if i.control() & TX_LSB_FIRST != 0 {
            value = value.reverse_bits();
        }
        let addressing = std::mem::take(&mut i.addressing);
        let arbitrates = i.control() & ARBITRATION_EN != 0;
        let low = sda.is_some_and(|pin| self.fabric.level(pin) != Level::High);
        let deaf = self.gpio.input_pad(signal::I2C_SDA + n * 2).is_none();
        if addressing {
            let i = &self.i2c[n];
            self.fabric.i2c_rate(scl, (TICK_HZ / i.cycles(i.period()).max(1)) as u32);
        }
        let mut acknowledged = if addressing {
            self.fabric.i2c_start(scl, sda, value >> 1, value & 1 != 0) == I2cResult::Ack
        } else {
            self.fabric.i2c_write(scl, value)
        };
        if low && !deaf {
            if value != 0 && arbitrates {
                return self.i2c_lost(n);
            }
            acknowledged = true; // a wire that is always low looks like an acknowledge
        } else if deaf || acknowledged && addressing && self.i2c_push_pull(n) {
            acknowledged = false;
        }
        let i = &mut self.i2c[n];
        i.moved += 1;
        i.response = !acknowledged;
        i.refused |= !acknowledged;
        i.raw |= BYTE_TRANS_DONE;
        i.watermarks();
        let command = i.commands[i.command.min(7)];
        if command & ACK_EN != 0 && acknowledged == (command & ACK_EXP != 0) {
            // the controller ends the transfer by itself (TRM 27.4.9)
            i.raw |= NACK;
            i.command = 8;
            let cycles = i.field(0x4C) + i.field(0x48);
            self.i2c_begin(n, Step::Stop, cycles);
        } else {
            self.i2c_next(n);
        }
    }

    fn i2c_lost(&mut self, n: usize) {
        let i = &mut self.i2c[n];
        i.raw |= ARBITRATION_LOST;
        i.arbitration_lost = true;
        self.i2c_drop(n);
        self.i2c_schedule(n, NEVER);
    }

    fn i2c_received(&mut self, n: usize) {
        let [scl, _] = self.i2c_pads(n);
        let input = signal::I2C_SDA + n * 2;
        let resting = if self.gpio.input(input) { 0xFF } else { 0 };
        let heard = !self.i2c[n].refused && self.gpio.input_pad(input).is_some();
        let mut value = if heard { self.fabric.i2c_read(scl) } else { resting };
        let i = &mut self.i2c[n];
        if i.control() & RX_LSB_FIRST != 0 {
            value = value.reverse_bits();
        }
        i.moved += 1;
        if !i.rx.push(value) {
            i.raw |= RXFIFO_OVF;
        }
        let command = i.commands[i.command.min(7)];
        i.response = if i.rx.count == FIFO { i.control() & RX_FULL_ACK_LEVEL != 0 } else { command & ACK_VAL != 0 };
        i.raw |= BYTE_TRANS_DONE;
        i.watermarks();
        self.i2c_next(n);
    }

    pub(crate) fn i2c_read(&mut self, _mem: &mut Memory, n: usize, offset: u32) -> u32 {
        let i = &mut self.i2c[n];
        match offset {
            0x08 => i.status(),
            0x14 => {
                let [read, write] = [&i.rx, &i.tx].map(|f| u32::from(f.read) | u32::from(f.write) << 5);
                read | write << 10
            }
            0x1C => {
                let (value, some) = i.rx.pop();
                if !some {
                    i.raw |= RXFIFO_UDF;
                    self.i2c_interrupt(n);
                }
                u32::from(value)
            }
            0x20 => i.raw,
            0x28 => i.ena,
            0x2C => i.raw & i.ena,
            0x58..0x78 => i.commands[(offset - 0x58) as usize / 4],
            0xF8 => 0x2107_0201,
            0x100..0x180 => u32::from(i.tx.data[(offset - 0x100) as usize / 4]),
            0x180..0x200 => u32::from(i.rx.data[(offset - 0x180) as usize / 4]),
            _ => i.regs.get(offset as usize / 4).copied().unwrap_or(0),
        }
    }

    pub(crate) fn i2c_write(&mut self, mem: &mut Memory, n: usize, offset: u32, value: u32) {
        let i = &mut self.i2c[n];
        match offset {
            0x04 => {
                let changed = i.regs[1] ^ value;
                i.regs[1] = value & !(TRANS_START | FSM_RST | CONF_UPGATE);
                if changed & (MS_MODE | SCL_FORCE_OUT | SDA_FORCE_OUT) != 0 {
                    self.i2c_lines(mem, n);
                    self.pump(mem);
                }
                self.i2c_control(mem, n, value);
            }
            0x18 => {
                if value & RX_FIFO_RST != 0 {
                    i.rx.clear();
                }
                if value & TX_FIFO_RST != 0 {
                    i.tx.clear();
                }
                i.regs[0x18 / 4] = value;
                i.watermarks();
                self.i2c_interrupt(n);
            }
            0x1C => {
                if !i.tx.push(value as u8) {
                    i.raw |= TXFIFO_OVF;
                    self.i2c_interrupt(n);
                }
            }
            0x24 => {
                i.raw &= !value;
                i.watermarks();
                self.i2c_interrupt(n);
            }
            0x28 => {
                i.ena = value & ALL;
                self.i2c_interrupt(n);
            }
            0x58..0x78 => i.commands[(offset - 0x58) as usize / 4] = value & (DONE | 0x3FFF),
            0x08 | 0x14 | 0x20 | 0x2C => {}
            0x100..0x180 => i.tx.data[(offset - 0x100) as usize / 4] = value as u8,
            _ => {
                if let Some(register) = i.regs.get_mut(offset as usize / 4) {
                    *register = value;
                }
            }
        }
    }

    fn i2c_control(&mut self, mem: &mut Memory, n: usize, value: u32) {
        if value & FSM_RST != 0 {
            self.i2c_drop(n);
            self.i2c_schedule(n, NEVER);
        }
        if value & CONF_UPGATE != 0 {
            self.i2c_lines(mem, n);
            self.pump(mem);
            let i = &self.i2c[n];
            let pulses = i.reg(0x80);
            if pulses & 1 != 0 && i.step == Step::Idle && value & MS_MODE != 0 {
                let half = i.period() / 2;
                self.i2c_begin(n, Step::Pulses((pulses >> 1 & 31) * 2), half);
            }
            if value & MS_MODE == 0 && self.i2c[n].reg(0x10) != 0 {
                self.report_feature(Unit::I2c(n as u8), "slave mode");
            }
        }
        if value & (TRANS_START | MS_MODE) == TRANS_START | MS_MODE && matches!(self.i2c[n].step, Step::Idle) {
            let i = &mut self.i2c[n];
            i.raw |= TRANS_START_INT;
            i.arbitration_lost = false;
            (i.command, i.moved) = (0, 0);
            self.i2c_next(n);
        }
    }
}
