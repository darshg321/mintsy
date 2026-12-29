//! The two SPI controllers, ARM PL022 (4.4 of the datasheet), as masters. As a slave the chip hears nothing, which is reported.
use crate::clocks;
use crate::gpio::function;
use crate::soc::{Soc, slot};
use crate::time::NEVER;
use board::PinId;
use cortexm::Cycles;
use std::collections::VecDeque;

const DEPTH: usize = 8;
/// Interrupts: overrun, receive timeout, receive, transmit.
const OVERRUN: u32 = 1;
const TIMEOUT: u32 = 2;

/// RX, CSn, SCK and TX repeat every four pads (table 279).
const fn pads(spi: usize, role: usize) -> u64 {
    let mut mask = 0;
    let mut pad = role;
    while pad < 30 {
        if (pad / 8) % 2 == spi {
            mask |= 1 << pad;
        }
        pad += 4;
    }
    mask
}

#[derive(Debug, Default)]
pub(crate) struct Spi {
    control: [u32; 2],
    prescale: u32,
    mask: u32,
    raised: u32,
    dma: u32,
    tx: VecDeque<u16>,
    rx: VecDeque<u16>,
    /// The frame on the wires, and when it is over.
    frame: Option<(u16, Cycles)>,
    quiet_at: Cycles,
    selected: bool,
}

impl Spi {
    pub fn new() -> Self {
        Self { quiet_at: NEVER, ..Self::default() }
    }
    fn bits(&self) -> u32 {
        (self.control[0] & 15) + 1
    }
    fn is_on(&self) -> bool {
        self.control[1] & 2 != 0
    }
    /// clk_peri cycles per bit: CPSDVSR * (1 + SCR).
    fn divider(&self) -> u32 {
        self.prescale.max(2) * ((self.control[0] >> 8 & 0xFF) + 1)
    }
    /// SPO and SPH.
    fn mode(&self) -> u8 {
        let (polarity, phase) = ((self.control[0] >> 6) & 1, (self.control[0] >> 7) & 1);
        (polarity * 2 + phase) as u8
    }
    fn raw(&self) -> u32 {
        self.raised | u32::from(self.rx.len() >= DEPTH / 2) << 2 | u32::from(self.tx.len() <= DEPTH / 2) << 3
    }
    pub fn irq(&self) -> bool {
        self.raw() & self.mask != 0
    }
}

impl Soc {
    fn spi_pin(&self, index: usize, role: usize) -> Option<PinId> {
        self.gpio_pin(pads(index, role) & self.gpio.selected(function::SPI))
    }

    /// The clock rests at SPO, the select line is active low.
    fn spi_lines(&mut self, index: usize) {
        let spi = &self.spi[index];
        let master = spi.is_on() && spi.control[1] & 4 == 0;
        let outputs = pads(index, 1) | pads(index, 2) | pads(index, 3);
        let mut levels = if spi.selected { 0 } else { pads(index, 1) };
        if spi.control[0] & 0x40 != 0 {
            levels |= pads(index, 2);
        }
        let set = |word: &mut u64, on: bool, value: u64| *word = *word & !outputs | if on { value } else { 0 };
        set(&mut self.gpio.oe[function::SPI], master, outputs);
        set(&mut self.gpio.out[function::SPI], master, levels);
        self.gpio_update();
    }

    fn spi_go(&mut self, index: usize) {
        let peri = self.clocks.hz(clocks::PERI);
        let (now, sys) = (self.now, self.line.hz() as f64);
        let spi = &mut self.spi[index];
        if spi.frame.is_none() && spi.is_on() && peri > 0.0 && !spi.tx.is_empty() {
            if spi.control[1] & 4 != 0 {
                self.complain("SPI slave", "an SPI controller is a slave, which is not simulated: it hears nothing");
                return;
            }
            let value = spi.tx.pop_front().unwrap_or(0);
            let cycles = f64::from(spi.bits() * spi.divider()) / peri * sys;
            spi.frame = Some((value, now + (cycles.round() as Cycles).max(1)));
            if !std::mem::replace(&mut spi.selected, true) {
                self.spi_lines(index);
            }
        }
        self.spi_schedule(index);
    }
    fn spi_schedule(&mut self, index: usize) {
        let spi = &self.spi[index];
        self.set_due(slot::SPI + index, spi.frame.map_or(NEVER, |(_, at)| at).min(spi.quiet_at));
    }

