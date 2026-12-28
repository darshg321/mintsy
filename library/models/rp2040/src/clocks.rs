//! Oscillators, PLLs and clock generators: chapters 2.15 to 2.18 of the datasheet.
//!
//! Only frequencies are simulated, no edges: whoever needs a clock asks for its frequency and works with that. Not simulated: glitches when a
//! clock is switched in the wrong order, and the clock gates of `WAKE_EN` and `SLEEP_EN`, which are registers without effect.
use crate::time::NEVER;
use cortexm::Cycles;

/// Frequency of the ring oscillator at its reset settings. It lies anywhere between 1.8 and 12 MHz after a reset (table 201);
/// 6.5 MHz is what the datasheet calls typical.
pub(crate) const ROSC_HZ: f64 = 6.5e6;
/// CLK_REF and the PLL pre-divider count on a PLL that locks within this many periods of its reference (2.18.2).
const LOCK_PERIODS: f64 = 500.0;

pub(crate) const REF: usize = 4;
pub(crate) const SYS: usize = 5;
pub(crate) const PERI: usize = 6;
pub(crate) const USB: usize = 7;
pub(crate) const ADC: usize = 8;
pub(crate) const RTC: usize = 9;
/// CLK_SYS_RESUS_CTRL
const RESUS_ENABLE: u32 = 1 << 8;
/// Bit ENABLE of CLK_x_CTRL. CLK_REF and CLK_SYS have none.
const ENABLE: u32 = 1 << 11;

#[derive(Debug, Clone, Copy, Default)]
struct Generator {
    ctrl: u32,
    div: u32,
}

#[derive(Debug, Clone, Copy)]
struct Pll {
    cs: u32,
    pwr: u32,
    fbdiv: u32,
    prim: u32,
    locked_at: Cycles,
}

impl Pll {
    /// Section 2.18.4: powered down, dividers at their reset values.
    const RESET: Self = Self { cs: 1, pwr: 0x2D, fbdiv: 0, prim: 0x7_7000, locked_at: NEVER };

    fn vco(&self, reference: f64) -> f64 {
        reference / f64::from((self.cs & 63).max(1)) * f64::from(self.fbdiv & 0xFFF)
    }
    fn hz(&self, reference: f64) -> f64 {
        let (one, two) = ((self.prim >> 16) & 7, (self.prim >> 12) & 7);
        if self.cs & 0x100 != 0 {
            return reference; // BYPASS
        }
        // PD, POSTDIVPD, VCOPD
        if self.pwr & 0x29 != 0 || one == 0 || two == 0 { 0.0 } else { self.vco(reference) / f64::from(one * two) }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Clocks {
    generators: [Generator; 10],
    pll: [Pll; 2],
    /// The crystal on the board, or what is fed into XIN.
    pub crystal: Option<f64>,
    xosc: [u32; 2],
    xosc_stable_at: Cycles,
    /// COUNT of the oscillator: a delay in its own periods, counted down from here.
    xosc_count: (u32, Cycles),
    rosc: [u32; 6],
    /// CTRL, whether it has happened, and since when nobody cleared it.
    resus: u32,
    pub resurrected: bool,
    fc0: [u32; 7],
    gates: [u32; 4],
    enable: u32,
    force: u32,
    /// Frequencies of the ten clocks, and of XOSC, worked out after every change.
    hz: [f64; 10],
    /// clk_sys is dead because of the crystal.
    pub complaint: Option<&'static str>,
}

/// What a write asks of the rest of the chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Change {
    Nothing,
    Rates,
    /// The oscillator that keeps the chip going stops until a pin wakes it (2.11.3).
    Dormant,
}

impl Clocks {
    pub fn new() -> Self {
        let mut generators = [Generator { ctrl: 0, div: 0x100 }; 10];
        generators[PERI].div = 0x100;
        let mut clocks = Self {
            generators,
            pll: [Pll::RESET; 2],
            crystal: None,
            xosc: [0, 0xC4],
            xosc_stable_at: NEVER,
            xosc_count: (0, 0),
            // CTRL, FREQA, FREQB, DORMANT, DIV, PHASE
            rosc: [0xAA0, 0, 0, 0, 0, 8],
            resus: 0xFF,
            resurrected: false,
            fc0: [0, 0, 0x01FF_FFFF, 1, 8, 0, 0],
            gates: [u32::MAX, 0x7FFF, u32::MAX, 0x7FFF],
            enable: 0,
            force: 0,
            hz: [0.0; 10],
            complaint: None,
        };
        clocks.work_out();
        clocks
    }

