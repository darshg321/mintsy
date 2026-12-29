//! The DMA controller: twelve channels that share one read and one write port (2.5 of the datasheet).
//!
//! One transfer per cycle, more where the bus takes longer. Not simulated: the few cycles that transfers lie in the FIFOs
//! between the two ports, and so a peripheral that is asked for more than it announced.
use crate::soc::{Soc, slot};
use crate::time::{NEVER, Ticker};
use cortexm::{BusError, Cycles, Memory, Width};

pub(crate) const CHANNELS: usize = 12;
/// From a request to the transfer: the credit scheme of 2.5.3.2 takes a few cycles.
const LATENCY: Cycles = 3;

/// DREQ numbers (table 120).
pub(crate) mod request {
    pub const SPI0: usize = 16;
    pub const UART0: usize = 20;
    pub const PWM: usize = 24;
    pub const I2C0: usize = 32;
    pub const ADC: usize = 36;
    pub const XIP_STREAM: usize = 37;
    pub const XIP_SSITX: usize = 38;
    pub const XIP_SSIRX: usize = 39;
    pub const TIMER0: usize = 0x3B;
    pub const PERMANENT: usize = 0x3F;
}

// CHx_CTRL
const EN: u32 = 1;
const HIGH_PRIORITY: u32 = 1 << 1;
const INCR_READ: u32 = 1 << 4;
const INCR_WRITE: u32 = 1 << 5;
const RING_WRITE: u32 = 1 << 10;
const IRQ_QUIET: u32 = 1 << 21;
const BSWAP: u32 = 1 << 22;
const SNIFF: u32 = 1 << 23;
const BUSY: u32 = 1 << 24;
const WRITE_ERROR: u32 = 1 << 29;
const READ_ERROR: u32 = 1 << 30;

#[derive(Debug, Clone, Copy, Default)]
struct Channel {
    read: u32,
    write: u32,
    /// Transfers left, and how many the next run has.
    left: u32,
    reload: u32,
    ctrl: u32,
    busy: bool,
}

impl Channel {
    fn request(&self) -> usize {
        ((self.ctrl >> 15) & 63) as usize
    }
    fn width(&self) -> Width {
        match (self.ctrl >> 2) & 3 {
            0 => Width::Byte,
            1 => Width::Half,
            _ => Width::Word,
        }
    }
    /// The next address, inside of the ring if there is one (2.5.1.1).
    fn step(&self, address: u32, is_write: bool) -> u32 {
        if self.ctrl & (if is_write { INCR_WRITE } else { INCR_READ }) == 0 {
            return address;
        }
        let next = address.wrapping_add(self.width().bytes());
        let ring = (self.ctrl >> 6) & 15;
        if ring == 0 || (self.ctrl & RING_WRITE != 0) != is_write {
            return next;
        }
        let mask = (1 << ring) - 1;
        address & !mask | next & mask
    }
}

#[derive(Debug)]
pub(crate) struct Dma {
    channels: [Channel; CHANNELS],
    raised: u32,
    enable: [u32; 2],
    force: [u32; 2],
    timers: [u32; 4],
    tickers: [Ticker; 4],
    /// Requests of the pacing timers that were served.
    served: [u64; 4],
    /// Peripherals that ask once, with a pulse: the wraps of the PWM.
    pulses: u64,
    sniff_ctrl: u32,
    sniff: u32,
    /// Who had its turn last.
    last: usize,
    free_at: Cycles,
}

impl Dma {
    pub fn new() -> Self {
        Self {
            channels: std::array::from_fn(|index| Channel { ctrl: (index as u32) << 11, ..Channel::default() }),
            raised: 0,
            enable: [0; 2],
            force: [0; 2],
            timers: [0; 4],
            tickers: [Ticker::STOPPED; 4],
            served: [0; 4],
            pulses: 0,
            sniff_ctrl: 0,
            sniff: 0,
            last: 0,
            free_at: 0,
        }
    }
    pub fn irq(&self, line: usize) -> bool {
        self.raised & self.enable[line] | self.force[line] != 0
    }
    pub fn is_busy(&self) -> bool {
        self.channels.iter().any(|channel| channel.busy && channel.ctrl & EN != 0)
    }

