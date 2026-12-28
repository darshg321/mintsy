//! ADC1 to ADC3 (RM0090 chapter 13): regular and injected groups, software start, timer triggers. Those of the F1 (RM0008 chapter 11)
//! differ in CR2, `older_cr2`, and in what a conversion takes.
//!
//! Inputs come from the board's DC solution, so the values in between two conversions do not matter. A
//! continuous scan therefore converts in groups: one event per group instead of one per sample.
use crate::chip::{Family, line};
use crate::dma::{HTIE, NO_STREAM, TCIE};
use crate::events::{NEVER, slot};
use crate::soc::Soc;
use board::{Kind, Severity};
use cortexm::{Cycles, Memory};

const AWD: u32 = 1;
const EOC: u32 = 1 << 1;
const JEOC: u32 = 1 << 2;
const JSTRT: u32 = 1 << 3;
const STRT: u32 = 1 << 4;
const OVR: u32 = 1 << 5;

const EOCIE: u32 = 1 << 5;
const AWDIE: u32 = 1 << 6;
const JEOCIE: u32 = 1 << 7;
const SCAN: u32 = 1 << 8;
const AWDSGL: u32 = 1 << 9;
const JAUTO: u32 = 1 << 10;
const DISCEN: u32 = 1 << 11;
const JDISCEN: u32 = 1 << 12;
const JAWDEN: u32 = 1 << 22;
const AWDEN: u32 = 1 << 23;
const OVRIE: u32 = 1 << 26;

const ADON: u32 = 1;
const CONT: u32 = 1 << 1;
const DMA: u32 = 1 << 8;
const DDS: u32 = 1 << 9;
const EOCS: u32 = 1 << 10;
const ALIGN: u32 = 1 << 11;
const JSWSTART: u32 = 1 << 22;
const SWSTART: u32 = 1 << 30;

const TSVREFE: u32 = 1 << 23;
const VBATE: u32 = 1 << 22;

/// Internal reference, DS8626 table 72 (typical). `machine` derives the factory calibration word from it.
pub(crate) const VREFINT: f64 = 1.21;
/// Temperature sensor, DS8626 table 69: 0.76 V at 25 °C, 2.5 mV/°C.
pub(crate) fn sensor_volts(celsius: f64) -> f64 {
    0.76 + (celsius - 25.0) * 0.0025
}
/// The same two of the F1, DS5319 tables 13 and 50: 1.43 V at 25 °C, falling by 4.3 mV/°C.
const OLDER_VREFINT: f64 = 1.20;
fn older_sensor_volts(celsius: f64) -> f64 {
    1.43 - (celsius - 25.0) * 0.0043
}
/// Die temperature of a flight controller at rest.
const DIE_CELSIUS: f64 = 40.0;
/// Shortest time between two events of a free-running scan.
const GROUP_NS: u64 = 50_000;

const SAMPLE_CYCLES: [u32; 8] = [3, 15, 28, 56, 84, 112, 144, 480];
/// The F1 takes 1.5 to 239.5 cycles for sampling and 12.5 for the conversion (RM0008 11.12.4 and 11.6).
const OLDER_CYCLES: [u32; 8] = [14, 20, 26, 41, 54, 68, 84, 252];

#[derive(Debug, Clone, Default)]
pub(crate) struct Unit {
    sr: u32,
    cr1: u32,
    cr2: u32,
    smpr: [u32; 2],
    offsets: [u32; 4],
    limits: [u32; 2],
    /// SQR1, SQR2, SQR3.
    sqr: [u32; 3],
    jsqr: u32,
    injected: [u32; 4],
    data: u32,
    /// Regular group: next rank to convert, and when the present group of conversions ends.
    rank: u32,
    regular: Option<(Cycles, u32)>,
    injected_at: Option<Cycles>,
    /// The DMA delivered its last item and DDS is off: no more requests until a new start.
    dma_done: bool,
    pub stream: u8,
    /// One of the F1.
    older: bool,
    /// CR2 as the firmware of an F1 sees it.
    older_cr2: u32,
}

impl Unit {
    fn length(&self) -> u32 {
        if self.cr1 & SCAN != 0 { (self.sqr[0] >> 20 & 15) + 1 } else { 1 }
    }
    fn channel(&self, rank: u32) -> u32 {
        let (register, position) = (2 - (rank / 6) as usize, rank % 6);
        self.sqr[register] >> (position * 5) & 31
    }
    fn resolution_bits(&self) -> u32 {
        12 - (self.cr1 >> 24 & 3) * 2
    }
    /// ADC clocks for one conversion: sampling plus one per bit.
    fn conversion(&self, channel: u32) -> u32 {
        let bits = if channel < 10 { self.smpr[1] >> (channel * 3) } else { self.smpr[0] >> ((channel - 10).min(8) * 3) };
        if self.older {
            return OLDER_CYCLES[(bits & 7) as usize];
        }
        SAMPLE_CYCLES[(bits & 7) as usize] + self.resolution_bits()
    }
    fn dma_ready(&self) -> bool {
        self.cr2 & DMA != 0 && self.stream != NO_STREAM && !self.dma_done
    }
}

