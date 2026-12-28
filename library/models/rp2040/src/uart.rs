//! The two UARTs, ARM PL011 (4.2 of the datasheet). Characters go over the board in one piece, when they are over.
use crate::clocks;
use crate::gpio::function;
use crate::soc::{Soc, slot};
use crate::time::NEVER;
use board::SerialByte;
use cortexm::Cycles;
use std::collections::VecDeque;

const DEPTH: usize = 32;

// UARTFR
const BUSY: u32 = 1 << 3;
const RXFE: u32 = 1 << 4;
const TXFF: u32 = 1 << 5;
const RXFF: u32 = 1 << 6;
const TXFE: u32 = 1 << 7;
// UARTLCR_H
const PEN: u32 = 1 << 1;
const EPS: u32 = 1 << 2;
const STP2: u32 = 1 << 3;
const FEN: u32 = 1 << 4;
// UARTCR
const UARTEN: u32 = 1;
const LBE: u32 = 1 << 7;
const TXE: u32 = 1 << 8;
const RXE: u32 = 1 << 9;
// interrupts, and the error bits of UARTDR four below them
const RX: u32 = 1 << 4;
const TX: u32 = 1 << 5;
const TIMEOUT: u32 = 1 << 6;
const FRAMING: u32 = 1 << 7;
const PARITY: u32 = 1 << 8;
const OVERRUN: u32 = 1 << 10;

/// Pads by what the UART has on them: TX, RX, CTS, RTS repeat every four pads (table 279).
const fn pads(uart: usize, role: usize) -> u64 {
    let mut mask = 0;
    let mut pad = role;
    while pad < 30 {
        if matches!(pad, 4..12 | 20..28) == (uart == 1) {
            mask |= 1 << pad;
        }
        pad += 4;
    }
    mask
}

#[derive(Debug, Default)]
pub(crate) struct Uart {
    divisor: [u32; 2],
    line: u32,
    ctrl: u32,
    levels: u32,
    mask: u32,
    raised: u32,
    dma: u32,
    errors: u32,
    tx: VecDeque<u8>,
    /// Characters with their error bits.
    rx: VecDeque<u32>,
    /// The character on its way out, and when it is over.
    sending: Option<(u8, Cycles)>,
    quiet_at: Cycles,
}

impl Uart {
    pub fn new() -> Self {
        Self { ctrl: 0x300, levels: 0x12, quiet_at: NEVER, ..Self::default() }
    }
    fn depth(&self) -> usize {
        if self.line & FEN != 0 { DEPTH } else { 1 }
    }
    /// Characters at which a FIFO calls: 1/8, 1/4, 1/2, 3/4, 7/8 (UARTIFLS).
    fn level(&self, field: u32) -> usize {
        if self.line & FEN == 0 {
            return 1;
        }
        [4, 8, 16, 24, 28, 28, 28, 28][(field & 7) as usize]
    }
    pub fn irq(&self) -> bool {
        self.raised & self.mask != 0
    }
    /// 4.2.7.1: peripheral clock / (16 * divisor), the divisor in 1/64.
    fn baud(&self, clock: f64) -> u32 {
        let divisor = f64::from((self.divisor[0] << 6 | self.divisor[1]).max(64)) / 64.0;
        (clock / 16.0 / divisor).round() as u32
    }
    fn character(&self, value: u8, baud: u32) -> SerialByte {
        let parity = self.line & PEN != 0;
        SerialByte {
            two_stop_bits: self.line & STP2 != 0,
            even_parity: parity && self.line & EPS != 0,
            odd_parity: parity && self.line & EPS == 0,
            ..SerialByte::new(value, baud)
        }
    }
}

impl Soc {
    fn uart_baud(&self, index: usize) -> u32 {
        self.uart[index].baud(self.clocks.hz(clocks::PERI))
    }

