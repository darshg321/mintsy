//! The ADC: five inputs, one after the other, 2 us each (4.9 of the datasheet).
use crate::clocks;
use crate::soc::{Soc, slot};
use crate::time::NEVER;
use cortexm::Cycles;
use std::collections::VecDeque;

const DEPTH: usize = 4;
/// Clocks of clk_adc per conversion (4.9.2.2).
const CONVERSION: f64 = 96.0;
/// Temperature of the die until the simulation knows better, in degrees Celsius.
const DEGREES: f64 = 30.0;

// CS
const EN: u32 = 1;
const TS_EN: u32 = 1 << 1;
const START_ONCE: u32 = 1 << 2;
const START_MANY: u32 = 1 << 3;
const READY: u32 = 1 << 8;
// FCS
const FCS_EN: u32 = 1;
const FCS_SHIFT: u32 = 2;
const FCS_DREQ: u32 = 8;
const UNDER: u32 = 1 << 10;
const OVER: u32 = 1 << 11;

#[derive(Debug, Default)]
pub(crate) struct Adc {
    cs: u32,
    fcs: u32,
    div: u32,
    result: u32,
    fifo: VecDeque<u32>,
    enable: u32,
    force: u32,
    /// The end of the conversion that runs, and when the next one starts by itself.
    ends: Option<Cycles>,
    /// Lets the last bit wander as on a real one, the same way in every run.
    noise: u32,
}

impl Adc {
    fn threshold(&self) -> usize {
        (self.fcs >> 24 & 15) as usize
    }
    /// The FIFO holds as many as THRESH says.
    fn is_full_enough(&self) -> bool {
        self.fcs & FCS_EN != 0 && self.fifo.len() >= self.threshold()
    }
    pub fn irq(&self) -> bool {
        (u32::from(self.is_full_enough()) & self.enable | self.force) & 1 != 0
    }
}

impl Soc {
    fn adc_cycles(&self, clocks: f64) -> Cycles {
        let hz = self.clocks.hz(clocks::ADC);
        if hz > 0.0 { ((clocks / hz * self.line.hz() as f64).round() as Cycles).max(1) } else { NEVER / 4 }
    }

    fn adc_start(&mut self) {
        if self.clocks.hz(clocks::ADC) <= 0.0 {
            return self.complain("ADC", "the ADC is started while clk_adc is off, so it never finishes");
        }
        self.adc.ends = Some(self.now + self.adc_cycles(CONVERSION));
        self.adc_schedule();
    }
    fn adc_schedule(&mut self) {
        self.set_due(slot::ADC, self.adc.ends.unwrap_or(NEVER));
    }

    pub(crate) fn adc_event(&mut self) {
        if self.adc.ends.take().is_none() {
            return self.adc_schedule();
        }
        let input = self.adc.cs >> 12 & 7;
        let value = self.adc_sample(input);
        let adc = &mut self.adc;
        adc.result = value;
        if adc.fcs & FCS_EN != 0 {
            if adc.fifo.len() < DEPTH {
                adc.fifo.push_back(if adc.fcs & FCS_SHIFT != 0 { value >> 4 } else { value });
            } else {
                adc.fcs |= OVER;
            }
        }
        let mask = adc.cs >> 16 & 31;
        if mask != 0 {
            let next = (1..=5).map(|step| (input + step) % 5).find(|next| mask >> next & 1 != 0).unwrap_or(input);
            adc.cs = adc.cs & !(7 << 12) | next << 12;
        }
        if adc.cs & (START_MANY | EN) == START_MANY | EN {
            // DIV counts between two starts; less than a conversion means as fast as it goes (4.9.2.2)
            let interval = f64::from(adc.div >> 8) + 1.0 + f64::from(adc.div & 0xFF) / 256.0;
            let cycles = self.adc_cycles(interval.max(CONVERSION));
            self.adc.ends = Some(self.now + cycles);
        }
        self.adc_schedule();
        self.dma_poke();
        self.irq_changed();
    }

    /// Twelve bits of the voltage at GPIO26 to 29 or of the sensor, against ADC_AVDD.
    fn adc_sample(&mut self, input: u32) -> u32 {
        self.at_board();
        let reference =
            self.adc_supply.and_then(|pin| self.fabric.volts_now(pin)).filter(|volts| *volts > 1.0).unwrap_or(self.gpio.vdd);
        let volts = match input {
            0..=3 => self.gpio.pins[26 + input as usize].and_then(|pin| self.fabric.volts_now(pin)).unwrap_or(0.0),
            // 4.9.5: 0.706 V at 27 degrees, 1.721 mV less per degree
            4 if self.adc.cs & TS_EN != 0 => 0.706 - (DEGREES - 27.0) * 0.001_721,
            _ => 0.0,
        };
        self.adc.noise = self.adc.noise.wrapping_mul(0x915F_77F5).wrapping_add(0x6C07_8965);
        let wander = f64::from(self.adc.noise >> 24) / 256.0 - 0.5;
        ((volts / reference.max(0.1) * 4096.0 + wander).max(0.0) as u32).min(4095)
    }

    pub(crate) fn adc_wants(&self) -> bool {
        self.adc.fcs & FCS_DREQ != 0 && self.adc.is_full_enough() && !self.adc.fifo.is_empty()
    }

    pub(crate) fn adc_read(&mut self, offset: u32) -> u32 {
        let adc = &mut self.adc;
        match offset {
            0x00 => adc.cs | if adc.ends.is_none() && adc.cs & EN != 0 { READY } else { 0 },
            0x04 => adc.result,
            0x08 => {
                adc.fcs
                    | u32::from(adc.fifo.is_empty()) << 8
                    | u32::from(adc.fifo.len() == DEPTH) << 9
                    | (adc.fifo.len() as u32) << 16
            }
            0x0C => {
                let value = adc.fifo.pop_front();
                if value.is_none() {
                    adc.fcs |= UNDER;
                }
                self.irq_changed();
                value.unwrap_or(0)
            }
            0x10 => adc.div,
            0x14 => adc.is_full_enough().into(),
            0x18 => adc.enable,
            0x1C => adc.force,
            0x20 => adc.irq().into(),
            _ => 0,
        }
    }
    pub(crate) fn adc_write(&mut self, offset: u32, value: u32) {
        let adc = &mut self.adc;
        match offset {
            0x00 => {
                adc.cs = value & 0x001F_700B;
                if value & EN == 0 {
                    adc.ends = None;
                    self.adc_schedule();
                } else if value & (START_ONCE | START_MANY) != 0 && adc.ends.is_none() {
                    self.adc_start();
                }
            }
            0x08 => {
                let sticky = adc.fcs & !value & (UNDER | OVER);
                adc.fcs = value & 0x0F00_000F | sticky;
            }
            0x10 => adc.div = value & 0xFF_FFFF,
            0x18 => adc.enable = value & 1,
            0x1C => adc.force = value & 1,
            _ => {}
        }
        self.irq_changed();
    }
    pub(crate) fn adc_reset(&mut self) {
        self.adc = Adc::default();
        self.adc_schedule();
        self.irq_changed();
    }
    /// See `Bus::steady`.
    pub(crate) fn adc_steady(&self, offset: u32) -> Cycles {
        if offset == 0x0C { 0 } else { self.due(slot::ADC) }
    }
}