    /// One step of the checksum in 2.5.5.2.
    fn sniff(&mut self, value: u32, width: Width) {
        let bytes = width.bytes() as usize;
        let value = match width {
            Width::Half if self.sniff_ctrl & (1 << 9) != 0 => value.swap_bytes() >> 16,
            Width::Word if self.sniff_ctrl & (1 << 9) != 0 => value.swap_bytes(),
            _ => value,
        };
        let calc = (self.sniff_ctrl >> 5) & 15;
        let reflect = |byte: u8| if calc & 1 != 0 { byte.reverse_bits() } else { byte };
        match calc {
            0 | 1 => {
                for byte in value.to_le_bytes().into_iter().take(bytes) {
                    self.sniff ^= u32::from(reflect(byte)) << 24;
                    for _ in 0..8 {
                        self.sniff = (self.sniff << 1) ^ if self.sniff >> 31 != 0 { 0x04C1_1DB7 } else { 0 };
                    }
                }
            }
            2 | 3 => {
                let mut crc = self.sniff as u16;
                for byte in value.to_le_bytes().into_iter().take(bytes) {
                    crc ^= u16::from(reflect(byte)) << 8;
                    for _ in 0..8 {
                        crc = (crc << 1) ^ if crc >> 15 != 0 { 0x1021 } else { 0 };
                    }
                }
                self.sniff = crc.into();
            }
            14 => self.sniff ^= value.count_ones() & 1,
            15 => self.sniff = self.sniff.wrapping_add(value),
            _ => {}
        }
    }
    fn sniffed(&self) -> u32 {
        let value = if self.sniff_ctrl & (1 << 10) != 0 { self.sniff.reverse_bits() } else { self.sniff };
        if self.sniff_ctrl & (1 << 11) != 0 { !value } else { value }
    }
}

impl Soc {
    /// Whether a peripheral wants to be served.
    fn dma_wants(&self, number: usize) -> bool {
        match number {
            0..16 => self.pio_wants(number / 8, number % 8),
            16..20 => self.spi_wants((number - request::SPI0) / 2, number.is_multiple_of(2)),
            20..24 => self.uart_wants((number - request::UART0) / 2, number.is_multiple_of(2)),
            32..36 => self.i2c_wants((number - request::I2C0) / 2, number.is_multiple_of(2)),
            request::ADC => self.adc_wants(),
            request::XIP_STREAM => self.xip_stream_wants(),
            request::XIP_SSITX => self.ssi_wants(true),
            request::XIP_SSIRX => self.ssi_wants(false),
            request::TIMER0..request::PERMANENT => {
                let timer = number - request::TIMER0;
                self.dma.tickers[timer].count(self.now) > self.dma.served[timer]
            }
            request::PERMANENT => true,
            _ => (self.dma.pulses >> number) & 1 != 0,
        }
    }

    /// Whether a channel waits for this request.
    pub(crate) fn dma_hears(&self, number: usize) -> bool {
        self.dma.channels.iter().any(|channel| channel.busy && channel.request() == number)
    }

    /// Something that a channel may wait for has changed.
    #[inline]
    pub(crate) fn dma_poke(&mut self) {
        if self.dma.is_busy() {
            let at = (self.now + LATENCY).max(self.dma.free_at);
            if at < self.due(slot::DMA) {
                self.set_due(slot::DMA, at);
            }
        }
    }
    pub(crate) fn dma_pulse(&mut self, number: usize) {
        self.dma.pulses |= 1 << number;
        self.dma_poke();
    }

    /// The channel whose turn it is: high priority first, then in a circle.
    fn dma_pick(&self) -> Option<usize> {
        let ready = |index: &usize| {
            let channel = &self.dma.channels[*index];
            channel.busy && channel.ctrl & EN != 0 && (channel.left == 0 || self.dma_wants(channel.request()))
        };
        let circle = || (1..=CHANNELS).map(|step| (self.dma.last + step) % CHANNELS).filter(ready);
        circle().find(|index| self.dma.channels[*index].ctrl & HIGH_PRIORITY != 0).or_else(|| circle().next())
    }

    /// When a channel goes on that waits for a pacing timer. The others are told by `dma_poke`.
    fn dma_timed(&self) -> Cycles {
        let waiting = self.dma.channels.iter().filter(|channel| channel.busy && channel.ctrl & EN != 0);
        let next = waiting.map(|channel| match channel.request() {
            number @ request::TIMER0..request::PERMANENT => {
                let timer = number - request::TIMER0;
                self.dma.tickers[timer].when(self.dma.served[timer] + 1)
            }
            _ => NEVER,
        });
        next.min().unwrap_or(NEVER)
    }

    pub(crate) fn dma_event(&mut self, mem: &mut Memory, limit: Cycles) {
        loop {
            let Some(index) = self.dma_pick() else {
                let next = self.dma_timed();
                self.set_due(slot::DMA, next);
                return;
            };
            self.dma.last = index;
            let took = if self.dma.channels[index].left == 0 { 1 } else { self.dma_transfer(mem, index) };
            if self.dma.channels[index].left == 0 && self.dma.channels[index].busy {
                self.dma_finish(index);
            }
            let next = self.now + took;
            self.dma.free_at = next;
            if next > limit.min(self.due_without(slot::DMA)) {
                self.set_due(slot::DMA, next);
                return;
            }
            self.now = next;
        }
    }

