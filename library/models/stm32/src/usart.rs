//! USARTs and UARTs (RM0090 chapter 30), asynchronous mode.
//!
//! Whole characters travel over the board. One is delivered when its last stop bit ends. Characters that an FPGA or other
//! firmware makes of single edges are read by the board as 8N1 at our speed (`Fabric::listen`).
use crate::chip::line;
use crate::dma::NO_STREAM;
use crate::events::{NEVER, slot};
use crate::gpio::Output;
use crate::signal::Signal;
use crate::soc::Soc;
use board::{Kind, PinId, SerialByte, Severity};
use cortexm::{Cycles, Memory};

const FE: u32 = 1 << 1;
const PE: u32 = 1;
const ORE: u32 = 1 << 3;
const IDLE: u32 = 1 << 4;
const RXNE: u32 = 1 << 5;
const TC: u32 = 1 << 6;
const TXE: u32 = 1 << 7;
/// Cleared by reading SR and then DR.
const READ_CLEARED: u32 = PE | FE | 1 << 2 | ORE | IDLE;

const SBK: u32 = 1;
const RE: u32 = 1 << 2;
const TE: u32 = 1 << 3;
const IDLEIE: u32 = 1 << 4;
const RXNEIE: u32 = 1 << 5;
const PEIE: u32 = 1 << 8;
const PS: u32 = 1 << 9;
const PCE: u32 = 1 << 10;
const M: u32 = 1 << 12;
const UE: u32 = 1 << 13;
const OVER8: u32 = 1 << 15;

const EIE: u32 = 1;
const HDSEL: u32 = 1 << 3;
const DMAR: u32 = 1 << 6;
const DMAT: u32 = 1 << 7;

#[derive(Debug)]
pub(crate) struct Usart {
    sr: u32,
    brr: u32,
    cr1: u32,
    cr2: u32,
    cr3: u32,
    gtpr: u32,
    received: u32,
    /// Flags seen by the last SR read, so that a DR access may clear them.
    seen: u32,
    waiting: Option<u32>,
    shifting: Option<(u32, Cycles)>,
    /// The line falls idle one character time after the last one received.
    idle_at: Option<Cycles>,
    pub rx_stream: u8,
    pub tx_stream: u8,
    /// Pad and speed at which the board listens for us.
    listens: Option<(PinId, u32)>,
}

impl Usart {
    pub fn new() -> Self {
        Self {
            sr: TXE | TC,
            brr: 0,
            cr1: 0,
            cr2: 0,
            cr3: 0,
            gtpr: 0,
            received: 0,
            seen: 0,
            waiting: None,
            shifting: None,
            idle_at: None,
            rx_stream: NO_STREAM,
            tx_stream: NO_STREAM,
            listens: None,
        }
    }

    fn on(&self, bits: u32) -> bool {
        self.cr1 & (UE | bits) == UE | bits
    }

    /// Kernel clocks per bit (RM0090 30.3.4).
    fn divider(&self) -> u32 {
        if self.cr1 & OVER8 == 0 { self.brr & 0xFFFF } else { (self.brr & 0xFFF0) >> 1 | self.brr & 7 }
    }

    /// Bits per character including start, parity and stop.
    fn frame_bits(&self) -> u32 {
        let data = if self.cr1 & M != 0 { 9 } else { 8 };
        let stop = if self.cr2 >> 12 & 3 >= 2 { 2 } else { 1 };
        1 + data + stop
    }
    /// The character a value written to DR becomes on the wire.
    fn encode(&self, value: u32, baud: u32) -> SerialByte {
        let (nine, parity, odd) = (self.cr1 & M != 0, self.cr1 & PCE != 0, self.cr1 & PS != 0);
        // never inverted: the F4 has no inverter, boards add one in hardware
        let mut byte = SerialByte::new(value as u8, baud);
        byte.two_stop_bits = self.cr2 >> 12 & 3 >= 2;
        match (nine, parity) {
            (false, false) => {}
            // seven data bits, the parity takes the place of the eighth
            (false, true) => {
                let data = value as u8 & 0x7F;
                byte.value = data | u8::from((data.count_ones() % 2 == 1) != odd) << 7;
            }
            (true, true) => (byte.even_parity, byte.odd_parity) = (!odd, odd),
            // A ninth data bit: on the wire a one is an extra stop bit, a zero whichever parity comes out as zero.
            (true, false) if value >> 8 & 1 != 0 => byte.two_stop_bits = true,
            (true, false) => {
                let ones_even = byte.value.count_ones().is_multiple_of(2);
                (byte.even_parity, byte.odd_parity) = (ones_even, !ones_even);
            }
        }
        byte
    }

