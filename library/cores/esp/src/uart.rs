//! UART0 to UART2 (TRM chapter 26), asynchronous mode. Owner: espio.
//!
//! Whole characters travel over the board; one is delivered when its last stop bit ends, and that is the only event it
//! costs. RS485, infrared, software flow control, pattern detection and DMA (UHCI) have no model.
use crate::clock::{RC_FAST_HZ, TICK_HZ, Ticks, XTAL};
use crate::console::Outlet;
use crate::events::{NEVER, slot};
use crate::gpio::{Drive, signal};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::{Soc, Unit};
use board::{Kind, SerialByte, Severity};
use std::collections::VecDeque;

// Interrupts
const RXFIFO_FULL: u32 = 1;
const TXFIFO_EMPTY: u32 = 1 << 1;
const PARITY_ERR: u32 = 1 << 2;
const FRM_ERR: u32 = 1 << 3;
const RXFIFO_OVF: u32 = 1 << 4;
const DSR_CHG: u32 = 1 << 5;
const CTS_CHG: u32 = 1 << 6;
const BRK_DET: u32 = 1 << 7;
const RXFIFO_TOUT: u32 = 1 << 8;
const TX_BRK_DONE: u32 = 1 << 12;
const TX_BRK_IDLE_DONE: u32 = 1 << 13;
const TX_DONE: u32 = 1 << 14;
const AT_CMD_CHAR_DET: u32 = 1 << 18;
const ALL: u32 = 0xF_FFFF;

// UART_CONF0_REG
const PARITY: u32 = 1;
const PARITY_EN: u32 = 1 << 1;
const SW_RTS: u32 = 1 << 6;
const SW_DTR: u32 = 1 << 7;
const TXD_BRK: u32 = 1 << 8;
const LOOPBACK: u32 = 1 << 14;
const TX_FLOW_EN: u32 = 1 << 15;
const IRDA_EN: u32 = 1 << 16;
const RXFIFO_RST: u32 = 1 << 17;
const TXFIFO_RST: u32 = 1 << 18;
const RXD_INV: u32 = 1 << 19;
const CTS_INV: u32 = 1 << 20;
const DSR_INV: u32 = 1 << 21;
const TXD_INV: u32 = 1 << 22;
const RTS_INV: u32 = 1 << 23;
const DTR_INV: u32 = 1 << 24;
const ERR_WR_MASK: u32 = 1 << 26;
const AUTOBAUD_EN: u32 = 1 << 27;

// UART_CONF1_REG
const RX_FLOW_EN: u32 = 1 << 22;
const RX_TOUT_EN: u32 = 1 << 23;

// Offsets
const CLKDIV: usize = 0x14;
const CONF0: usize = 0x20;
const CONF1: usize = 0x24;
/// `UART_FLOW_CONF_REG`, and what holds the transmitter there: `UART_FORCE_XOFF` with `UART_SW_FLOW_CON_EN`.
const FLOW_CONF: usize = 0x34;
const FORCE_XOFF: u32 = 1 << 3 | 1;
const IDLE_CONF: usize = 0x48;
const MEM_CONF: usize = 0x60;
const CLK_CONF: usize = 0x78;

const RESET: [(usize, u32); 15] = [
    (CLKDIV, 0x2B6),
    (0x18, 8),
    (CONF0, 0x1000_001C),
    (CONF1, 0x60 << 10 | 0x60),
    (0x28, 0xFFF),
    (0x2C, 0xFFF),
    (0x38, 0xF0),
    (0x3C, 0x13 << 10 | 0xE0),
    (0x40, 0x11 << 10),
    (0x44, 0xA),
    (IDLE_CONF, 0x100 << 10 | 0x100),
    (0x50, 0x901),
    (0x54, 0x901),
    (0x58, 11),
    (0x5C, 0x32B),
];

#[derive(Debug, Clone)]
pub(crate) struct Uart {
    regs: [u32; 0x80 / 4],
    raw: u32,
    ena: u32,
    tx: VecDeque<u8>,
    rx: VecDeque<u8>,
    /// Bytes ever written to and read from the FIFOs, for the address registers.
    tx_moved: [u32; 2],
    rx_moved: [u32; 2],
    /// Character on the wire and when it ends.
    shifting: Option<(u8, Ticks)>,
    /// A break ends then; the line is low until that.
    breaking: Option<Ticks>,
    /// The line has been idle for `TX_IDLE_NUM` bits.
    idle_at: Ticks,
    /// The receiver runs into its time-out.
    timeout_at: Ticks,
    /// The line has been low for a whole character by then.
    break_at: Ticks,
    /// Edges, and shortest low and high pulse in core clocks, for the baud rate detection.
    detected: [u32; 3],
    /// Rising edges heard in light sleep. Sending a character sets them back (TRM 26.4.8).
    wake_edges: u32,
}

