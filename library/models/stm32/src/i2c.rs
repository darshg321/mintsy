//! I2C1 to I2C3 as bus master (RM0090 chapter 27, the "v1" peripheral), 7-bit addresses.
//!
//! Byte level: each step of the state machine takes as many SCL periods as it does on the wire. When a line is
//! held low the peripheral behaves as the silicon does: START stays pending and BUSY stays set, until the
//! driver gives up.
use crate::chip::line;
use crate::dma::NO_STREAM;
use crate::events::{NEVER, slot};
use crate::signal::Signal;
use crate::soc::Soc;
use board::{I2cResult, Kind, Level, Severity};
use cortexm::{Cycles, Memory};

const PE: u32 = 1;
const START: u32 = 1 << 8;
const STOP: u32 = 1 << 9;
const ACK: u32 = 1 << 10;
const POS: u32 = 1 << 11;
const SWRST: u32 = 1 << 15;

const ITERREN: u32 = 1 << 8;
const ITEVTEN: u32 = 1 << 9;
const ITBUFEN: u32 = 1 << 10;
const DMAEN: u32 = 1 << 11;
const LAST: u32 = 1 << 12;

const SB: u32 = 1;
const ADDR: u32 = 1 << 1;
const BTF: u32 = 1 << 2;
const RXNE: u32 = 1 << 6;
const TXE: u32 = 1 << 7;
const BERR: u32 = 1 << 8;
const ARLO: u32 = 1 << 9;
const AF: u32 = 1 << 10;
const ERRORS: u32 = 0xDF00;

const MSL: u32 = 1;
const BUSY: u32 = 1 << 1;
const TRA: u32 = 1 << 2;

/// What the bus is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    /// Not ours, or stretched while the firmware makes up its mind.
    Idle,
    /// START requested; finishes when SB is set.
    Start,
    Address(u8),
    Send(u8),
    Receive,
    Stop,
}

#[derive(Debug)]
pub(crate) struct I2c {
    cr1: u32,
    cr2: u32,
    oar1: u32,
    oar2: u32,
    ccr: u32,
    trise: u32,
    sr1: u32,
    /// MSL and TRA; BUSY is worked out when read.
    sr2: u32,
    step: Step,
    until: Cycles,
    /// We own the bus: between START and STOP.
    owned: bool,
    /// Byte in DR, and received bytes stuck in the shift register behind a full DR.
    data: u8,
    waiting: Option<u8>,
    behind: Option<u8>,
    /// The last received byte was not acknowledged, so the slave stopped sending.
    ended: bool,
    /// SR1 was read with ADDR set; reading SR2 clears it.
    addr_seen: bool,
    pub rx_stream: u8,
    pub tx_stream: u8,
}

impl I2c {
    pub fn new() -> Self {
        Self {
            cr1: 0,
            cr2: 0,
            oar1: 0,
            oar2: 0,
            ccr: 0,
            trise: 2,
            sr1: 0,
            sr2: 0,
            step: Step::Idle,
            until: NEVER,
            owned: false,
            data: 0,
            waiting: None,
            behind: None,
            ended: false,
            addr_seen: false,
            rx_stream: NO_STREAM,
            tx_stream: NO_STREAM,
        }
    }

    /// PCLK1 cycles per SCL period (RM0090 27.6.8).
    fn period(&self) -> u32 {
        let ccr = (self.ccr & 0xFFF).max(1);
        match self.ccr >> 14 {
            0 | 1 => ccr * 2,
            2 => ccr * 3,
            _ => ccr * 25,
        }
    }
    /// PE
    pub fn is_on(&self) -> bool {
        self.cr1 & 1 != 0
    }
    fn transmitting(&self) -> bool {
        self.sr2 & TRA != 0
    }
}

impl Soc {
    fn i2c_pads(&self, n: usize) -> (Option<board::PinId>, Option<board::PinId>) {
        (self.gpio.pad(Signal::I2cScl(n as u8)), self.gpio.pad(Signal::I2cSda(n as u8)))
    }