    /// What the receiver makes of a character sent at the right speed: the value for DR and error flags.
    fn decode(&self, byte: SerialByte) -> (u32, u32) {
        let ones_odd = byte.value.count_ones() % 2 == 1;
        // the bit that follows the eighth one: parity, or already the stop bit
        let next = if byte.even_parity || byte.odd_parity { ones_odd != byte.odd_parity } else { true };
        let nine = self.cr1 & M != 0;
        let value = u32::from(byte.value) | if nine { u32::from(next) << 8 } else { 0 };
        let framing = if nine || next { 0 } else { FE };
        let wanted_odd = self.cr1 & PS != 0;
        let parity = if self.cr1 & PCE != 0 && (value.count_ones() % 2 == 1) != wanted_odd { PE } else { 0 };
        (value, framing | parity)
    }

    /// As people write it: 8N1, 8E2, 9N1.
    fn format(&self) -> String {
        let parity = self.cr1 & PCE != 0;
        let bits = if self.cr1 & M != 0 { 9 } else { 8 } - u32::from(parity);
        let letter = match (parity, self.cr1 & PS != 0) {
            (false, _) => 'N',
            (true, false) => 'E',
            (true, true) => 'O',
        };
        format!("{bits}{letter}{}", if self.cr2 >> 12 & 3 >= 2 { 2 } else { 1 })
    }

    pub fn sends(&self) -> bool {
        self.on(TE)
    }
    pub fn listens_on_rx(&self) -> bool {
        self.on(RE) && self.cr3 & HDSEL == 0
    }
    /// The line rests high while the transmitter is on. In half-duplex mode it lets go between characters.
    pub fn idle_level(&self) -> Output {
        if self.on(TE) && self.cr3 & HDSEL == 0 { Output::High } else { Output::Off }
    }
}

impl Soc {
    pub(crate) fn usart_reset(&mut self, mem: &mut Memory, n: usize) {
        let (rx_stream, tx_stream) = (self.usart[n].rx_stream, self.usart[n].tx_stream);
        let listens = self.usart[n].listens;
        self.usart[n] = Usart { rx_stream, tx_stream, listens, ..Usart::new() };
        self.usart_listen(n);
        self.events.set(slot::USART + n, NEVER);
        self.set_irq(line::USART + n, false);
        self.gpio_apply_signal(Signal::UsartTx(n as u8));
        self.pump(mem);
    }

    /// The receiver was set up, moved to another pad or switched off.
    pub(crate) fn usart_listen(&mut self, n: usize) {
        let u = &self.usart[n];
        let signal = if u.cr3 & HDSEL == 0 { Signal::UsartRx(n as u8) } else { Signal::UsartTx(n as u8) };
        let pad = self.gpio.pad(signal).filter(|_| u.on(RE) && u.brr != 0);
        let new = pad.map(|pad| (pad, self.usart_baud(n)));
        let old = std::mem::replace(&mut self.usart[n].listens, new);
        if old == new {
            return;
        }
        if let Some((pad, _)) = old {
            self.fabric.listen(pad, None);
        }
        if let Some((pad, baud)) = new {
            self.fabric.listen(pad, Some((baud, false)));
        }
    }

    /// HCLK cycles per bit.
    fn usart_bit(&self, n: usize) -> Cycles {
        let bus = self.apb(self.chip.usart_bus[n]);
        bus * Cycles::from(self.usart[n].divider().max(1))
    }
    fn usart_frame(&self, n: usize) -> Cycles {
        self.usart_bit(n) * Cycles::from(self.usart[n].frame_bits())
    }
    fn usart_baud(&self, n: usize) -> u32 {
        (self.clock.hz() / self.usart_bit(n)) as u32
    }

