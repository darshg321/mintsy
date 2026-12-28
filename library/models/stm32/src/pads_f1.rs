//! Pads of the F1 (RM0008 chapter 9): two configuration registers instead of six, and no function numbers. Every peripheral is wired to
//! fixed pads, which `AFIO_MAPR` can swap for others; of several at one pad the one that is switched on has it. What a pad does with its
//! net is the business of `gpio`, which gets the configuration translated.
use crate::chip::{Candidate, Family, Unit};
use crate::gpio::{MODE_ALTERNATE, MODE_ANALOG, MODE_INPUT, MODE_OUTPUT};
use crate::signal::Signal;
use crate::soc::Soc;
use board::{Kind, Severity};
use cortexm::Memory;

/// Pads of the debug port as (port, pin, pull resistor: 0 none, 1 up, 2 down), RM0008 9.3.5: JTMS, JTCK, JTDI, JTDO, NJTRST.
const DEBUG: [(usize, usize, u32); 5] = [(0, 13, 1), (0, 14, 2), (0, 15, 1), (1, 3, 0), (1, 4, 1)];

#[derive(Debug, Default)]
pub(crate) struct Afio {
    pub mapr: u32,
    pub mapr2: u32,
    evcr: u32,
}

impl Soc {
    /// The debug port has the pad until `SWJ_CFG` gives it up.
    fn debug_pull(&self, port: usize, pin: usize) -> Option<u32> {
        let held = match self.afio.mapr >> 24 & 7 {
            0 => 5,
            1 => 4,
            2 => 2,
            _ => 0,
        };
        DEBUG[..held].iter().find(|pad| (pad.0, pad.1) == (port, pin)).map(|pad| pad.2)
    }

    pub(crate) fn afio_read(&self, offset: u32) -> u32 {
        match offset {
            0x00 => self.afio.evcr,
            0x04 => self.afio.mapr & 0x00FF_FFFF, // SWJ_CFG is write-only
            0x1C => self.afio.mapr2,
            _ => self.syscfg_read(offset), // EXTICR1 to EXTICR4 lie where SYSCFG of the F4 has them
        }
    }