/// CR2 of the F1 (RM0008 11.12.3) in the bits of the F4 (RM0090 13.13.3).
fn older_cr2(value: u32, again: bool) -> u32 {
    // codes of the same triggers: TIM1_CC1, CC2, CC3, TIM2_CC2, TIM3_TRGO, TIM4_CC4, EXTI11
    const REGULAR: [u32; 8] = [0, 1, 2, 3, 8, 9, 15, 16];
    // TIM1_TRGO, TIM1_CC4, TIM2_TRGO, TIM2_CC1, TIM3_CC4, TIM4_TRGO, EXTI15
    const INJECTED: [u32; 8] = [1, 0, 3, 2, 5, 9, 15, 16];
    let (regular, injected) = (REGULAR[(value >> 17 & 7) as usize], INJECTED[(value >> 12 & 7) as usize]);
    let (is_triggered, is_injected) = (value >> 20 & 1 != 0, value >> 15 & 1 != 0);
    let mut new = value & (ADON | CONT | DMA | ALIGN) | DDS; // the DMA goes on as long as its bit is set
    if is_triggered && regular < 16 {
        new |= 1 << 28 | regular << 24;
    }
    if is_injected && injected < 16 {
        new |= 1 << 20 | injected << 16;
    }
    if again || is_triggered && value >> 22 & 1 != 0 {
        new |= SWSTART;
    }
    if is_injected && value >> 21 & 1 != 0 {
        new |= JSWSTART;
    }
    new
}

#[derive(Debug)]
pub(crate) struct Adcs {
    pub units: [Unit; 3],
    ccr: u32,
}

impl Adcs {
    pub fn new(family: Family) -> Self {
        let unit = Unit { older: family == Family::F1, stream: NO_STREAM, limits: [0xFFF, 0], ..Unit::default() };
        Self { units: std::array::from_fn(|_| unit.clone()), ccr: 0 }
    }
}

impl Soc {
    pub(crate) fn adc_reset(&mut self) {
        let streams = [0, 1, 2].map(|n: usize| self.adc.units[n].stream);
        self.adc = Adcs::new(self.chip.family);
        for (n, stream) in streams.into_iter().enumerate() {
            self.adc.units[n].stream = stream;
            self.events.set(slot::ADC + n, NEVER);
        }
        for n in 0..self.adc.units.len() {
            self.set_irq(line::ADC + n, false);
        }
    }

    pub(crate) fn adc_reset_one(&mut self, n: usize) {
        let stream = self.adc.units[n].stream;
        let fresh = Adcs::new(self.chip.family);
        self.adc.units[n] = Unit { stream, ..fresh.units[n].clone() };
        self.events.set(slot::ADC + n, NEVER);
        self.set_irq(line::ADC + n, false);
    }

    /// HCLK cycles per ADC clock.
    fn adc_clock(&self) -> Cycles {
        let divider =
            if self.chip.family == Family::F1 { self.rcc.adc_divider() } else { u64::from((self.adc.ccr >> 16 & 3) * 2 + 2) };
        self.apb2() * divider
    }

    /// Volts at an input of ADC `n`. A floating pin keeps an empty sampling capacitor.
    fn adc_volts(&mut self, n: usize, channel: u32) -> f64 {
        let internal = n == 0 && channel >= 16;
        if internal {
            return match channel {
                16 if self.adc.ccr & TSVREFE != 0 && self.adc.units[n].older => older_sensor_volts(DIE_CELSIUS),
                17 if self.adc.ccr & TSVREFE != 0 && self.adc.units[n].older => OLDER_VREFINT,
                16 if self.adc.ccr & TSVREFE != 0 => sensor_volts(DIE_CELSIUS),
                17 if self.adc.ccr & TSVREFE != 0 => VREFINT,
                18 if self.adc.ccr & VBATE != 0 => self.gpio.vdd / 2.0,
                _ => 0.0,
            };
        }
        let Some(place) = self.chip.inputs[n].get(channel as usize).copied().flatten() else { return 0.0 };
        let pad = self.gpio.ports[usize::from(place >> 4)].pads[usize::from(place & 15)];
        pad.and_then(|pad| self.fabric.volts_now(pad)).unwrap_or(0.0)
    }