    /// CLK_SYS_RESUS, the only interrupt of the clocks.
    pub fn irq(&self) -> bool {
        (u32::from(self.resurrected) & self.enable | self.force) & 1 != 0
    }
    pub fn hz(&self, clock: usize) -> f64 {
        self.hz[clock]
    }

    fn xosc_on(&self) -> bool {
        (self.xosc[0] >> 12) & 0xFFF == 0xFAB
    }
    /// It is switched on, and nothing will ever come of it.
    pub fn misses_crystal(&self) -> bool {
        self.xosc_on() && self.crystal.is_none()
    }
    fn xosc_hz(&self) -> f64 {
        self.crystal.filter(|_| self.xosc_on()).unwrap_or(0.0)
    }
    fn rosc_hz(&self) -> f64 {
        if (self.rosc[0] >> 12) & 0xFFF == 0xD1E {
            return 0.0;
        }
        // DIV: 0xAA0 + divider, 0 for 32; anything else is 32 (2.17.6); the reset value is 16
        let div = match self.rosc[4] {
            0 => 16.0,
            0xAA0 => 32.0,
            value @ 0xAA1..=0xABF => f64::from(value - 0xAA0),
            _ => 32.0,
        };
        // the frequency ranges of CTRL are stages that are left out: LOW 8, MEDIUM 6, HIGH 4 (2.17.3)
        let stages = match self.rosc[0] & 0xFFF {
            0xFA5 => 8.0 / 6.0,
            0xFA7 => 8.0 / 4.0,
            0xFA6 => 8.0 / 2.0,
            _ => 1.0,
        };
        ROSC_HZ * 16.0 / div * stages
    }
    fn pll_hz(&self, index: usize) -> f64 {
        self.pll[index].hz(self.xosc_hz())
    }

    /// AUXSRC of each clock (2.15.7). GPIN0 and GPIN1 are not simulated and stand still.
    fn auxiliary(&self, clock: usize) -> f64 {
        const SYS_PLL: usize = 0;
        const USB_PLL: usize = 1;
        let source = (self.generators[clock].ctrl >> 5) & 15;
        match (clock, source) {
            (0..=3 | SYS, 0) | (PERI | USB..=RTC, 1) => self.pll_hz(SYS_PLL),
            (0..=3, 3) | (REF | USB..=RTC, 0) | (SYS, 1) | (PERI, 2) => self.pll_hz(USB_PLL),
            (0..=3, 4) | (SYS | USB..=RTC, 2) | (PERI, 3) => self.rosc_hz(),
            (0..=3, 5) | (SYS | USB..=RTC, 3) | (PERI, 4) => self.xosc_hz(),
            (0..=3, 6) | (PERI, 0) => self.hz[SYS],
            (0..=3, 7) => self.hz[USB],
            (0..=3, 8) => self.hz[ADC],
            (0..=3, 9) => self.hz[RTC],
            (0..=3, 10) => self.hz[REF],
            _ => 0.0,
        }
    }