    /// Moves one item; returns how long that takes.
    fn dma_transfer(&mut self, mem: &mut Memory, index: usize) -> Cycles {
        let channel = self.dma.channels[index];
        let (width, number) = (channel.width(), channel.request());
        match number {
            request::TIMER0..request::PERMANENT => {
                // requests that nobody could serve in time do not pile up
                let timer = number - request::TIMER0;
                self.dma.served[timer] = self.dma.tickers[timer].count(self.now);
            }
            request::PWM..request::I2C0 => self.dma.pulses &= !(1 << number),
            _ => {}
        }
        let (value, read_time) = match self.master_read(mem, channel.read, width) {
            Ok(found) => found,
            Err(BusError) => return self.dma_fail(index, READ_ERROR, channel.read),
        };
        if channel.ctrl & SNIFF != 0 && self.dma.sniff_ctrl & 1 != 0 && (self.dma.sniff_ctrl >> 1) & 15 == index as u32 {
            self.dma.sniff(value, width);
        }
        let value = match width {
            Width::Half if channel.ctrl & BSWAP != 0 => value.swap_bytes() >> 16,
            Width::Word if channel.ctrl & BSWAP != 0 => value.swap_bytes(),
            _ => value,
        };
        let Ok(write_time) = self.master_write(mem, channel.write, width, value) else {
            return self.dma_fail(index, WRITE_ERROR, channel.write);
        };
        let channel = &mut self.dma.channels[index];
        (channel.read, channel.write) = (channel.step(channel.read, false), channel.step(channel.write, true));
        channel.left = channel.left.saturating_sub(1);
        read_time.max(write_time)
    }

    fn dma_fail(&mut self, index: usize, error: u32, address: u32) -> Cycles {
        let channel = &mut self.dma.channels[index];
        channel.ctrl = (channel.ctrl | error) & !EN; // it stays busy and does nothing any more
        let what = if error == READ_ERROR { "read from" } else { "wrote to" };
        self.complain(
            &format!("DMA {index}"),
            &format!("DMA channel {index} {what} {address:#010x}, where nothing answers, and stopped"),
        );
        1
    }

    fn dma_finish(&mut self, index: usize) {
        let channel = &mut self.dma.channels[index];
        channel.busy = false;
        let ctrl = channel.ctrl;
        if ctrl & IRQ_QUIET == 0 {
            self.dma.raised |= 1 << index;
            self.irq_changed();
        }
        let next = ((ctrl >> 11) & 15) as usize;
        if next != index && next < CHANNELS {
            self.dma_start(next);
        }
        self.dma_bound();
    }

    fn dma_start(&mut self, index: usize) {
        let channel = &mut self.dma.channels[index];
        if channel.ctrl & EN == 0 || channel.busy {
            return;
        }
        (channel.busy, channel.left) = (true, channel.reload);
        self.dma_poke();
        self.dma_bound();
    }

    /// The earliest moment at which a channel can raise its interrupt: it moves no more than one item per cycle. The cores
    /// must not run past it.
    pub(crate) fn dma_bound(&mut self) {
        let heard = self.dma.enable[0] | self.dma.enable[1];
        let bound = |(index, channel): (usize, &Channel)| {
            let may = channel.busy && channel.ctrl & (EN | IRQ_QUIET) == EN && (heard >> index) & 1 != 0;
            may.then(|| self.now + Cycles::from(channel.left).max(1))
        };
        let next = self.dma.channels.iter().enumerate().filter_map(bound).min().unwrap_or(NEVER);
        self.set_due(slot::DMA_BOUND, next);
    }

    fn dma_timer(&mut self, index: usize) {
        let (x, y) = (self.dma.timers[index] >> 16, self.dma.timers[index] & 0xFFFF);
        let rate = if y == 0 { 0 } else { x };
        self.dma.tickers[index].set_rate(self.now, rate.into(), y.into());
        self.dma.served[index] = self.dma.tickers[index].count(self.now);
        self.dma_poke();
    }