    /// SDA configured as a push-pull output, a mistake that hides the slave's answers.
    fn i2c_push_pull(&mut self, n: usize, sda: Option<board::PinId>) -> bool {
        let Some((port, pin)) = sda.and_then(|pad| self.gpio.locate(pad)) else { return false };
        let wrong = self.gpio.ports[port].push_pull(pin);
        if wrong {
            let (mcu, name) = (self.mcu_name.clone(), format!("I2C{}", n + 1));
            self.fabric.report(Severity::Error, Kind::Conflict, &[&mcu, &name], || {
                format!("the {name} data pin of {mcu} drives the wire high instead of letting go, so no chip can answer")
            });
        }
        wrong
    }

    /// True while both wires are high, the only time a master may start.
    fn i2c_bus_free(&self, n: usize) -> bool {
        let (scl, sda) = self.i2c_pads(n);
        [scl, sda].iter().all(|pad| pad.is_some_and(|p| self.fabric.level(p) == Level::High))
    }

    pub(crate) fn i2c_reset(&mut self, n: usize) {
        if self.i2c[n].owned {
            let (scl, _) = self.i2c_pads(n);
            self.fabric.i2c_stop(scl);
        }
        let (rx_stream, tx_stream) = (self.i2c[n].rx_stream, self.i2c[n].tx_stream);
        self.i2c[n] = I2c { rx_stream, tx_stream, ..I2c::new() };
        self.i2c_schedule(n);
    }

    fn i2c_begin(&mut self, n: usize, step: Step, periods: u32) {
        let time = self.apb1() * Cycles::from(self.i2c[n].period() * periods);
        self.i2c[n].step = step;
        self.i2c[n].until = self.now + time;
    }

    /// Start whatever the registers ask for next, if the bus is not busy with something.
    pub(crate) fn i2c_kick(&mut self, mem: &mut Memory, n: usize) {
        self.i2c_dma(mem, n);
        if self.i2c[n].step == Step::Idle && self.i2c[n].cr1 & PE != 0 {
            self.i2c_next(n);
        }
        self.i2c_schedule(n);
    }

    fn i2c_next(&mut self, n: usize) {
        let i = &mut self.i2c[n];
        let settled = i.sr1 & (SB | ADDR) == 0; // the firmware still has to answer those
        if i.owned && settled && i.cr1 & STOP != 0 {
            self.i2c_begin(n, Step::Stop, 1);
        } else if i.cr1 & START != 0 && settled {
            if i.owned || self.i2c_bus_free(n) {
                self.i2c_begin(n, Step::Start, 1);
            } else {
                // reports the stuck line; START stays pending as on the real part
                let (scl, sda) = self.i2c_pads(n);
                self.fabric.i2c_start(scl, sda, 0, false);
                self.i2c_begin(n, Step::Idle, 16);
            }
        } else if !i.owned || !settled {
        } else if i.transmitting() {
            if let Some(value) = i.waiting.take() {
                i.sr1 = i.sr1 & !BTF | TXE;
                self.i2c_begin(n, Step::Send(value), 9);
            }
        } else if i.behind.is_none() && !i.ended {
            self.i2c_begin(n, Step::Receive, 9);
        }
    }

    /// Serve DMA requests: TXE with an empty data register, or RXNE.
    fn i2c_dma(&mut self, mem: &mut Memory, n: usize) {
        let i = &self.i2c[n];
        if i.cr2 & DMAEN == 0 || !i.owned || i.sr1 & (SB | ADDR) != 0 {
            return;
        }
        if i.transmitting() && i.sr1 & TXE != 0 && i.waiting.is_none() && i.tx_stream != NO_STREAM {
            let stream = i.tx_stream;
            if let Some(value) = self.dma_pull(mem, stream) {
                self.i2c[n].waiting = Some(value as u8);
                self.i2c[n].sr1 &= !(TXE | BTF);
            }
        }
        while self.i2c[n].sr1 & RXNE != 0 && self.i2c[n].rx_stream != NO_STREAM && !self.i2c[n].transmitting() {
            let stream = self.i2c[n].rx_stream;
            let value = self.i2c_take(n);
            self.dma_push(mem, stream, u32::from(value));
        }
    }