    fn work_out(&mut self) {
        for clock in [REF, SYS, PERI, USB, ADC, RTC, 0, 1, 2, 3] {
            let Generator { ctrl, div } = self.generators[clock];
            let source = match clock {
                REF => match ctrl & 3 {
                    0 => self.rosc_hz(),
                    2 => self.xosc_hz(),
                    _ => self.auxiliary(clock),
                },
                SYS if ctrl & 1 == 0 => self.hz[REF],
                SYS => self.auxiliary(clock),
                _ if ctrl & ENABLE == 0 => 0.0,
                _ => self.auxiliary(clock),
            };
            // 24.8 bits, or two whole ones; zero stands for the largest
            let divider = match clock {
                PERI => 1.0,
                REF | USB | ADC => f64::from(match (div >> 8) & 3 {
                    0 => 4,
                    whole => whole,
                }),
                _ if div >> 8 == 0 => 65536.0 * 256.0,
                _ => f64::from(div) / 256.0,
            };
            self.hz[clock] = source / divider;
        }
        if self.hz[SYS] <= 0.0 && self.resus & RESUS_ENABLE != 0 && self.hz[REF] > 0.0 {
            // clk_sys goes back to clk_ref by itself (2.15.5)
            self.resurrected = true;
            self.generators[SYS].ctrl &= !1;
            self.resus &= !RESUS_ENABLE;
            return self.work_out();
        }
        if self.hz[SYS] > 0.0 {
            self.complaint = None;
        } else {
            self.complaint = Some(if self.xosc_on() && self.crystal.is_none() {
                "its program switched to the crystal, but no crystal answers at XIN and XOUT"
            } else {
                "its program switched the clock of the cores to a source that is off"
            });
        }
    }

    pub fn read(&self, offset: u32) -> u32 {
        let index = (offset / 12) as usize;
        match offset {
            0x00..=0x77 => match offset % 12 {
                0 => self.generators[index].ctrl,
                4 if index == PERI => 0,
                4 => self.generators[index].div,
                _ => match index {
                    REF => 1 << (self.generators[REF].ctrl & 3),
                    SYS => 1 << (self.generators[SYS].ctrl & 1),
                    _ => 1,
                },
            },
            0x78 => self.resus,
            0x7C => self.resurrected.into(),
            0x80..=0x97 => self.fc0[(offset as usize - 0x80) / 4],
            // STATUS: DONE, and FAIL or PASS by the limits; the result is there at once
            0x98 => {
                let khz = self.measured() / 1000.0;
                let pass = khz >= f64::from(self.fc0[1]) && khz <= f64::from(self.fc0[2]);
                if self.fc0[5] == 0 { 0 } else { (1 << 4) | u32::from(pass) | u32::from(khz == 0.0) << 28 }
            }
            0x9C => (self.measured() / 1000.0 * 32.0).round() as u32 & 0x3FFF_FFFF,
            0xA0..=0xAC => self.gates[(offset as usize - 0xA0) / 4],
            0xB0 => u32::MAX,
            0xB4 => 0x7FFF,
            0xBC => self.enable,
            0xC0 => self.force,
            0xB8 => self.resurrected.into(),
            0xC4 => self.irq().into(),
            _ => 0,
        }
    }

    /// Source of the frequency counter, FC0_SRC.
    fn measured(&self) -> f64 {
        match self.fc0[5] {
            1 => self.pll_hz(0),
            2 => self.pll_hz(1),
            3 | 4 => self.rosc_hz(),
            5 => self.xosc_hz(),
            8 => self.hz[REF],
            9 => self.hz[SYS],
            10 => self.hz[PERI],
            11 => self.hz[USB],
            12 => self.hz[ADC],
            13 => self.hz[RTC],
            _ => 0.0,
        }
    }

