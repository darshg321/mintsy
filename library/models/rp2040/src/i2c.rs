//! The two I2C controllers, Synopsys DW_apb_i2c (4.3 of the datasheet), as bus masters. As a slave the chip hears nothing, which
//! is reported.
//!
//! The firmware puts commands into a FIFO: a byte to send, or the wish to read one, each with flags for START and STOP. Every
//! step is one event, at the moment its acknowledge bit is over.
use crate::gpio::function;
use crate::soc::{Soc, slot};
use crate::time::NEVER;
use board::{I2cResult, PinId};
use cortexm::Cycles;
use std::collections::VecDeque;

const DEPTH: usize = 16;

// IC_DATA_CMD
const READ: u32 = 1 << 8;
const STOP: u32 = 1 << 9;
const RESTART: u32 = 1 << 10;
// IC_CON
const MASTER: u32 = 1;
const SLAVE_DISABLE: u32 = 1 << 6;
const TX_EMPTY_CTRL: u32 = 1 << 8;
// interrupts
const RX_UNDER: u32 = 1;
const RX_OVER: u32 = 1 << 1;
const RX_FULL: u32 = 1 << 2;
const TX_OVER: u32 = 1 << 3;
const TX_EMPTY: u32 = 1 << 4;
const TX_ABRT: u32 = 1 << 6;
const ACTIVITY: u32 = 1 << 8;
const STOP_DET: u32 = 1 << 9;
const START_DET: u32 = 1 << 10;
const RESTART_DET: u32 = 1 << 12;
// IC_TX_ABRT_SOURCE
const ADDRESS_NACK: u32 = 1;
const DATA_NACK: u32 = 1 << 3;
const ARBITRATION: u32 = 1 << 12;