    /// Read DR: the byte behind it moves up.
    fn i2c_take(&mut self, n: usize) -> u8 {
        let i = &mut self.i2c[n];
        let value = i.data;
        i.sr1 &= !BTF;
        match i.behind.take() {
            Some(next) => i.data = next,
            None => i.sr1 &= !RXNE,
        }
        value
    }

    /// The step in progress reached its end.
    pub(crate) fn i2c_event(&mut self, mem: &mut Memory, n: usize) {
        let step = std::mem::replace(&mut self.i2c[n].step, Step::Idle);
        self.i2c[n].until = NEVER;
        self.fabric.advance_to(self.clock.ns(self.now));
        let (scl, sda) = self.i2c_pads(n);
        match step {
            Step::Idle => {}
            Step::Start => {
                let i = &mut self.i2c[n];
                i.owned = true;
                i.cr1 &= !START;
                i.sr1 = i.sr1 & !(BTF | TXE | RXNE | ADDR) | SB;
                i.sr2 = MSL;
                (i.waiting, i.behind, i.ended) = (None, None, false);
            }
            Step::Address(address) => {
                let period = self.apb1() * Cycles::from(self.i2c[n].period());
                self.fabric.i2c_rate(scl, (self.clock.hz() / period.max(1)) as u32);
                let mut result = self.fabric.i2c_start(scl, sda, address >> 1, address & 1 != 0);
                if result == I2cResult::Ack && self.i2c_push_pull(n, sda) {
                    result = I2cResult::Nack; // our own driver holds SDA high against the slave
                }
                let i = &mut self.i2c[n];
                match result {
                    I2cResult::Ack => {
                        i.sr1 |= ADDR;
                        i.addr_seen = false;
                        i.sr2 |= if address & 1 == 0 { TRA } else { 0 };
                    }
                    I2cResult::Nack => {
                        i.sr1 |= AF;
                        i.ended = true;
                    }
                    I2cResult::BusFault => {
                        // the wires do not follow us: arbitration is lost and we are off the bus
                        i.sr1 |= ARLO | BERR;
                        i.sr2 = 0;
                        i.owned = false;
                    }
                }
            }
            Step::Send(value) => {
                let acknowledged = self.fabric.i2c_write(scl, value);
                let i = &mut self.i2c[n];
                if !acknowledged {
                    i.sr1 |= AF;
                } else if i.waiting.is_none() {
                    i.sr1 |= BTF | TXE;
                }
            }
            Step::Receive => {
                let value = self.fabric.i2c_read(scl);
                self.i2c_received(n, value);
            }
            Step::Stop => {
                self.fabric.i2c_stop(scl);
                let i = &mut self.i2c[n];
                i.owned = false;
                i.cr1 &= !STOP;
                i.sr1 &= !(TXE | BTF);
                i.sr2 = 0;
            }
        }
        self.pump(mem);
        self.i2c_kick(mem, n);
    }

    fn i2c_received(&mut self, n: usize, value: u8) {
        let last_by_dma = self.i2c[n].cr2 & (DMAEN | LAST) == DMAEN | LAST
            && self.dma.streams.get(usize::from(self.i2c[n].rx_stream)).is_some_and(|s| s.ndtr == 1);
        let i = &mut self.i2c[n];
        if i.sr1 & RXNE == 0 {
            i.data = value;
            i.sr1 |= RXNE;
        } else {
            i.behind = Some(value);
            i.sr1 |= BTF;
        }
        // With POS the acknowledge bit belongs to the byte after this one: used for two-byte reads, where
        // ACK is already off while the first byte arrives and that byte must still be acknowledged.
        let first_of_two = i.cr1 & POS != 0 && i.behind.is_none();
        if i.cr1 & ACK == 0 && !first_of_two || last_by_dma {
            i.ended = true;
        }
    }