    fn adc_convert(&mut self, n: usize, channel: u32, watch: bool) -> u32 {
        let bits = self.adc.units[n].resolution_bits();
        let full = f64::from((1 << bits) - 1);
        // the packages without a VREF+ pin have it joined to VDDA
        let reference = self.reference.and_then(|pin| self.fabric.volts_now(pin)).unwrap_or(0.0).max(0.1);
        let value = (self.adc_volts(n, channel) / reference * full).round().clamp(0.0, full) as u32;
        let unit = &mut self.adc.units[n];
        let single = unit.cr1 & AWDSGL != 0;
        if watch && (!single || unit.cr1 & 31 == channel) && !(unit.limits[1]..=unit.limits[0]).contains(&value) {
            unit.sr |= AWD;
        }
        value
    }

    fn adc_aligned(&self, n: usize, value: u32) -> u32 {
        let unit = &self.adc.units[n];
        if unit.cr2 & ALIGN == 0 {
            return value;
        }
        if unit.resolution_bits() == 6 { value << 2 } else { value << (16 - unit.resolution_bits()) }
    }

    pub(crate) fn adc_start(&mut self, n: usize) {
        let unit = &mut self.adc.units[n];
        if unit.cr2 & ADON == 0 {
            return;
        }
        unit.sr |= STRT;
        unit.rank = 0;
        self.adc_plan(n, self.now);
        let hz = self.clock.hz() / self.adc_clock();
        let rated = if self.chip.family == Family::F1 { 14_000_000 } else { 36_000_000 };
        if hz > rated {
            let (mcu, name) = (self.mcu_name.clone(), format!("ADC{}", n + 1));
            self.fabric.report(Severity::Warning, Kind::Limits, &[&mcu, &name], || {
                format!(
                    "{name} of {mcu} is clocked at {:.0} MHz but rated for {} MHz: its readings are off",
                    hz as f64 / 1e6,
                    rated / 1_000_000
                )
            });
        }
    }

    /// Decide how many conversions the next event covers, beginning at `from`.
    fn adc_plan(&mut self, n: usize, from: Cycles) {
        let clock = self.adc_clock();
        let unit = &self.adc.units[n];
        let length = unit.length();
        let one_by_one = unit.cr1 & (EOCIE | AWDIE | OVRIE) != 0 || unit.cr2 & EOCS != 0;
        let count = if one_by_one { 1 } else { length - unit.rank };
        let mut cycles: Cycles =
            (0..count).map(|k| Cycles::from(unit.conversion(unit.channel(unit.rank + k)))).sum::<Cycles>() * clock;
        let mut total = count;
        if !one_by_one && unit.rank == 0 && unit.cr2 & CONT != 0 {
            let limit = GROUP_NS * self.clock.hz() / 1_000_000_000;
            let mut scans = (limit / cycles.max(1)).clamp(1, 1000) as u32;
            if unit.dma_ready() {
                let stream = &self.dma.streams[usize::from(unit.stream)];
                if stream.cr & (TCIE | HTIE) != 0 || !stream.circular() {
                    scans = scans.min((stream.until_flag() / length).max(1));
                }
            }
            total *= scans;
            cycles *= Cycles::from(scans);
        }
        self.adc.units[n].regular = Some((from + cycles, total));
        self.adc_schedule(n);
    }

    /// Finish the group of conversions that is under way.
    fn adc_finish(&mut self, mem: &mut Memory, n: usize, end: Cycles, count: u32) {
        let length = self.adc.units[n].length();
        for _ in 0..count {
            let unit = &self.adc.units[n];
            let (rank, last) = (unit.rank, unit.rank + 1 >= length);
            let (channel, watch) = (unit.channel(rank), unit.cr1 & AWDEN != 0);
            let value = self.adc_convert(n, channel, watch);
            let value = self.adc_aligned(n, value);
            let unit = &mut self.adc.units[n];
            unit.data = value;
            unit.rank = if last { 0 } else { rank + 1 };
            if unit.dma_ready() {
                let stream = unit.stream;
                let final_item = self.dma.streams[usize::from(stream)].ndtr == 1;
                self.dma_push(mem, stream, value);
                let unit = &mut self.adc.units[n];
                unit.dma_done = final_item && unit.cr2 & DDS == 0; // the DMA's read of DR cleared EOC again
            } else {
                // overrun detection is on with DMA, or when each conversion is signalled (RM0090 13.8.1)
                if unit.sr & EOC != 0 && unit.cr2 & (DMA | EOCS) != 0 && !unit.older {
                    unit.sr |= OVR;
                }
                if last || unit.cr2 & EOCS != 0 {
                    unit.sr |= EOC;
                }
            }
        }
        let unit = &mut self.adc.units[n];
        unit.regular = None;
        let sequence_done = unit.rank == 0;
        if sequence_done && unit.cr1 & JAUTO != 0 {
            self.adc_start_injected(n);
        }
        let unit = &self.adc.units[n];
        let stalled = unit.sr & OVR != 0 && unit.cr2 & DMA != 0;
        if !stalled && (!sequence_done || unit.cr2 & CONT != 0) {
            self.adc_plan(n, end);
        }
    }