    pub fn write(&mut self, offset: u32, value: u32) -> Change {
        let index = (offset / 12) as usize;
        match offset {
            0x00..=0x77 => match offset % 12 {
                0 => self.generators[index].ctrl = value & if index < 4 { 0x0013_1DE0 } else { 0x0013_0CE3 },
                4 if index != PERI => {
                    self.generators[index].div = if matches!(index, REF | USB | ADC) { value & 0x300 } else { value };
                }
                _ => return Change::Nothing,
            },
            0x78 => {
                self.resus = value & 0x1_11FF;
                self.resurrected &= value & (1 << 16) == 0; // CLEAR
            }
            0x80..=0x94 => self.fc0[(offset as usize - 0x80) / 4] = value,
            0xA0..=0xAC => self.gates[(offset as usize - 0xA0) / 4] = value,
            0xBC => self.enable = value & 1,
            0xC0 => self.force = value & 1,
            _ => return Change::Nothing,
        }
        self.work_out();
        Change::Rates
    }

    pub fn read_xosc(&self, offset: u32, now: Cycles) -> u32 {
        match offset {
            0x00 => self.xosc[0],
            0x04 => {
                let stable = self.xosc_on() && now >= self.xosc_stable_at;
                u32::from(self.xosc_on()) << 12 | u32::from(stable) << 31
            }
            0x08 => 0x7761_6B65, // DORMANT: awake
            0x0C => self.xosc[1],
            0x1C => {
                let periods = now.saturating_sub(self.xosc_count.1) as f64 * self.xosc_hz() / self.hz[SYS].max(1.0);
                self.xosc_count.0.saturating_sub(periods as u32)
            }
            _ => 0,
        }
    }
    pub fn write_xosc(&mut self, offset: u32, value: u32, now: Cycles) -> Change {
        match offset {
            0x00 => {
                let was = self.xosc_on();
                self.xosc[0] = value & 0xFF_FFFF;
                if !was && self.xosc_on() {
                    // STARTUP counts 256 periods of the crystal each (2.16.3). Without a crystal nothing ever counts.
                    let periods = f64::from(self.xosc[1] & 0x3FFF) * 256.0;
                    self.xosc_stable_at = match self.crystal {
                        Some(hz) => now + (periods / hz * self.hz[SYS]) as Cycles,
                        None => NEVER,
                    };
                }
                self.work_out();
                Change::Rates
            }
            0x08 if value == 0x636F_6D61 => Change::Dormant,
            0x0C => {
                self.xosc[1] = value & 0x10_3FFF;
                Change::Nothing
            }
            0x1C => {
                self.xosc_count = (value & 0xFF, now);
                Change::Nothing
            }
            _ => Change::Nothing,
        }
    }

    pub fn read_rosc(&self, offset: u32, now: Cycles) -> u32 {
        match offset {
            0x00 => self.rosc[0],
            0x04 => self.rosc[1],
            0x08 => self.rosc[2],
            0x0C => 0x7761_6B65,
            0x10 => self.rosc[4],
            0x14 => self.rosc[5],
            0x18 => (1 << 31) | (1 << 12),
            // a sequence that looks like noise and is the same in every run
            0x1C => (now.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 61) as u32 & 1,
            _ => 0,
        }
    }
    pub fn write_rosc(&mut self, offset: u32, value: u32) -> Change {
        match offset {
            0x0C if value == 0x636F_6D61 => return Change::Dormant,
            0x00 | 0x04 | 0x08 | 0x10 | 0x14 => {
                let index = if offset == 0x10 { 4 } else { (offset / 4) as usize };
                self.rosc[index] = value;
            }
            _ => return Change::Nothing,
        }
        self.work_out();
        Change::Rates
    }