    /// Finish characters that have ended, load the next ones, notice an idle line.
    pub(crate) fn usart_kick(&mut self, mem: &mut Memory, n: usize) {
        let u = &mut self.usart[n];
        if u.sr & RXNE != 0 && u.cr3 & DMAR != 0 && u.rx_stream != NO_STREAM {
            // a character nobody read raises the request at once, so it lands in front of the others
            u.sr &= !RXNE;
            let (stream, value) = (u.rx_stream, u.received);
            self.dma_push(mem, stream, value);
        }
        while self.usart_step(mem, n) {}
        if self.usart[n].idle_at.is_some_and(|at| at <= self.now) {
            self.usart[n].idle_at = None;
            self.usart[n].sr |= IDLE;
        }
        self.usart_schedule(n);
    }

    /// One transmitter step. True if a character was loaded, so there may be more to do.
    fn usart_step(&mut self, mem: &mut Memory, n: usize) -> bool {
        let mut free_at = self.now;
        let ended = self.usart[n].shifting.filter(|(_, end)| *end <= self.now);
        if let Some((value, end)) = ended {
            self.usart[n].shifting = None;
            self.usart_send(mem, n, value);
            free_at = end;
        }
        let u = &self.usart[n];
        if u.on(TE) && u.waiting.is_none() && u.cr3 & DMAT != 0 && u.tx_stream != NO_STREAM {
            let stream = u.tx_stream;
            self.usart[n].waiting = self.dma_pull(mem, stream);
        }
        let end = free_at + self.usart_frame(n);
        let u = &mut self.usart[n];
        if u.shifting.is_some() {
            return false;
        }
        if u.on(TE)
            && let Some(value) = u.waiting.take()
        {
            u.shifting = Some((value, end));
            u.sr |= TXE; // TC stays as it is: only SR and DR accesses clear it (RM0090 30.6.1)
            return true;
        }
        if ended.is_some() {
            u.sr |= TC;
        }
        false
    }

    fn usart_send(&mut self, mem: &mut Memory, n: usize, value: u32) {
        let u = &self.usart[n];
        let byte = u.encode(value, self.usart_baud(n));
        let echo = u.cr3 & HDSEL != 0; // TX and RX share the wire, so we hear ourselves
        if let Some(pad) = self.gpio.pad(Signal::UsartTx(n as u8)) {
            self.fabric.advance_to(self.clock.ns(self.now));
            self.fabric.send_serial(pad, byte);
            self.pump(mem);
        }
        if echo {
            let (value, errors) = self.usart[n].decode(byte);
            self.usart_receive(mem, n, (value, errors), byte);
        }
    }

    /// A character arrived at a pad that carries `signal`.
    pub(crate) fn usart_hear(&mut self, mem: &mut Memory, signal: Signal, byte: SerialByte) {
        let n = match signal {
            Signal::UsartRx(n) if self.usart[usize::from(n)].cr3 & HDSEL == 0 => usize::from(n),
            Signal::UsartTx(n) if self.usart[usize::from(n)].cr3 & HDSEL != 0 => usize::from(n),
            _ => return,
        };
        let u = &self.usart[n];
        if !u.on(RE) {
            return;
        }
        let baud = self.usart_baud(n);
        if byte.inverted || byte.baud.abs_diff(baud) > baud / 28 {
            // 3.5 % is what the receiver tolerates with one stop bit (RM0090 table 141)
            let (name, theirs) = (format!("USART{}", n + 1), byte.baud);
            let inverted = if byte.inverted { ", inverted" } else { "" };
            self.fabric.report(Severity::Info, Kind::Signal, &[&self.mcu_name, &name], || {
                format!("{name} listens at {baud} baud but hears characters at {theirs} baud{inverted}; it receives garbage")
            });
            let heard = byte.heard_at(baud, false);
            let received = (u32::from(heard.unwrap_or(0)), if heard.is_none() { FE } else { 0 });
            self.usart_receive(mem, n, received, byte);
            return;
        }
        let (value, errors) = u.decode(byte);
        if errors != 0 {
            let (name, format) = (format!("USART{}", n + 1), u.format());
            self.fabric.report(Severity::Info, Kind::Signal, &[&self.mcu_name, &name], || {
                format!("{name} expects {format} characters but hears another format; it reports framing or parity errors")
            });
        }
        self.usart_receive(mem, n, (value, errors), byte);
    }