impl Default for Uart {
    fn default() -> Self {
        let mut regs = [0; 0x80 / 4];
        for (offset, value) in RESET {
            regs[offset / 4] = value;
        }
        regs[MEM_CONF / 4] = 0xA << 17 | 1 << 4 | 1 << 1;
        regs[CLK_CONF / 4] = 0x0370_1000;
        Self {
            regs,
            raw: TXFIFO_EMPTY,
            ena: 0,
            tx: VecDeque::new(),
            rx: VecDeque::new(),
            tx_moved: [0; 2],
            rx_moved: [0; 2],
            shifting: None,
            breaking: None,
            idle_at: NEVER,
            timeout_at: NEVER,
            break_at: NEVER,
            detected: [0, 0xFFF, 0xFFF],
            wake_edges: 0,
        }
    }
}

impl Uart {
    fn reg(&self, offset: usize) -> u32 {
        self.regs[offset / 4]
    }
    fn conf0(&self) -> u32 {
        self.reg(CONF0)
    }
    /// Data bits, start, parity and stop together.
    fn frame_bits(&self) -> u64 {
        let conf = self.conf0();
        let stop = if conf >> 4 & 3 >= 2 { 2 } else { 1 };
        u64::from(1 + (conf >> 2 & 3) + 5 + (conf >> 1 & 1) + stop)
    }
    fn data_bits(&self) -> u32 {
        5 + (self.conf0() >> 2 & 3)
    }
    fn tx_size(&self) -> usize {
        (self.reg(MEM_CONF) >> 4 & 7) as usize * 128
    }
    fn rx_size(&self) -> usize {
        (self.reg(MEM_CONF) >> 1 & 7) as usize * 128
    }
    /// Ticks that `bits` bits take (TRM 26.4.3): the source divided by `SCLK_DIV_NUM` + 1 + A/B, then by `CLKDIV`.
    fn ticks(&self, bits: u64, apb: Ticks) -> Ticks {
        let clock = u64::from(self.reg(CLK_CONF));
        let (a, b) = (clock >> 6 & 0x3F, (clock & 0x3F).max(1));
        let whole = ((clock >> 12 & 0xFF) + 1) * b + a;
        let divider = u64::from(self.reg(CLKDIV));
        let sixteenths = ((divider & 0xFFF) * 16 + (divider >> 20 & 15)).max(16);
        let cycles = bits * whole * sixteenths;
        match clock >> 20 & 3 {
            1 => (cycles * apb).div_ceil(16 * b),
            2 => (cycles * TICK_HZ).div_ceil(16 * b * RC_FAST_HZ),
            _ => (cycles * XTAL).div_ceil(16 * b),
        }
    }
    fn baud(&self, apb: Ticks) -> u32 {
        (TICK_HZ * 64).checked_div(self.ticks(64, apb)).unwrap_or(1) as u32
    }

    /// The character a byte from the FIFO becomes on the wire.
    fn encode(&self, value: u8, baud: u32) -> SerialByte {
        let (conf, bits) = (self.conf0(), self.data_bits());
        let mut byte = SerialByte::new(value, baud);
        byte.inverted = conf & TXD_INV != 0;
        byte.two_stop_bits = conf >> 4 & 3 >= 2;
        let odd = conf & PARITY != 0;
        if bits == 8 {
            (byte.even_parity, byte.odd_parity) = (conf & PARITY_EN != 0 && !odd, conf & PARITY_EN != 0 && odd);
        } else {
            // parity and stop bits take the place of the missing data bits
            let data = value & ((1 << bits) - 1);
            let parity = conf & PARITY_EN == 0 || (data.count_ones() % 2 == 1) != odd;
            byte.value = data | (0xFF_u16 << (bits + 1)) as u8 | u8::from(parity) << bits;
        }
        byte
    }