    fn i2c_schedule(&mut self, n: usize) {
        let i = &self.i2c[n];
        let events = i.sr1 & (SB | ADDR | BTF) != 0 || i.sr1 & (TXE | RXNE) != 0 && i.cr2 & ITBUFEN != 0;
        let (event, error) = (i.cr2 & ITEVTEN != 0 && events, i.cr2 & ITERREN != 0 && i.sr1 & ERRORS != 0);
        let until = i.until;
        self.events.set(slot::I2C + n, until);
        self.set_irq(line::I2C_EVENT + n, event);
        self.set_irq(line::I2C_ERROR + n, error);
    }

    pub(crate) fn i2c_read(&mut self, mem: &mut Memory, n: usize, offset: u32) -> u32 {
        let i = &mut self.i2c[n];
        match offset {
            0x00 => i.cr1,
            0x04 => i.cr2,
            0x08 => i.oar1,
            0x0C => i.oar2,
            0x10 => {
                let value = i.data;
                if i.sr1 & RXNE != 0 {
                    self.i2c_take(n);
                    self.i2c_kick(mem, n);
                }
                u32::from(value)
            }
            0x14 => {
                i.addr_seen = i.sr1 & ADDR != 0;
                i.sr1
            }
            0x18 => {
                let owned = i.owned;
                let value = i.sr2;
                if std::mem::take(&mut i.addr_seen) {
                    i.sr1 &= !ADDR;
                    if i.transmitting() {
                        i.sr1 |= TXE;
                    }
                    self.i2c_kick(mem, n);
                }
                let (scl, sda) = self.i2c_pads(n);
                let held = |pad: Option<board::PinId>| pad.is_some_and(|p| self.fabric.level(p) == Level::Low);
                let busy = self.i2c[n].cr1 & PE != 0 && (owned || held(scl) || held(sda));
                value | if busy { BUSY } else { 0 }
            }
            0x1C => i.ccr,
            0x20 => i.trise,
            _ => 0,
        }
    }

    pub(crate) fn i2c_write(&mut self, mem: &mut Memory, n: usize, offset: u32, value: u32) {
        let value = value & 0xFFFF;
        let i = &mut self.i2c[n];
        match offset {
            0x00 => {
                if value & SWRST != 0 {
                    self.i2c_reset(n);
                    self.i2c[n].cr1 = SWRST;
                    return;
                }
                let switched = i.is_on() != (value & 1 != 0);
                i.cr1 = value;
                if switched {
                    self.signals_moved_by(mem);
                }
                let i = &mut self.i2c[n];
                if value & PE == 0 {
                    // disabling drops the bus and every flag, START and STOP included
                    let (scl, _) = self.i2c_pads(n);
                    if std::mem::take(&mut self.i2c[n].owned) {
                        self.fabric.i2c_stop(scl);
                    }
                    let i = &mut self.i2c[n];
                    i.cr1 &= !(START | STOP | ACK | POS);
                    (i.sr1, i.sr2, i.step, i.until) = (0, 0, Step::Idle, NEVER);
                    (i.waiting, i.behind) = (None, None);
                } else if value & STOP != 0 && !i.owned && i.step == Step::Idle {
                    i.cr1 &= !STOP; // nothing to stop
                }
            }
            0x04 => i.cr2 = value,
            0x08 => i.oar1 = value,
            0x0C => i.oar2 = value,
            0x10 => {
                let byte = value as u8;
                if i.sr1 & SB != 0 {
                    i.sr1 &= !SB;
                    self.i2c_begin(n, Step::Address(byte), 9);
                } else if i.owned && i.transmitting() {
                    i.waiting = Some(byte);
                    i.sr1 &= !(TXE | BTF);
                }
            }
            0x14 => i.sr1 &= value | !ERRORS, // error flags clear on writing zero
            0x1C => i.ccr = value & 0xCFFF,
            0x20 => i.trise = value & 0x3F,
            _ => {}
        }
        self.i2c_kick(mem, n);
    }
}