    /// TX rests high as long as the UART is on; without RTS control RTS is high too.
    fn uart_lines(&mut self, index: usize) {
        let on = self.uart[index].ctrl & (UARTEN | TXE) == UARTEN | TXE;
        let mask = pads(index, 0) | pads(index, 3);
        self.gpio.oe[function::UART] |= mask;
        let word = &mut self.gpio.out[function::UART];
        *word |= mask;
        let broken = on && self.uart[index].line & 1 != 0;
        if broken {
            *word &= !pads(index, 0); // a break
        }
        if self.uart[index].ctrl & (1 << 11) != 0 {
            *word &= !pads(index, 3); // RTS is active low
        }
        self.gpio_update();
    }

    fn uart_go(&mut self, index: usize) {
        let baud = self.uart_baud(index);
        let (now, hz) = (self.now, self.line.hz());
        let uart = &mut self.uart[index];
        if uart.sending.is_none() && uart.ctrl & (UARTEN | TXE) == UARTEN | TXE && baud > 0 {
            if let Some(value) = uart.tx.pop_front() {
                let length = uart.character(value, baud).duration();
                let cycles = (u128::from(length) * u128::from(hz) / 1_000_000_000) as Cycles;
                uart.sending = Some((value, now + cycles.max(1)));
                // the level is passed on the way down (4.2.6.3)
                if uart.tx.len() == uart.level(uart.levels) || uart.line & FEN == 0 {
                    uart.raised |= TX;
                }
            }
        }
        self.uart_schedule(index);
    }
    fn uart_schedule(&mut self, index: usize) {
        let uart = &self.uart[index];
        let sent = uart.sending.map_or(NEVER, |(_, at)| at);
        self.set_due(slot::UART + index, sent.min(uart.quiet_at));
    }

    pub(crate) fn uart_event(&mut self, index: usize) {
        let baud = self.uart_baud(index);
        let now = self.now;
        if self.uart[index].quiet_at <= now {
            self.uart[index].quiet_at = NEVER;
            if !self.uart[index].rx.is_empty() {
                self.uart[index].raised |= TIMEOUT;
            }
        }
        if let Some((value, _)) = self.uart[index].sending.filter(|(_, at)| *at <= now) {
            self.uart[index].sending = None;
            let byte = self.uart[index].character(value, baud);
            if self.uart[index].ctrl & LBE != 0 {
                self.uart_heard(index, byte);
            } else {
                self.gpio_send(pads(index, 0) & self.gpio.selected(function::UART), byte);
            }
        }
        self.uart_go(index);
        self.dma_poke();
        self.irq_changed();
    }

    /// A character arrived at a pad.
    pub(crate) fn uart_pad(&mut self, pad: usize, byte: SerialByte) {
        let bit = 1_u64 << pad;
        if self.gpio.selected(function::UART) & bit == 0 {
            return;
        }
        let byte = SerialByte { inverted: byte.inverted != self.gpio_input_inverted(pad), ..byte };
        for index in 0..2 {
            if pads(index, 1) & bit != 0 && self.uart[index].ctrl & LBE == 0 {
                self.uart_heard(index, byte);
            }
        }
    }

    fn uart_heard(&mut self, index: usize, byte: SerialByte) {
        let baud = self.uart_baud(index);
        let hz = self.line.hz();
        let now = self.now;
        let uart = &mut self.uart[index];
        if uart.ctrl & (UARTEN | RXE) != UARTEN | RXE || baud == 0 {
            return;
        }
        let expected = uart.character(byte.value, byte.baud);
        let mut item = match byte.heard_at(baud, false) {
            Some(_)
                if byte.matches(baud, false)
                    && (byte.even_parity, byte.odd_parity) == (expected.even_parity, expected.odd_parity) =>
            {
                byte.value.into()
            }
            Some(value) if !byte.matches(baud, false) => u32::from(value) | FRAMING << 1,
            Some(value) => u32::from(value) | PARITY << 1,
            None => FRAMING << 1,
        };
        if uart.line >> 5 & 3 != 3 {
            item &= !0x80; // 7 bits; shorter ones are as rare as they are ambiguous
        }
        uart.raised |= (item >> 1) & (FRAMING | PARITY);
        if uart.rx.len() >= uart.depth() {
            uart.raised |= OVERRUN;
            uart.errors |= 8;
        } else {
            uart.rx.push_back(item);
        }
        if uart.rx.len() >= uart.level(uart.levels >> 3) {
            uart.raised |= RX;
        }
        uart.quiet_at = now + 32 * hz / u64::from(baud);
        self.uart_schedule(index);
        self.dma_poke();
        self.irq_changed();
    }