    /// What the receiver makes of a character sent at the right speed: data and error flags.
    fn decode(&self, byte: SerialByte) -> (u8, u32) {
        let (conf, bits) = (self.conf0(), self.data_bits());
        let ones_odd = byte.value.count_ones() % 2 == 1;
        // the bit after the eighth one: parity, or already the stop bit
        let ninth = if byte.even_parity || byte.odd_parity { ones_odd != byte.odd_parity } else { true };
        let wire = u16::from(byte.value) | u16::from(ninth) << 8 | 0xFE00;
        let data = wire & ((1 << bits) - 1);
        let mut errors = 0;
        let mut stop = bits;
        if conf & PARITY_EN != 0 {
            stop += 1;
            let odd = conf & PARITY != 0;
            if (data.count_ones() + u32::from(wire >> bits & 1)) % 2 != u32::from(odd) {
                errors |= PARITY_ERR;
            }
        }
        if wire >> stop & 1 == 0 {
            errors |= FRM_ERR;
        }
        (data as u8, errors)
    }

    /// As people write it: 8N1, 7E2.
    fn format(&self) -> String {
        let conf = self.conf0();
        let parity = ["N", "N", "E", "O"][(conf & 3) as usize];
        format!("{}{parity}{}", self.data_bits(), if conf >> 4 & 3 >= 2 { 2 } else { 1 })
    }

    /// The two FIFO interrupts last as long as their reason. "Less than" the threshold, says TRM 26.4.2, but an empty FIFO
    /// counts at threshold 0 too: that is how the boot ROM leaves UART0, no driver changes it, and they wait for it.
    fn watermarks(&mut self) {
        let conf = self.reg(CONF1);
        if self.rx.len() as u32 >= (conf & 0x3FF).max(1) {
            self.raw |= RXFIFO_FULL;
        }
        if (self.tx.len() as u32) < (conf >> 10 & 0x3FF).max(1) {
            self.raw |= TXFIFO_EMPTY;
        }
    }

    /// `rtsn` and `dtrn`, active low (TRM 26.4.10.1).
    fn modem_lines(&self) -> [bool; 2] {
        let conf = self.conf0();
        let full = self.rx.len() as u32 > self.reg(MEM_CONF) >> 7 & 0x3FF;
        let rts = if self.reg(CONF1) & RX_FLOW_EN != 0 { full } else { conf & SW_RTS == 0 };
        [rts != (conf & RTS_INV != 0), (conf & SW_DTR == 0) != (conf & DTR_INV != 0)]
    }

    /// Edges and shortest pulses of a character, as the baud rate detection counts them (TRM 26.4.3.2).
    fn detect(&mut self, byte: SerialByte, core_hz: u64) {
        let bit = core_hz / u64::from(byte.baud.max(1));
        let frame = u16::from(byte.value) << 1 | 1 << 9;
        let (mut level, mut length) = (false, 0);
        self.detected[0] = (self.detected[0] + 1).min(0x3FF);
        for n in 0..10 {
            let next = frame >> n & 1 != 0;
            if next != level {
                let shortest = &mut self.detected[if level { 2 } else { 1 }];
                *shortest = (*shortest).min((bit * length) as u32);
                self.detected[0] = (self.detected[0] + 1).min(0x3FF);
                (level, length) = (next, 0);
            }
            length += 1;
        }
    }
}

impl Soc {
    pub(crate) fn uart_reset(&mut self, mem: &mut Memory, n: usize) {
        self.uart[n] = Uart::default();
        self.uart_lines(mem, n);
        self.uart_schedule(n);
        self.pump(mem);
    }

    /// Resting levels of the outputs.
    fn uart_lines(&mut self, mem: &mut Memory, n: usize) {
        let u = &self.uart[n];
        let high = u.breaking.is_none() != (u.conf0() & TXD_INV != 0);
        let [rts, dtr] = u.modem_lines();
        for (line, high) in [(signal::UART_DATA, high), (signal::UART_FLOW, rts), (signal::UART_MODEM, dtr)] {
            self.gpio_drive(mem, line + n * 3, Some(Drive::from(high)));
        }
    }

    /// `UART_FORCE_XOFF` holds the transmitter: so ESP-IDF does while the chip is in light sleep. Else `ctsn`, or our own `rtsn` in a
    /// loop.
    fn uart_may_send(&self, n: usize) -> bool {
        let u = &self.uart[n];
        if u.reg(FLOW_CONF) & FORCE_XOFF == FORCE_XOFF {
            return false;
        }
        let conf = u.conf0();
        if conf & TX_FLOW_EN == 0 {
            return true;
        }
        let held = if conf & LOOPBACK != 0 { u.modem_lines()[0] } else { self.gpio.input(signal::UART_FLOW + n * 3) };
        held == (conf & CTS_INV != 0)
    }