    pub(crate) fn dma_read(&self, offset: u32) -> u32 {
        let dma = &self.dma;
        if offset < 0x40 * CHANNELS as u32 {
            let channel = &dma.channels[(offset / 0x40) as usize];
            return match REGISTERS[((offset >> 2) & 15) as usize] {
                Register::Read => channel.read,
                Register::Write => channel.write,
                Register::Count => channel.left,
                Register::Control => {
                    let errors = channel.ctrl & (READ_ERROR | WRITE_ERROR);
                    channel.ctrl | if channel.busy { BUSY } else { 0 } | if errors != 0 { 1 << 31 } else { 0 }
                }
            };
        }
        let line = usize::from(offset > 0x410);
        match offset {
            0x400 => dma.raised,
            0x404 | 0x414 => dma.enable[line],
            0x408 | 0x418 => dma.force[line],
            0x40C | 0x41C => dma.raised & dma.enable[line] | dma.force[line],
            0x420..=0x42C => dma.timers[(offset as usize - 0x420) / 4],
            0x434 => dma.sniff_ctrl,
            0x438 => dma.sniffed(),
            0x448 => CHANNELS as u32,
            // CHx_DBG_TCR
            0x800..=0xAFF if offset & 0x3F == 4 => dma.channels[(offset as usize - 0x800) / 0x40].reload,
            _ => 0,
        }
    }

    pub(crate) fn dma_write(&mut self, offset: u32, value: u32) {
        if offset < 0x40 * CHANNELS as u32 {
            return self.dma_write_channel((offset / 0x40) as usize, (offset >> 2) & 15, value);
        }
        let line = usize::from(offset > 0x410);
        match offset {
            0x400 | 0x40C | 0x41C => self.dma.raised &= !value,
            0x404 | 0x414 => {
                self.dma.enable[line] = value & 0xFFFF;
                self.dma_bound();
            }
            0x408 | 0x418 => self.dma.force[line] = value & 0xFFFF,
            0x420..=0x42C => {
                let index = (offset as usize - 0x420) / 4;
                self.dma.timers[index] = value;
                self.dma_timer(index);
            }
            0x430 => {
                for index in (0..CHANNELS).filter(|index| (value >> index) & 1 != 0) {
                    self.dma_start(index);
                }
            }
            0x434 => self.dma.sniff_ctrl = value & 0xFFF,
            0x438 => self.dma.sniff = value,
            0x444 => {
                for (index, channel) in self.dma.channels.iter_mut().enumerate() {
                    channel.busy &= (value >> index) & 1 == 0;
                }
                self.dma_bound();
            }
            _ => {}
        }
        self.irq_changed();
    }

    fn dma_write_channel(&mut self, index: usize, register: u32, value: u32) {
        let channel = &mut self.dma.channels[index];
        match REGISTERS[register as usize] {
            Register::Read => channel.read = value,
            Register::Write => channel.write = value,
            Register::Count => channel.reload = value,
            Register::Control => {
                let errors = channel.ctrl & !value & (READ_ERROR | WRITE_ERROR);
                channel.ctrl = value & 0x00FF_FFFF | errors;
            }
        }
        if register % 4 == 3 {
            if value != 0 {
                self.dma_start(index);
            } else if self.dma.channels[index].ctrl & IRQ_QUIET != 0 {
                // a null trigger ends a list of control blocks (2.5.2.3)
                self.dma.raised |= 1 << index;
                self.irq_changed();
            }
        }
        self.dma_poke(); // EN may have let it go on
        self.dma_bound();
    }

    /// See `Bus::steady`: until the engine moves again.
    pub(crate) fn dma_steady(&self) -> Cycles {
        self.due(slot::DMA)
    }
}

#[derive(Debug, Clone, Copy)]
enum Register {
    Read,
    Write,
    Count,
    Control,
}

/// The four registers of a channel in four orders; the last of each four triggers (2.5.2.1).
const REGISTERS: [Register; 16] = {
    use Register::{Control as C, Count as T, Read as R, Write as W};
    [R, W, T, C, C, R, W, T, C, T, R, W, C, W, T, R]
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums_of_123456789() {
        // the check values of the CRC catalogue: CRC-32/MPEG-2, CRC-32 (reflected, inverted), CRC-16/CCITT-FALSE
        let run = |calc: u32, seed: u32| {
            let mut dma = Dma::new();
            (dma.sniff_ctrl, dma.sniff) = (calc, seed);
            for byte in b"123456789" {
                dma.sniff((*byte).into(), Width::Byte);
            }
            dma.sniffed()
        };
        assert_eq!(run(0, u32::MAX), 0x0376_E6E7);
        assert_eq!(run((1 << 5) | (3 << 10), u32::MAX), 0xCBF4_3926);
        assert_eq!(run(2 << 5, 0xFFFF), 0x29B1);
        assert_eq!(run(15 << 5, 0), 477);
    }

    #[test]
    fn rings_wrap_only_their_own_side() {
        let channel = Channel { ctrl: (2 << 2) | INCR_READ | INCR_WRITE | (4 << 6), ..Channel::default() };
        assert_eq!(channel.step(0x2000_000C, false), 0x2000_0000);
        assert_eq!(channel.step(0x2000_000C, true), 0x2000_0010);
    }
}