    pub(crate) fn adc_start_injected(&mut self, n: usize) {
        let clock = self.adc_clock();
        let unit = &mut self.adc.units[n];
        if unit.cr2 & ADON == 0 {
            return;
        }
        unit.sr |= JSTRT;
        let count = (unit.jsqr >> 20 & 3) + 1;
        let time: Cycles = (4 - count..4).map(|k| Cycles::from(unit.conversion(unit.jsqr >> (k * 5) & 31))).sum();
        unit.injected_at = Some(self.now + time * clock);
        self.adc_schedule(n);
    }

    fn adc_finish_injected(&mut self, n: usize) {
        let unit = &self.adc.units[n];
        let count = (unit.jsqr >> 20 & 3) + 1;
        let (order, watch) = (unit.jsqr, unit.cr1 & JAWDEN != 0);
        for k in 0..count {
            // with fewer than four conversions the sequence is the last ones of JSQR (RM0090 13.13.12)
            let value = self.adc_convert(n, order >> ((4 - count + k) * 5) & 31, watch);
            let value = self.adc_aligned(n, value);
            let unit = &mut self.adc.units[n];
            unit.injected[k as usize] = value.wrapping_sub(unit.offsets[k as usize]) & 0xFFFF;
        }
        let unit = &mut self.adc.units[n];
        unit.sr |= JEOC;
        unit.injected_at = None;
    }

    fn adc_schedule(&mut self, n: usize) {
        let unit = &self.adc.units[n];
        let regular = unit.regular.map_or(NEVER, |(end, _)| end);
        self.events.set(slot::ADC + n, regular.min(unit.injected_at.unwrap_or(NEVER)));
        let on = {
            let u = &self.adc.units[n];
            u.sr & EOC != 0 && u.cr1 & EOCIE != 0
                || u.sr & JEOC != 0 && u.cr1 & JEOCIE != 0
                || u.sr & AWD != 0 && u.cr1 & AWDIE != 0
                || u.sr & OVR != 0 && u.cr1 & OVRIE != 0
        };
        self.set_irq(line::ADC + n, on);
    }

    pub(crate) fn adc_event(&mut self, mem: &mut Memory, n: usize) {
        if self.adc.units[n].injected_at.is_some_and(|at| at <= self.now) {
            self.adc_finish_injected(n);
        }
        if let Some((end, count)) = self.adc.units[n].regular.filter(|(end, _)| *end <= self.now) {
            self.adc_finish(mem, n, end, count);
        }
        self.adc_schedule(n);
    }

    /// True if some converter is set to start on this trigger.
    pub(crate) fn adc_waits(&self, number: u32, injected: bool) -> bool {
        self.adc.units.iter().any(|u| {
            let (enable, code) = if injected { (u.cr2 >> 20 & 3, u.cr2 >> 16 & 15) } else { (u.cr2 >> 28 & 3, u.cr2 >> 24 & 15) };
            u.cr2 & ADON != 0 && enable != 0 && code == number
        })
    }

    /// A timer event that may be selected as an external trigger. `number` is the EXTSEL code.
    pub(crate) fn adc_trigger(&mut self, number: u32, injected: bool) {
        for n in 0..3 {
            let cr2 = self.adc.units[n].cr2;
            if injected {
                if cr2 >> 20 & 3 != 0 && cr2 >> 16 & 15 == number {
                    self.adc_start_injected(n);
                }
            } else if cr2 >> 28 & 3 != 0 && cr2 >> 24 & 15 == number && self.adc.units[n].regular.is_none() {
                self.adc_start(n);
            }
        }
    }

    /// A converter of the F1. Each has a block of addresses to itself.
    pub(crate) fn older_adc_read(&mut self, address: u32) -> u32 {
        let (n, offset) = self.older_adc(address);
        if offset == 0x08 { self.adc.units[n].older_cr2 } else { self.adc_read(n as u32 * 0x100 + offset) }
    }