    /// Load the next character, or start a break, if the line is free.
    fn uart_load(&mut self, mem: &mut Memory, n: usize) {
        if self.uart[n].shifting.is_some() || self.uart[n].breaking.is_some() {
            return;
        }
        if self.uart_may_send(n)
            && let Some(value) = self.uart[n].tx.pop_front()
        {
            let u = &mut self.uart[n];
            u.tx_moved[1] += 1;
            u.wake_edges = 0;
            u.shifting = Some((value, self.now + u.ticks(u.frame_bits(), self.clocks.apb)));
            u.idle_at = NEVER;
            u.watermarks();
        } else if self.uart[n].conf0() & TXD_BRK != 0 && self.uart[n].tx.is_empty() {
            let u = &mut self.uart[n];
            u.regs[CONF0 / 4] &= !TXD_BRK;
            u.breaking = Some(self.now + u.ticks(u64::from(u.reg(0x44) & 0xFF), self.clocks.apb));
            self.uart_lines(mem, n);
        }
    }

    pub(crate) fn uart_event(&mut self, mem: &mut Memory, n: usize) {
        if let Some((value, end)) = self.uart[n].shifting
            && end <= self.now
        {
            self.uart[n].shifting = None;
            let baud = self.uart[n].baud(self.clocks.apb);
            let byte = self.uart[n].encode(value, baud);
            if n == 0 {
                self.print(Outlet::Uart0, value);
            }
            self.gpio_send_serial(mem, signal::UART_DATA + n * 3, byte);
            if self.uart[n].conf0() & LOOPBACK != 0 {
                let inverted = self.uart[n].conf0() & RXD_INV != 0;
                self.uart_receive(mem, n, SerialByte { inverted, ..byte });
            }
            self.uart_load(mem, n);
            let u = &mut self.uart[n];
            if u.shifting.is_none() && u.tx.is_empty() {
                u.raw |= TX_DONE;
                u.idle_at = self.now + u.ticks(u64::from(u.reg(IDLE_CONF) >> 10 & 0x3FF), self.clocks.apb);
            }
        }
        let u = &mut self.uart[n];
        if u.breaking.is_some_and(|end| end <= self.now) {
            u.breaking = None;
            u.raw |= TX_BRK_DONE;
            self.uart_lines(mem, n);
            self.uart_load(mem, n);
        }
        let u = &mut self.uart[n];
        if u.idle_at <= self.now {
            u.idle_at = NEVER;
            u.raw |= TX_BRK_IDLE_DONE;
        }
        if u.timeout_at <= self.now {
            u.timeout_at = NEVER;
            if !u.rx.is_empty() {
                u.raw |= RXFIFO_TOUT;
            }
        }
        if u.break_at <= self.now {
            u.break_at = NEVER;
            u.raw |= BRK_DET;
            self.uart_store(n, 0, FRM_ERR);
        }
        self.uart_schedule(n);
        self.pump(mem);
    }

    fn uart_schedule(&mut self, n: usize) {
        let u = &self.uart[n];
        let sent = u.shifting.map_or(NEVER, |(_, end)| end).min(u.breaking.unwrap_or(NEVER));
        let at = sent.min(u.idle_at).min(u.timeout_at).min(u.break_at);
        self.events.set(slot::UART + n, at);
        self.uart_interrupt(n);
    }
    fn uart_interrupt(&mut self, n: usize) {
        let on = self.uart[n].raw & self.uart[n].ena != 0;
        self.set_source(source::UART + n, on);
    }

    /// A character arrived at the pad of `RXD`.
    pub(crate) fn uart_hear(&mut self, mem: &mut Memory, n: usize, byte: SerialByte) {
        if self.sleep.is_some() {
            // from the low start bit to the high stop bit; the character itself is lost
            let frame = u32::from(byte.value) << 1 | 1 << 9;
            return self.uart_wake(n, (frame & !(frame << 1)).count_ones());
        }
        // registers are dead without the clock, and so is the receiver
        if self.uart[n].conf0() & LOOPBACK == 0 && self.is_clocked(Unit::Uart(n as u8)) {
            self.uart_receive(mem, n, byte);
            self.uart_schedule(n);
            self.pump(mem);
        }
    }