    pub(crate) fn uart_wants(&self, index: usize, transmit: bool) -> bool {
        let uart = &self.uart[index];
        if transmit { uart.dma & 2 != 0 && uart.tx.len() < uart.depth() } else { uart.dma & 1 != 0 && !uart.rx.is_empty() }
    }

    pub(crate) fn uart_read(&mut self, index: usize, offset: u32) -> u32 {
        let uart = &mut self.uart[index];
        match offset {
            0x00 => {
                let value = uart.rx.pop_front();
                if uart.rx.len() < uart.level(uart.levels >> 3) {
                    uart.raised &= !RX;
                }
                if uart.rx.is_empty() {
                    uart.raised &= !TIMEOUT;
                }
                self.irq_changed();
                // the four error bits lie above the character
                value.map_or(0, |item| item & 0xFF | item >> 1 & 0xF00)
            }
            0x04 => uart.errors,
            0x18 => {
                let flag = |on: bool, bit: u32| if on { bit } else { 0 };
                flag(uart.sending.is_some() || !uart.tx.is_empty(), BUSY)
                    | flag(uart.rx.is_empty(), RXFE)
                    | flag(uart.tx.len() >= uart.depth(), TXFF)
                    | flag(uart.rx.len() >= uart.depth(), RXFF)
                    | flag(uart.tx.is_empty(), TXFE)
                    | 1 // CTS
            }
            0x24 | 0x28 => uart.divisor[usize::from(offset == 0x28)],
            0x2C => uart.line,
            0x30 => uart.ctrl,
            0x34 => uart.levels,
            0x38 => uart.mask,
            0x3C => uart.raised,
            0x40 => uart.raised & uart.mask,
            0x48 => uart.dma,
            // UARTPERIPHID and UARTPCELLID
            0xFE0..=0xFFC => [0x11, 0x10, 0x34, 0x00, 0x0D, 0xF0, 0x05, 0xB1][(offset as usize - 0xFE0) / 4],
            _ => 0,
        }
    }

    pub(crate) fn uart_write(&mut self, index: usize, offset: u32, value: u32) {
        let uart = &mut self.uart[index];
        match offset {
            0x00 => {
                if uart.tx.len() < uart.depth() {
                    uart.tx.push_back(value as u8);
                }
                if uart.tx.len() > uart.level(uart.levels) || uart.line & FEN == 0 {
                    uart.raised &= !TX;
                }
            }
            0x04 => uart.errors = 0,
            0x24 => uart.divisor[0] = value & 0xFFFF,
            0x28 => uart.divisor[1] = value & 0x3F,
            0x2C => uart.line = value & 0xFF,
            0x30 => uart.ctrl = value & 0xFF87,
            0x34 => uart.levels = value & 0x3F,
            0x38 => uart.mask = value & 0x7FF,
            0x44 => uart.raised &= !value,
            0x48 => uart.dma = value & 7,
            _ => {}
        }
        if matches!(offset, 0x2C | 0x30) {
            self.uart_lines(index);
        }
        self.uart_go(index);
        self.dma_poke();
        self.irq_changed();
    }

    pub(crate) fn uart_reset(&mut self, index: usize) {
        self.uart[index] = Uart::new();
        self.uart_lines(index);
        self.uart_schedule(index);
        self.irq_changed();
    }
    /// See `Bus::steady`.
    pub(crate) fn uart_steady(&self, index: usize, offset: u32) -> Cycles {
        if offset == 0 { 0 } else { self.due(slot::UART + index) }
    }
}