/// SDA of controller 0, SCL of 0, SDA of 1, SCL of 1 repeat every four pads (table 279).
const fn pads(i2c: usize, clock: bool) -> u64 {
    0x1111_1111 << (i2c * 2 + clock as usize) & ((1 << 30) - 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Idle,
    /// START and the address, for this command.
    Address(u32),
    Byte(u32),
    Stop,
    /// The bus is ours, SCL is held low, and there is nothing to do.
    Held,
}

#[derive(Debug)]
pub(crate) struct I2c {
    con: u32,
    target: u32,
    own: u32,
    /// SS_SCL_HCNT, SS_SCL_LCNT, FS_SCL_HCNT, FS_SCL_LCNT
    counts: [u32; 4],
    spike: u32,
    hold: [u32; 2],
    mask: u32,
    raised: u32,
    thresholds: [u32; 2],
    enabled: bool,
    abort: u32,
    dma: [u32; 3],
    tx: VecDeque<u32>,
    rx: VecDeque<u8>,
    step: Step,
    reading: bool,
}

impl I2c {
    /// Reset values from 4.3.17.
    pub fn new() -> Self {
        Self {
            con: 0x65,
            target: 0x55,
            own: 0x55,
            counts: [0x28, 0x2F, 6, 0xD],
            spike: 7,
            hold: [1, 0x64],
            mask: 0x8FF,
            raised: 0,
            thresholds: [0; 2],
            enabled: false,
            abort: 0,
            dma: [0; 3],
            tx: VecDeque::with_capacity(DEPTH),
            rx: VecDeque::with_capacity(DEPTH),
            step: Step::Idle,
            reading: false,
        }
    }
    /// clk_sys per bit (4.3.14.1).
    fn bit(&self) -> Cycles {
        let [high, low] =
            if (self.con >> 1) & 3 == 1 { [self.counts[0], self.counts[1]] } else { [self.counts[2], self.counts[3]] };
        Cycles::from(high + self.spike + 7 + low + 1)
    }
    fn raw(&self) -> u32 {
        let idle = matches!(self.step, Step::Idle | Step::Held);
        let empty = self.enabled && self.tx.len() <= self.thresholds[1] as usize && (self.con & TX_EMPTY_CTRL == 0 || idle);
        self.raised
            | if self.rx.len() > self.thresholds[0] as usize { RX_FULL } else { 0 }
            | if empty { TX_EMPTY } else { 0 }
            | if self.step != Step::Idle { ACTIVITY } else { 0 }
    }
    pub fn irq(&self) -> bool {
        self.raw() & self.mask != 0
    }
}

impl Soc {
    fn i2c_pins(&self, index: usize) -> [Option<PinId>; 2] {
        [true, false].map(|clock| self.gpio_pin(pads(index, clock) & self.gpio.selected(function::I2C)))
    }

    /// The next thing to do, if the bus waits for it.
    fn i2c_go(&mut self, index: usize) {
        let i2c = &mut self.i2c[index];
        if !i2c.enabled || !matches!(i2c.step, Step::Idle | Step::Held) || i2c.con & MASTER == 0 {
            return;
        }
        let Some(command) = i2c.tx.pop_front() else { return };
        let bit = i2c.bit();
        let starts = i2c.step == Step::Idle || command & RESTART != 0 || (command & READ != 0) != i2c.reading;
        // START and address with its acknowledge are ten bits, a byte is nine
        (i2c.step, i2c.reading) = (if starts { Step::Address(command) } else { Step::Byte(command) }, command & READ != 0);
        let at = self.now + if starts { 10 } else { 9 } * bit;
        self.set_due(slot::I2C + index, at);
    }

    pub(crate) fn i2c_event(&mut self, index: usize) {
        self.set_due(slot::I2C + index, NEVER);
        self.at_board();
        let [scl, sda] = self.i2c_pins(index);
        let bit = self.i2c[index].bit();
        let hz = (self.line.hz() / bit) as u32;
        let step = self.i2c[index].step;
        match step {
            Step::Idle | Step::Held => {}
            Step::Address(command) => {
                self.fabric.i2c_rate(scl, hz);
                let address = (self.i2c[index].target & 0x7F) as u8;
                if self.i2c[index].target & 0x380 != 0 || self.i2c[index].con & 0x10 != 0 {
                    self.complain("I2C address", "an I2C controller uses a 10-bit address, which is not simulated");
                }
                let answer = self.fabric.i2c_start(scl, sda, address, command & READ != 0);
                let i2c = &mut self.i2c[index];
                i2c.raised |= START_DET;
                match answer {
                    I2cResult::Ack => {
                        i2c.step = Step::Byte(command);
                        self.set_due(slot::I2C + index, self.now + 9 * bit);
                    }
                    I2cResult::Nack => self.i2c_abort(index, ADDRESS_NACK),
                    I2cResult::BusFault => self.i2c_abort(index, ARBITRATION),
                }
            }
            Step::Byte(command) => {
                let taken = if command & READ != 0 {
                    let value = self.fabric.i2c_read(scl);
                    let i2c = &mut self.i2c[index];
                    if i2c.rx.len() < DEPTH {
                        i2c.rx.push_back(value);
                    } else {
                        i2c.raised |= RX_OVER;
                    }
                    true
                } else {
                    self.fabric.i2c_write(scl, command as u8)
                };
                if !taken {
                    self.i2c_abort(index, DATA_NACK);
                } else if command & STOP != 0 {
                    self.i2c[index].step = Step::Stop;
                    self.set_due(slot::I2C + index, self.now + bit);
                } else {
                    self.i2c[index].step = Step::Held;
                    self.i2c_go(index);
                }
            }
            Step::Stop => {
                self.fabric.i2c_stop(scl);
                self.i2c[index].step = Step::Idle;
                self.i2c[index].raised |= STOP_DET;
                self.i2c_go(index);
            }
        }
        self.pump();
        self.dma_poke();
        self.irq_changed();
    }

    /// Nobody answered: the FIFO is emptied and the bus let go (4.3.11).
    fn i2c_abort(&mut self, index: usize, why: u32) {
        let bit = self.i2c[index].bit();
        let i2c = &mut self.i2c[index];
        i2c.tx.clear();
        i2c.abort |= why;
        i2c.raised |= TX_ABRT;
        i2c.step = Step::Stop;
        self.set_due(slot::I2C + index, self.now + bit);
    }

    pub(crate) fn i2c_wants(&self, index: usize, transmit: bool) -> bool {
        let i2c = &self.i2c[index];
        if transmit {
            i2c.dma[0] & 2 != 0 && i2c.enabled && i2c.tx.len() <= i2c.dma[1] as usize && i2c.tx.len() < DEPTH
        } else {
            i2c.dma[0] & 1 != 0 && i2c.rx.len() > i2c.dma[2] as usize
        }
    }

    pub(crate) fn i2c_read(&mut self, index: usize, offset: u32) -> u32 {
        let i2c = &mut self.i2c[index];
        let mut clear = |bits: u32| {
            let was = i2c.raised & bits != 0;
            i2c.raised &= !bits;
            u32::from(was)
        };
        let value = match offset {
            0x00 => i2c.con,
            0x04 => i2c.target,
            0x08 => i2c.own,
            0x10 => i2c.rx.pop_front().map_or_else(
                || {
                    i2c.raised |= RX_UNDER;
                    0
                },
                u32::from,
            ),
            0x14..=0x20 => i2c.counts[(offset as usize - 0x14) / 4],
            0x2C => i2c.raw() & i2c.mask,
            0x30 => i2c.mask,
            0x34 => i2c.raw(),
            0x38 | 0x3C => i2c.thresholds[(offset as usize - 0x38) / 4],
            0x40 => {
                clear(!0);
                i2c.abort = 0;
                0
            }
            0x44 => clear(RX_UNDER),
            0x48 => clear(RX_OVER),
            0x4C => clear(TX_OVER),
            0x54 => {
                let was = clear(TX_ABRT);
                i2c.abort = 0;
                was
            }
            0x5C => clear(ACTIVITY),
            0x60 => clear(STOP_DET),
            0x64 => clear(START_DET),
            0xA8 => clear(RESTART_DET),
            // IC_ENABLE and IC_ENABLE_STATUS
            0x6C | 0x9C => i2c.enabled.into(),
            // ACTIVITY, TFNF, TFE, RFNE, RFF, MST_ACTIVITY
            0x70 => {
                let active = u32::from(i2c.step != Step::Idle);
                active
                    | u32::from(i2c.tx.len() < DEPTH) << 1
                    | u32::from(i2c.tx.is_empty()) << 2
                    | u32::from(!i2c.rx.is_empty()) << 3
                    | u32::from(i2c.rx.len() == DEPTH) << 4
                    | active << 5
            }
            0x74 => i2c.tx.len() as u32,
            0x78 => i2c.rx.len() as u32,
            0x7C => i2c.hold[0],
            0x80 => i2c.abort,
            0x88..=0x90 => i2c.dma[(offset as usize - 0x88) / 4],
            0x94 => i2c.hold[1],
            0xA0 => i2c.spike,
            0xF8 => 0x3230_312A,
            0xFC => 0x4457_0140,
            _ => 0,
        };
        self.irq_changed();
        value
    }

    pub(crate) fn i2c_register(&mut self, index: usize, offset: u32, value: u32) {
        let i2c = &mut self.i2c[index];
        match offset {
            0x00 => i2c.con = value & 0x3FF,
            0x04 => i2c.target = value & 0xFFF,
            0x08 => i2c.own = value & 0x3FF,
            0x10 => {
                if !i2c.enabled {
                    return;
                }
                if i2c.tx.len() < DEPTH {
                    i2c.tx.push_back(value & 0x7FF);
                } else {
                    i2c.raised |= TX_OVER;
                }
            }
            0x14..=0x20 => i2c.counts[(offset as usize - 0x14) / 4] = value & 0xFFFF,
            0x30 => i2c.mask = value & 0x1FFF,
            0x38 | 0x3C => i2c.thresholds[(offset as usize - 0x38) / 4] = value & 0xFF,
            0x6C => {
                i2c.enabled = value & 1 != 0;
                if !i2c.enabled {
                    i2c.tx.clear();
                    i2c.rx.clear();
                    if i2c.step != Step::Idle {
                        i2c.step = Step::Stop;
                        self.set_due(slot::I2C + index, self.now + 1);
                    }
                } else if i2c.con & (MASTER | SLAVE_DISABLE) != MASTER | SLAVE_DISABLE {
                    self.complain("I2C slave", "an I2C controller is a slave, which is not simulated: it answers nobody");
                } else if value & 2 != 0 {
                    self.i2c_abort(index, 1 << 16);
                }
            }
            0x7C => i2c.hold[0] = value & 0xFF_FFFF,
            0x88..=0x90 => i2c.dma[(offset as usize - 0x88) / 4] = value & 15,
            0x94 => i2c.hold[1] = value & 0xFF,
            0xA0 => i2c.spike = value & 0xFF,
            _ => {}
        }
        self.i2c_go(index);
        self.dma_poke();
        self.irq_changed();
    }
    pub(crate) fn i2c_reset(&mut self, index: usize) {
        self.i2c[index] = I2c::new();
        self.set_due(slot::I2C + index, NEVER);
        self.irq_changed();
    }
    /// See `Bus::steady`.
    pub(crate) fn i2c_steady(&self, index: usize, offset: u32) -> Cycles {
        // the CLR registers do something, and so does IC_DATA_CMD
        if matches!(offset, 0x10 | 0x40..=0x68 | 0xA8) { 0 } else { self.due(slot::I2C + index) }
    }
}