    pub(crate) fn spi_event(&mut self, index: usize) {
        let now = self.now;
        if self.spi[index].quiet_at <= now {
            self.spi[index].quiet_at = NEVER;
            if !self.spi[index].rx.is_empty() {
                self.spi[index].raised |= TIMEOUT;
            }
        }
        if let Some((value, _)) = self.spi[index].frame.filter(|(_, at)| *at <= now) {
            let got = self.spi_shift(index, value);
            let bit = self.spi[index].divider();
            let peri = self.clocks.hz(clocks::PERI).max(1.0);
            let sys = self.line.hz() as f64;
            let spi = &mut self.spi[index];
            spi.frame = None;
            if spi.rx.len() < DEPTH {
                spi.rx.push_back(got);
            } else {
                spi.raised |= OVERRUN;
            }
            // RTIM: something waits, and nothing happened for 32 bits (4.4.3.5)
            spi.quiet_at = now + (32.0 * f64::from(bit) / peri * sys) as Cycles;
            // with SPH = 0 the select line goes up between frames, otherwise only when there is nothing more to send (4.4.3.11)
            if spi.tx.is_empty() || spi.control[0] & 0x80 == 0 {
                spi.selected = false;
                self.spi_lines(index);
            }
        }
        self.spi_go(index);
        self.dma_poke();
        self.irq_changed();
    }

    /// Puts a frame on the wires, byte by byte, when it is over.
    fn spi_shift(&mut self, index: usize, value: u16) -> u16 {
        let spi = &self.spi[index];
        let (bits, mode, loops) = (spi.bits(), spi.mode(), spi.control[1] & 1 != 0);
        if loops {
            return value & (u16::MAX >> (16 - bits));
        }
        if !matches!(bits, 8 | 16) {
            self.complain(
                "SPI frames",
                &format!("SPI frames of {bits} bits are not simulated, only 8 and 16: the other side hears whole bytes"),
            );
        }
        self.at_board();
        let hz = (self.clocks.hz(clocks::PERI) / f64::from(self.spi[index].divider())) as u32;
        let [rx, sck, tx] = [0, 2, 3].map(|role| self.spi_pin(index, role));
        let mut got = 0;
        for byte in (0..bits.div_ceil(8)).rev() {
            got = got << 8 | u16::from(self.fabric.spi_transfer(sck, tx, rx, (value >> (byte * 8)) as u8, hz, mode));
        }
        self.pump();
        got & (u16::MAX >> (16 - bits))
    }

    pub(crate) fn spi_wants(&self, index: usize, transmit: bool) -> bool {
        let spi = &self.spi[index];
        if transmit { spi.dma & 2 != 0 && spi.tx.len() < DEPTH } else { spi.dma & 1 != 0 && !spi.rx.is_empty() }
    }

    pub(crate) fn spi_read(&mut self, index: usize, offset: u32) -> u32 {
        let spi = &mut self.spi[index];
        match offset {
            0x00 | 0x04 => spi.control[offset as usize / 4],
            0x08 => {
                let value = spi.rx.pop_front().unwrap_or(0);
                self.irq_changed();
                value.into()
            }
            // TFE, TNF, RNE, RFF, BSY
            0x0C => {
                u32::from(spi.tx.is_empty())
                    | u32::from(spi.tx.len() < DEPTH) << 1
                    | u32::from(!spi.rx.is_empty()) << 2
                    | u32::from(spi.rx.len() == DEPTH) << 3
                    | u32::from(spi.frame.is_some() || !spi.tx.is_empty()) << 4
            }
            0x10 => spi.prescale,
            0x14 => spi.mask,
            0x18 => spi.raw(),
            0x1C => spi.raw() & spi.mask,
            0x24 => spi.dma,
            0xFE0..=0xFFC => [0x22, 0x10, 0x34, 0x00, 0x0D, 0xF0, 0x05, 0xB1][(offset as usize - 0xFE0) / 4],
            _ => 0,
        }
    }

    pub(crate) fn spi_write(&mut self, index: usize, offset: u32, value: u32) {
        let spi = &mut self.spi[index];
        match offset {
            0x00 => spi.control[0] = value & 0xFFFF,
            0x04 => spi.control[1] = value & 15,
            0x08 if spi.tx.len() < DEPTH => spi.tx.push_back(value as u16),
            0x10 => spi.prescale = value & 0xFE,
            0x14 => spi.mask = value & 15,
            0x20 => spi.raised &= !value,
            0x24 => spi.dma = value & 3,
            _ => {}
        }
        if offset <= 0x04 {
            self.spi_lines(index);
        }
        self.spi_go(index);
        self.dma_poke();
        self.irq_changed();
    }
    pub(crate) fn spi_reset(&mut self, index: usize) {
        self.spi[index] = Spi::new();
        self.spi_lines(index);
        self.spi_schedule(index);
        self.irq_changed();
    }
    /// See `Bus::steady`.
    pub(crate) fn spi_steady(&self, index: usize, offset: u32) -> Cycles {
        if offset == 0x08 { 0 } else { self.due(slot::SPI + index) }
    }
}