    /// `Wakeup_Ctrl` counts rising edges in light sleep. UART2 has none.
    fn uart_wake(&mut self, n: usize, edges: u32) {
        let u = &mut self.uart[n];
        u.wake_edges += edges;
        if n < 2 && u.wake_edges >= (u.reg(0x38) & 0x3FF) + 3 && self.sleep.is_some_and(|sleep| !sleep.deep) {
            self.wake(crate::sleep::UART << n);
        }
    }

    fn uart_receive(&mut self, mem: &mut Memory, n: usize, byte: SerialByte) {
        let u = &mut self.uart[n];
        let conf = u.conf0();
        let (baud, inverted) = (u.baud(self.clocks.apb), conf & RXD_INV != 0);
        if conf & AUTOBAUD_EN != 0 {
            let core_hz = u64::from(baud) * u64::from(u.reg(CLKDIV) & 0xFFF);
            u.detect(byte, core_hz);
        }
        let (value, errors) = if byte.matches(baud, inverted) {
            u.decode(byte)
        } else {
            let (name, theirs) = (format!("UART{n}"), byte.baud);
            let polarity = if byte.inverted == inverted { "" } else { ", inverted" };
            self.fabric.report(Severity::Info, Kind::Signal, &[&self.name, &name], || {
                format!("{name} listens at {baud} baud but hears characters at {theirs} baud{polarity}; it receives garbage")
            });
            byte.heard_at(baud, inverted).map_or((0, FRM_ERR), |value| (value, 0))
        };
        if errors != 0 && byte.matches(baud, inverted) {
            let (name, format) = (format!("UART{n}"), self.uart[n].format());
            self.fabric.report(Severity::Info, Kind::Signal, &[&self.name, &name], || {
                format!("{name} expects {format} characters but hears another format; it reports framing or parity errors")
            });
        }
        self.uart_store(n, value, errors);
        self.uart_lines(mem, n);
    }

    fn uart_store(&mut self, n: usize, value: u8, errors: u32) {
        let apb = self.clocks.apb;
        let u = &mut self.uart[n];
        u.raw |= errors;
        if errors == 0 || u.conf0() & ERR_WR_MASK == 0 {
            if u.rx.len() < u.rx_size() {
                u.rx.push_back(value);
                u.rx_moved[0] += 1;
            } else {
                u.raw |= RXFIFO_OVF; // the new character is lost
            }
        }
        // A character shows up when it ends, so one that follows closely is only known about a character later. The
        // time-out waits for it and comes late by as much.
        u.timeout_at = NEVER;
        if u.reg(CONF1) & RX_TOUT_EN != 0 {
            let bits = u64::from(u.reg(MEM_CONF) >> 17 & 0x3FF) + u.frame_bits();
            u.timeout_at = self.now + u.ticks(bits, apb);
        }
        u.watermarks();
    }

    /// The level of one of the inputs changed: 0 `RXD`, 1 `CTSN`, 2 `DSRN`.
    pub(crate) fn uart_input(&mut self, mem: &mut Memory, n: usize, wire: usize, high: bool) {
        let u = &mut self.uart[n];
        match wire {
            0 => {
                if high && self.sleep.is_some() {
                    return self.uart_wake(n, 1);
                }
                let low = high == (u.conf0() & RXD_INV != 0);
                u.break_at = if low { self.now + u.ticks(u.frame_bits(), self.clocks.apb) } else { NEVER };
            }
            1 => {
                u.raw |= CTS_CHG;
                self.uart_load(mem, n);
            }
            _ => u.raw |= DSR_CHG,
        }
        self.uart_schedule(n);
    }