    fn usart_receive(&mut self, mem: &mut Memory, n: usize, (value, errors): (u32, u32), byte: SerialByte) {
        // The line is idle when no start bit follows for a whole character. Characters are delivered at their end, so
        // a next one shows up as late as its own length after that; the flag waits for it and comes late by as much.
        let wait = self.clock.cycles_at(self.ns() + byte.duration()) - self.now;
        let idle_at = self.now + self.usart_frame(n) + wait + self.usart_bit(n);
        let u = &mut self.usart[n];
        if !u.on(RE) {
            return;
        }
        u.idle_at = Some(idle_at);
        u.sr |= errors;
        if u.cr3 & DMAR != 0 && u.rx_stream != NO_STREAM {
            let stream = u.rx_stream;
            self.dma_push(mem, stream, value);
        } else if u.sr & RXNE != 0 {
            u.sr |= ORE; // the new character is lost
        } else {
            u.received = value;
            u.sr |= RXNE;
        }
        self.usart_schedule(n);
    }

    fn usart_schedule(&mut self, n: usize) {
        let u = &self.usart[n];
        let sent = u.shifting.map_or(NEVER, |(_, end)| end);
        let idle = u.idle_at.filter(|_| u.cr1 & IDLEIE != 0).unwrap_or(NEVER);
        self.events.set(slot::USART + n, sent.min(idle));
        // TXEIE, TCIE, RXNEIE and IDLEIE sit at the same bits as their flags
        let flags = u.sr & u.cr1 & (TXE | TC | RXNE | IDLE) != 0
            || u.sr & ORE != 0 && u.cr1 & RXNEIE != 0
            || u.sr & PE != 0 && u.cr1 & PEIE != 0
            || u.sr & (FE | ORE | 1 << 2) != 0 && u.cr3 & EIE != 0 && u.cr3 & DMAR != 0;
        let on = u.cr1 & UE != 0 && flags;
        self.set_irq(line::USART + n, on);
    }

    pub(crate) fn usart_event(&mut self, mem: &mut Memory, n: usize) {
        self.usart_kick(mem, n);
    }

    /// Until when the registers read the same, but for the one with the data.
    pub(crate) fn usart_steady(&self, n: usize) -> Cycles {
        self.usart[n].idle_at.map_or(NEVER, |at| at.saturating_sub(self.skew))
    }
    pub(crate) fn usart_read(&mut self, n: usize, offset: u32) -> u32 {
        let u = &mut self.usart[n];
        match offset {
            0x00 => {
                if u.idle_at.is_some_and(|at| at <= self.now) {
                    u.idle_at = None;
                    u.sr |= IDLE;
                }
                u.seen = u.sr;
                u.sr
            }
            0x04 => {
                u.sr &= !(u.seen & READ_CLEARED | RXNE);
                u.seen &= !READ_CLEARED;
                let value = u.received;
                self.usart_schedule(n);
                value
            }
            0x08 => u.brr,
            0x0C => u.cr1,
            0x10 => u.cr2,
            0x14 => u.cr3,
            0x18 => u.gtpr,
            _ => 0,
        }
    }

    pub(crate) fn usart_write(&mut self, mem: &mut Memory, n: usize, offset: u32, value: u32) {
        let value = value & 0xFFFF;
        let before = self.usart[n].idle_level();
        let u = &mut self.usart[n];
        match offset {
            0x00 => u.sr &= value | !(TC | RXNE | 1 << 8 | 1 << 9),
            0x04 => {
                if u.seen & TC != 0 {
                    u.sr &= !TC;
                    u.seen &= !TC;
                }
                u.waiting = Some(value & 0x1FF);
                u.sr &= !TXE;
            }
            0x08 => u.brr = value,
            0x0C => {
                u.cr1 = value & !SBK;
                if value & UE == 0 {
                    // a disabled USART forgets the character in progress
                    (u.shifting, u.waiting, u.idle_at) = (None, None, None);
                    u.sr |= TXE | TC;
                }
                self.signals_moved_by(mem);
            }
            0x10 => u.cr2 = value,
            0x14 => {
                u.cr3 = value;
                self.signals_moved_by(mem);
            }
            0x18 => u.gtpr = value,
            _ => {}
        }
        if matches!(offset, 0x08 | 0x0C | 0x14) {
            self.usart_listen(n);
        }
        if before != self.usart[n].idle_level() {
            self.gpio_apply_signal(Signal::UsartTx(n as u8));
            self.pump(mem);
        }
        self.usart_kick(mem, n);
    }
}