    pub fn read_pll(&self, index: usize, offset: u32, now: Cycles) -> u32 {
        let pll = &self.pll[index];
        match offset {
            0x00 => pll.cs | u32::from(now >= pll.locked_at) << 31,
            0x04 => pll.pwr,
            0x08 => pll.fbdiv,
            0x0C => pll.prim,
            _ => 0,
        }
    }
    /// True as a second value if the feedback puts the VCO outside of what it can do (2.18.2: 750 to 1600 MHz).
    pub fn write_pll(&mut self, index: usize, offset: u32, value: u32, now: Cycles) -> (Change, Option<f64>) {
        let (reference, sys) = (self.xosc_hz(), self.hz[SYS]);
        let pll = &mut self.pll[index];
        match offset {
            0x00 => pll.cs = value & 0x13F,
            0x04 => pll.pwr = value & 0x2D,
            0x08 => pll.fbdiv = value & 0xFFF,
            0x0C => pll.prim = value & 0x7_7000,
            _ => return (Change::Nothing, None),
        }
        // PD and VCOPD
        let runs = pll.pwr & 0x21 == 0 && pll.vco(reference) > 0.0;
        if !runs {
            pll.locked_at = NEVER;
        } else if pll.locked_at == NEVER || offset == 0x08 || offset == 0 {
            let periods = LOCK_PERIODS * f64::from((pll.cs & 63).max(1));
            pll.locked_at = now + (periods / reference * sys) as Cycles;
        }
        let vco = pll.vco(reference);
        self.work_out();
        (Change::Rates, (runs && offset == 0x04 && !(750e6..=1600e6).contains(&vco)).then_some(vco))
    }
    pub fn reset_pll(&mut self, index: usize) {
        self.pll[index] = Pll::RESET;
        self.work_out();
    }
    pub fn describe(&self) -> serde_json::Value {
        let whole = |clock: usize| self.hz[clock].round() as u64;
        serde_json::json!({ "cpu_hz": whole(SYS), "ref_hz": whole(REF), "peri_hz": whole(PERI), "usb_hz": whole(USB), "adc_hz": whole(ADC), "rtc_hz": whole(RTC) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clocks_of_the_sdk() {
        let mut clocks = Clocks { crystal: Some(12e6), ..Clocks::new() };
        assert_eq!(clocks.hz(SYS), ROSC_HZ);
        clocks.write_xosc(0x0C, 47, 0);
        clocks.write_xosc(0x00, 0x00FA_BAA0, 100);
        assert_eq!(clocks.read_xosc(4, 100) >> 31, 0);
        // 47 * 256 periods of 12 MHz are 1.0027 ms, 6517 cycles of 6.5 MHz
        assert_eq!((clocks.read_xosc(4, 6_600) >> 31, clocks.read_xosc(4, 6_640) >> 31), (0, 1));
        clocks.write(0x30, 2);
        assert_eq!((clocks.hz(REF), clocks.read(0x38)), (12e6, 4));
        // 12 MHz * 125 / 6 / 2, the example of 2.18.2
        clocks.write_pll(0, 0x08, 125, 7_000);
        clocks.write_pll(0, 0x0C, 0x6_2000, 7_000);
        assert_eq!(clocks.write_pll(0, 0x04, 0x04, 7_000).1, None);
        assert_eq!(clocks.read_pll(0, 0, 7_100) >> 31, 0);
        assert_eq!(clocks.read_pll(0, 0, 9_000) >> 31, 1);
        clocks.write(0x3C, 0);
        clocks.write(0x3C, 1);
        assert_eq!(clocks.hz(SYS), 125e6);
        assert_eq!(clocks.hz(PERI), 0.0);
        clocks.write(0x48, 0x800);
        assert_eq!(clocks.hz(PERI), 125e6);
        clocks.write(0x94, 9);
        assert_eq!(clocks.read(0x9C) >> 5, 125_000);
        // a VCO of 120 MHz cannot work
        clocks.write_pll(1, 0x08, 10, 9_000);
        assert_eq!(clocks.write_pll(1, 0x04, 0x04, 9_000).1, Some(120e6));
    }

    #[test]
    fn without_a_crystal_nothing_is_ever_stable() {
        let mut clocks = Clocks::new();
        clocks.write_xosc(0x00, 0x00FA_BAA0, 0);
        assert_eq!(clocks.read_xosc(4, NEVER - 1) >> 31, 0);
        clocks.write(0x30, 2);
        assert_eq!(clocks.hz(SYS), 0.0);
        assert!(clocks.complaint.is_some());
    }
}