    pub(crate) fn afio_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        match offset {
            0x00 => self.afio.evcr = value & 0xFF,
            0x04 => {
                let freed = (self.afio.mapr ^ value) >> 24 & 7 != 0;
                self.afio.mapr = value;
                if freed {
                    self.pads_apply(mem, 0, 0xE000);
                    self.pads_apply(mem, 1, 0x0018);
                }
                self.signals_moved_by(mem);
            }
            0x1C => {
                self.afio.mapr2 = value;
                self.signals_moved_by(mem);
            }
            0x08..=0x14 => self.syscfg_write(mem, offset, value),
            _ => {}
        }
    }

    /// The registers of a port. The data registers are those of the later families under other addresses.
    pub(crate) fn pads_read(&self, port: usize, offset: u32) -> u32 {
        match offset {
            0x00 | 0x04 => self.gpio.ports[port].config[(offset / 4) as usize],
            0x08 => self.gpio.read(port, 0x10),
            0x0C => self.gpio.read(port, 0x14),
            0x18 => self.gpio.read(port, 0x1C),
            _ => 0,
        }
    }

    pub(crate) fn pads_write(&mut self, mem: &mut Memory, port: usize, offset: u32, value: u32) {
        match offset {
            0x00 | 0x04 => {
                let half = (offset / 4) as usize;
                let diff = std::mem::replace(&mut self.gpio.ports[port].config[half], value) ^ value;
                let pins = (0..8).filter(|n| diff >> (n * 4) & 15 != 0).fold(0, |pins, n| pins | 1 << (n + half * 8));
                self.pads_apply(mem, port, pins);
            }
            0x0C | 0x10 | 0x14 => {
                let before = self.gpio.ports[port].odr;
                match offset {
                    0x0C => self.gpio_write(mem, port, 0x14, value),
                    0x10 => self.gpio_write(mem, port, 0x18, value),
                    _ => self.gpio_write(mem, port, 0x18, value << 16), // BRR
                }
                // for an input with pull resistor the output bit says which one
                let moved = before ^ self.gpio.ports[port].odr;
                let pulls = (0..16)
                    .filter(|pin| moved >> pin & 1 != 0 && self.pad_config(port, *pin) & 15 == 8)
                    .fold(0, |p, pin| p | 1 << pin);
                if pulls != 0 {
                    self.pads_apply(mem, port, pulls);
                }
            }
            0x18 => self.gpio_write(mem, port, 0x1C, value),
            _ => {}
        }
    }

    /// CNF and MODE of a pad, four bits.
    fn pad_config(&self, port: usize, pin: usize) -> u32 {
        self.gpio.ports[port].config[pin >> 3] >> ((pin & 7) * 4) & 15
    }

    pub(crate) fn pads_reset(&mut self, mem: &mut Memory, port: usize) {
        self.gpio.ports[port].config = [0x4444_4444; 2];
        self.pads_apply(mem, port, 0xFFFF);
    }

    /// Translate the configuration of these pads and put it into effect.
    fn pads_apply(&mut self, mem: &mut Memory, port: usize, pins: u32) {
        for pin in (0..16).filter(|pin| pins >> pin & 1 != 0) {
            let config = self.pad_config(port, pin);
            let (cnf, is_output) = (config >> 2, config & 3 != 0);
            let pull = if self.gpio.ports[port].odr >> pin & 1 != 0 { 1 } else { 2 };
            let (mut mode, mut pupd, open_drain) = match (is_output, cnf) {
                (false, 0) => (MODE_ANALOG, 0, false),
                (false, 2) => (MODE_INPUT, pull, false),
                (false, _) => (MODE_INPUT, 0, false),
                (true, 0 | 1) => (MODE_OUTPUT, 0, cnf == 1),
                (true, _) => (MODE_ALTERNATE, 0, cnf == 3),
            };
            if let Some(held) = self.debug_pull(port, pin) {
                if mode == MODE_OUTPUT || mode == MODE_ALTERNATE {
                    let (mcu, pad) = (self.mcu_name.clone(), format!("P{}{pin}", char::from(b'A' + port as u8)));
                    self.fabric.report(Severity::Warning, Kind::Program, &[&mcu, &pad], || {
                        format!(
                            "the firmware uses {pad} of {mcu} as an output, but the pad still belongs to the debug port (JTAG)"
                        )
                    });
                }
                (mode, pupd) = (MODE_INPUT, held);
            }
            self.gpio.ports[port].configure(pin, mode, pupd, open_drain);
        }
        self.gpio_reconfigure(mem, port, pins);
    }

    /// A clock gate, a remap field or the switch of a peripheral moved: pads may carry another signal now.
    pub(crate) fn signals_moved_by(&mut self, mem: &mut Memory) {
        if self.chip.family != Family::F1 {
            return;
        }
        for port in 0..crate::chip::PORTS {
            let moved = (0..16)
                .filter(|pin| self.pad_signal(port, *pin) != self.gpio.signal_at(port, *pin))
                .fold(0, |p, pin| p | 1 << pin);
            if moved != 0 {
                self.gpio_reconfigure(mem, port, moved);
            }
        }
    }

    /// The signal a pad carries: of those wired to it now, in the direction it is set to, the first whose peripheral is switched on,
    /// else the first that at least has a clock.
    pub(crate) fn pad_signal(&self, port: usize, pin: usize) -> Signal {
        let is_output = match self.gpio.ports[port].mode(pin) {
            MODE_ALTERNATE => true,
            MODE_INPUT if self.debug_pull(port, pin).is_none() => false,
            _ => return Signal::None,
        };
        let wired = |candidate: &&Candidate| {
            let value = candidate
                .remap
                .map_or(0, |field| (if field.second { self.afio.mapr2 } else { self.afio.mapr }) >> field.shift & field.mask);
            candidate.values >> value & 1 != 0 && self.signal_goes(candidate.signal, is_output)
        };
        let all = &self.chip.candidates[port * 16 + pin];
        let ranked = all.iter().filter(wired).map(|candidate| (self.signal_rank(candidate.signal), candidate.signal));
        ranked.filter(|(rank, _)| *rank > 0).rev().max_by_key(|(rank, _)| *rank).map_or(Signal::None, |(_, signal)| signal)
    }

    /// Whether a signal can use a pad that is set up as an alternate output or as an input (RM0008 9.1.11).
    fn signal_goes(&self, signal: Signal, is_output: bool) -> bool {
        match signal {
            Signal::None => false,
            Signal::UsartRx(_) => !is_output,
            Signal::SpiMiso(n) => is_output != self.spi[usize::from(n)].is_master(),
            Signal::SpiSck(n) | Signal::SpiMosi(n) => is_output == self.spi[usize::from(n)].is_master(),
            Signal::Channel(..) | Signal::SpiNss(_) => true,
            // the controller has these pads as soon as it is on, whatever they are set to
            Signal::UsbDm | Signal::UsbDp => true,
            _ => is_output,
        }
    }

    /// 2: the peripheral is on and uses this signal, 1: it has a clock, 0: neither.
    fn signal_rank(&self, signal: Signal) -> u8 {
        let (unit, uses) = match signal {
            Signal::None => return 0,
            Signal::SpiSck(n) | Signal::SpiMiso(n) | Signal::SpiMosi(n) => (Unit::Spi(n), self.spi[usize::from(n)].is_on()),
            Signal::SpiNss(n) => (Unit::Spi(n), self.spi[usize::from(n)].drives_select()),
            Signal::I2cScl(n) | Signal::I2cSda(n) => (Unit::I2c(n), self.i2c[usize::from(n)].is_on()),
            Signal::UsartTx(n) => (Unit::Usart(n), self.usart[usize::from(n)].sends()),
            Signal::UsartRx(n) => (Unit::Usart(n), self.usart[usize::from(n)].listens_on_rx()),
            Signal::Channel(t, c) => (Unit::Tim(t), self.tim[usize::from(t)].ccer >> (c * 4) & 1 != 0),
            Signal::Inverted(t, c) => (Unit::Tim(t), self.tim[usize::from(t)].ccer >> (c * 4) & 4 != 0),
            Signal::UsbDm | Signal::UsbDp => (Unit::UsbDevice, true),
        };
        if !self.rcc.is_open(self.chip.gate(unit)) { 0 } else { 1 + u8::from(uses) }
    }
}