    pub(crate) fn uart_read(&mut self, mem: &mut Memory, n: usize, offset: u32) -> u32 {
        let u = &mut self.uart[n];
        match offset {
            0x00 => {
                let value = u.rx.pop_front();
                u.rx_moved[1] += u32::from(value.is_some());
                if value.is_some() && u.reg(CONF1) & RX_FLOW_EN != 0 {
                    self.uart_lines(mem, n);
                    self.pump(mem);
                }
                u32::from(value.unwrap_or(0))
            }
            0x04 => u.raw,
            0x08 => u.raw & u.ena,
            0x0C => u.ena,
            0x1C => self.uart_status(n),
            0x28 => u.detected[1],
            0x2C => u.detected[2],
            0x30 => u.detected[0],
            0x64 | 0x68 => {
                // where each FIFO begins in the shared memory (TRM figure 26.4-1)
                let (base, size, moved) = if offset == 0x64 {
                    (0, u.tx_size(), u.tx_moved)
                } else {
                    (512, u.rx_size(), [u.rx_moved[1], u.rx_moved[0]])
                };
                let at = |count: u32| (base + n as u32 * 128) + count % size.max(1) as u32;
                at(moved[0]) | at(moved[1]) << 11
            }
            0x6C => u32::from(u.shifting.is_some() || u.breaking.is_some()) << 4,
            0x70 | 0x74 => u.detected[1].min(u.detected[2]) * 2,
            0x7C => 0x200_8270,
            0x80 => 0x4000_0500,
            _ => u.regs.get(offset as usize / 4).copied().unwrap_or(0),
        }
    }

    fn uart_status(&self, n: usize) -> u32 {
        let u = &self.uart[n];
        let conf = u.conf0();
        let on = |bit: u32, set: bool| if set { 1 << bit } else { 0 };
        let input = |wire: usize, inverted: u32| self.gpio.input(signal::UART_DATA + n * 3 + wire) != (conf & inverted != 0);
        let [rts, dtr] = u.modem_lines();
        u.rx.len() as u32
            | (u.tx.len() as u32) << 16
            | on(13, input(2, DSR_INV))
            | on(14, input(1, CTS_INV))
            | on(15, input(0, RXD_INV))
            | on(29, dtr)
            | on(30, rts)
            | on(31, u.breaking.is_none())
    }

    pub(crate) fn uart_write(&mut self, mem: &mut Memory, n: usize, offset: u32, value: u32) {
        let u = &mut self.uart[n];
        match offset {
            0x00 => {
                if u.tx.len() < u.tx_size() {
                    u.tx.push_back(value as u8);
                    u.tx_moved[0] += 1;
                }
                self.uart_load(mem, n);
                self.uart_schedule(n);
            }
            0x0C => {
                u.ena = value & ALL;
                if value & AT_CMD_CHAR_DET != 0 {
                    self.report_feature(Unit::Uart(n as u8), "pattern detection (AT_CMD)");
                }
                self.uart_interrupt(n);
            }
            0x10 => {
                u.raw &= !value;
                u.watermarks();
                self.uart_interrupt(n);
            }
            0x04 | 0x08 | 0x1C | 0x28 | 0x2C | 0x30 | 0x64 | 0x68 | 0x6C..=0x74 | 0x7C | 0x80 => {}
            _ => {
                let Some(register) = u.regs.get_mut(offset as usize / 4) else { return };
                let changed = std::mem::replace(register, value) ^ value;
                self.uart_configured(mem, n, offset as usize, value, changed);
            }
        }
    }

    fn uart_configured(&mut self, mem: &mut Memory, n: usize, offset: usize, value: u32, changed: u32) {
        let u = &mut self.uart[n];
        match offset {
            CONF0 => {
                if value & RXFIFO_RST != 0 {
                    u.rx.clear();
                    u.rx_moved = [0; 2];
                }
                if value & TXFIFO_RST != 0 {
                    u.tx.clear();
                    u.tx_moved = [0; 2];
                }
                if changed & AUTOBAUD_EN != 0 {
                    u.detected = [0, 0xFFF, 0xFFF];
                }
                if value & IRDA_EN != 0 {
                    self.report_feature(Unit::Uart(n as u8), "IrDA");
                }
            }
            // XONOFF_DEL, SEND_XON, SEND_XOFF: the characters themselves
            FLOW_CONF if value & 0x32 != 0 => self.report_feature(Unit::Uart(n as u8), "software flow control"),
            0x4C if value & 1 != 0 => self.report_feature(Unit::Uart(n as u8), "RS485 mode"),
            // UART_RST_CORE: the transmitter and the receiver, not the registers
            CLK_CONF if value & 1 << 23 != 0 => (u.shifting, u.breaking) = (None, None),
            _ => {}
        }
        self.uart[n].watermarks();
        if matches!(offset, CONF0 | CONF1 | MEM_CONF | FLOW_CONF) {
            self.uart_lines(mem, n);
            self.uart_load(mem, n);
        }
        self.uart_schedule(n);
        self.pump(mem);
    }
}