    pub(crate) fn older_adc_write(&mut self, address: u32, value: u32) {
        let (n, offset) = self.older_adc(address);
        if offset != 0x08 {
            self.adc_write(n as u32 * 0x100 + offset, value);
            return;
        }
        let unit = &mut self.adc.units[n];
        let old = std::mem::replace(&mut unit.older_cr2, value & 0x009F_F903); // calibration is done at once, starts clear themselves
        // setting ADON again, and nothing else, starts a conversion too (RM0008 11.3.3)
        let again = old & ADON != 0 && value & ADON != 0 && (old ^ value) & !(SWSTART >> 8) & 0x009F_F903 == 0;
        if n == 0 {
            self.adc.ccr = value & TSVREFE;
        }
        self.adc_write(n as u32 * 0x100 + 0x08, older_cr2(value, again));
    }

    fn older_adc(&self, address: u32) -> (usize, u32) {
        let n = self.chip.adc_at.iter().position(|at| *at == address & !0x3FF).unwrap_or(0);
        (n, address & 0xFC)
    }

    pub(crate) fn adc_read(&mut self, offset: u32) -> u32 {
        if offset >= 0x300 {
            let status = |n: usize| self.adc.units[n].sr;
            return match offset {
                0x300 => status(0) | status(1) << 8 | status(2) << 16,
                0x304 => self.adc.ccr,
                0x308 => self.adc.units[0].data | self.adc.units[1].data << 16,
                _ => 0,
            };
        }
        let n = (offset >> 8) as usize;
        if self.chip.family == Family::F4 && self.rcc.enr[4] >> (8 + n) & 1 == 0 {
            return 0;
        }
        let unit = &mut self.adc.units[n];
        match offset & 0xFF {
            0x00 => unit.sr,
            0x04 => unit.cr1,
            0x08 => unit.cr2,
            0x0C | 0x10 => unit.smpr[(offset as usize & 0xFF) / 4 - 3],
            0x14..=0x20 => unit.offsets[(offset as usize & 0xFF) / 4 - 5],
            0x24 | 0x28 => unit.limits[(offset as usize & 0xFF) / 4 - 9],
            0x2C..=0x34 => unit.sqr[(offset as usize & 0xFF) / 4 - 11],
            0x38 => unit.jsqr,
            0x3C..=0x48 => unit.injected[(offset as usize & 0xFF) / 4 - 15],
            0x4C => {
                unit.sr &= !EOC;
                let value = unit.data;
                self.adc_schedule(n);
                value
            }
            _ => 0,
        }
    }

    pub(crate) fn adc_write(&mut self, offset: u32, value: u32) {
        if offset >= 0x300 {
            if offset == 0x304 {
                self.adc.ccr = value & 0x00C3_EF1F;
                if value & 0x1F != 0 {
                    self.report_feature(crate::chip::Unit::Adc, "dual and triple mode; each converter runs on its own");
                }
            }
            return;
        }
        let n = (offset >> 8) as usize;
        if self.chip.family == Family::F4 && self.rcc.enr[4] >> (8 + n) & 1 == 0 {
            return;
        }
        let unit = &mut self.adc.units[n];
        let index = (offset as usize & 0xFF) / 4;
        match offset & 0xFF {
            0x00 => unit.sr &= value | !0x3F,
            0x04 => {
                unit.cr1 = value & 0x07C0_FFFF;
                if value & (DISCEN | JDISCEN) != 0 {
                    self.report_feature(crate::chip::Unit::Adc, "discontinuous mode; whole groups are converted");
                }
            }
            0x08 => {
                let was_on = unit.cr2 & ADON != 0;
                unit.cr2 = value & 0x3F3F_0F03; // the start bits clear themselves
                if value & ADON == 0 {
                    (unit.regular, unit.injected_at, unit.rank) = (None, None, 0);
                } else if was_on {
                    if value & SWSTART != 0 && unit.regular.is_none() {
                        self.adc_start(n);
                    }
                    if value & JSWSTART != 0 {
                        self.adc_start_injected(n);
                    }
                }
                if value & DMA == 0 {
                    self.adc.units[n].dma_done = false;
                }
            }
            0x0C | 0x10 => unit.smpr[index - 3] = value & 0x3FFF_FFFF,
            0x14..=0x20 => unit.offsets[index - 5] = value & 0xFFF,
            0x24 | 0x28 => unit.limits[index - 9] = value & 0xFFF,
            0x2C..=0x34 => unit.sqr[index - 11] = value,
            0x38 => unit.jsqr = value & 0x003F_FFFF,
            _ => {}
        }
        self.adc_schedule(n);
    }
}
