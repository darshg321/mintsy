//! RCC (RM0090 chapter 7): clock tree, peripheral clock gates and resets, reset flags. Also PWR (chapter 5).
//!
//! The F1 (RM0008 chapter 7) has the same registers under other addresses, `f1_offset`, and another PLL.
use crate::chip::{Family, Gate, Unit, line};
use crate::events::{NEVER, slot};
use crate::soc::Soc;
use board::{Kind, Ns, Severity};
use cortexm::{Cycles, Memory};

/// DS8626 table 38 (page 101): 2 ms typical. Kept shorter because start-up loops count iterations, and the core model
/// does not charge flash wait states for them.
const HSE_START: Ns = 500_000;
/// DS8626 table 43: 75 to 200 us.
const PLL_LOCK: Ns = 100_000;
/// DS8626 table 39 (page 102): 2 s typical.
const LSE_START: Ns = 2_000_000_000;
const LSI_START: Ns = 15_000;
/// A program that switches to the PLL and sets the dividers of the buses a moment later has not run them too fast.
const SETTLED: Ns = 100_000;

/// Why the chip restarted; each sets its own bit in `RCC_CSR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResetCause {
    PowerOn,
    Pin,
    Software,
    IndependentWatchdog,
    WindowWatchdog,
}

impl ResetCause {
    /// `RCC_CSR` flags. NRST is pulled low by every internal reset, so PINRSTF is always set too.
    fn flags(self) -> u32 {
        const PIN: u32 = 1 << 26;
        match self {
            Self::PowerOn => PIN | 1 << 27 | 1 << 25,
            Self::Pin => PIN,
            Self::Software => PIN | 1 << 28,
            Self::IndependentWatchdog => PIN | 1 << 29,
            Self::WindowWatchdog => PIN | 1 << 30,
        }
    }
}

/// An oscillator or PLL that needs time to start.
#[derive(Debug, Clone, Copy, Default)]
struct Source {
    on: bool,
    /// `None`: never, e.g. no crystal.
    ready_at: Option<Ns>,
    /// Ready flag as of the last `rcc_update`.
    ready: bool,
}

#[derive(Debug)]
pub(crate) struct Rcc {
    family: Family,
    cr: u32,
    pllcfgr: u32,
    cfgr: u32,
    cir: u32,
    /// AHB1, AHB2, AHB3, APB1, APB2.
    pub enr: [u32; 5],
    pub rstr: [u32; 5],
    lpenr: [u32; 5],
    pub bdcr: u32,
    csr: u32,
    sscgr: u32,
    plli2scfgr: u32,
    /// PLLSAICFGR, DCKCFGR, CKGATENR and DCKCFGR2 of the later F4.
    more: [u32; 4],
    hse_hz: Option<u64>,
    lse_hz: Option<u64>,
    hsi: Source,
    hse: Source,
    pll: Source,
    pll_i2s: Source,
    pll_sai: Source,
    lsi: Source,
    lse: Source,
    /// When to look at the clocks of the buses, after the last change.
    look_at: Option<Ns>,
    /// System clock in use: 0 HSI, 1 HSE, 2 PLL.
    active: u32,
    /// HCLK cycles per APB1 and APB2 clock.
    pub apb_div: [u32; 2],
    /// HCLK cycles per timer kernel clock on APB1 and APB2.
    pub tim_div: [u32; 2],
    pub pwr_cr: u32,
    pwr_csr: u32,
}

const LPENR_RESET: [u32; 5] = [0x7E67_91FF, 0x0000_00F1, 0x0000_0001, 0x36FE_C9FF, 0x0007_5F33];

impl Rcc {
    pub fn new(family: Family, hse_hz: Option<f64>, lse_hz: Option<f64>) -> Self {
        let whole = |hz: Option<f64>| hz.filter(|h| *h >= 1.0).map(|h| h.round() as u64);
        let on = Source { on: true, ready_at: Some(0), ready: true };
        Self {
            family,
            cr: 0x81,
            pllcfgr: 0x2400_3010,
            cfgr: 0,
            cir: 0,
            // the core-coupled memory of the F4, SRAM and flash interface of the F1
            enr: [if family == Family::F1 { 0x14 } else { 0x0010_0000 }, 0, 0, 0, 0],
            rstr: [0; 5],
            lpenr: LPENR_RESET,
            bdcr: 0,
            csr: 0,
            sscgr: 0,
            plli2scfgr: 0x2000_3000,
            more: [0x2400_3000, 0, 0, 0],
            hse_hz: whole(hse_hz),
            lse_hz: whole(lse_hz),
            hsi: on,
            hse: Source::default(),
            pll: Source::default(),
            pll_i2s: Source::default(),
            pll_sai: Source::default(),
            lsi: Source::default(),
            lse: Source::default(),
            look_at: None,
            active: 0,
            apb_div: [1; 2],
            tim_div: [1; 2],
            pwr_cr: 0xC000,
            pwr_csr: 0x4000,
        }
    }

    /// Everything but the backup domain and the reset flags goes back to its reset value.
    fn restart(&mut self, cause: ResetCause) {
        let fresh = Self::new(self.family, None, None);
        *self = Self {
            hse_hz: self.hse_hz,
            lse_hz: self.lse_hz,
            bdcr: self.bdcr,
            lse: self.lse,
            // the flags stay until RMVF or power-off; LSION does not (RM0090 7.3.21)
            csr: self.csr & 0xFE00_0000 | cause.flags(),
            ..fresh
        };
        if cause == ResetCause::PowerOn {
            self.csr = cause.flags();
        }
    }

    fn hsi_hz(&self) -> u64 {
        self.family.hsi_hz()
    }
    fn pll_input_hz(&self) -> Option<u64> {
        if self.family == Family::F1 {
            // PLLSRC and PLLXTPRE, RM0008 7.3.2
            let crystal = self.hse_hz.filter(|_| self.hse.ready).map(|hz| hz >> (self.cfgr >> 17 & 1));
            return if self.cfgr >> 16 & 1 != 0 { crystal } else { self.hsi.ready.then_some(self.hsi_hz() / 2) };
        }
        if self.pllcfgr >> 22 & 1 != 0 { self.hse_hz.filter(|_| self.hse.ready) } else { self.hsi.ready.then_some(self.hsi_hz()) }
    }
    fn vco_hz(&self) -> Option<u64> {
        if self.family == Family::F1 {
            return Some(self.pll_input_hz()? * u64::from((self.cfgr >> 18 & 15) + 2).min(16)); // PLLMUL
        }
        let (m, n) = (u64::from(self.pllcfgr & 0x3F), u64::from(self.pllcfgr >> 6 & 0x1FF));
        (m >= 2).then_some(())?;
        Some(self.pll_input_hz()? * n / m)
    }
    fn sysclk_hz(&self) -> u64 {
        match self.active {
            1 => self.hse_hz.unwrap_or(self.hsi_hz()),
            2 if self.family == Family::F1 => self.vco_hz().unwrap_or(self.hsi_hz()),
            2 => self.vco_hz().map_or(self.hsi_hz(), |vco| vco / u64::from(((self.pllcfgr >> 16 & 3) + 1) * 2)),
            _ => self.hsi_hz(),
        }
    }
    fn ahb_div(&self) -> u64 {
        match self.cfgr >> 4 & 15 {
            n @ 8..=11 => 2 << (n - 8),
            n @ 12..=15 => 64 << (n - 12),
            _ => 1,
        }
    }
    /// The 48 MHz clock for USB and the random number generator, `None` while the PLL is off.
    pub fn usb_hz(&self) -> Option<u64> {
        if self.family == Family::F1 {
            // USBPRE: divided by 1.5, or not at all
            let pll = self.vco_hz().filter(|_| self.pll.ready)?;
            return Some(if self.cfgr >> 22 & 1 != 0 { pll } else { pll * 2 / 3 });
        }
        let sai = self.more[0];
        if self.more[3] >> 27 & 1 != 0 {
            // F446: the third PLL can make it, RM0390 6.3.23 and 6.3.25
            let (m, n, p) = (u64::from(sai & 0x3F), u64::from(sai >> 6 & 0x1FF), u64::from((sai >> 16 & 3) + 1) * 2);
            return (self.pll_sai.ready && m >= 2).then_some(self.pll_input_hz()? * n / m.max(1) / p);
        }
        let q = u64::from(self.pllcfgr >> 24 & 15);
        (self.pll.ready && q >= 2).then_some(())?;
        Some(self.vco_hz()? / q)
    }
    pub fn rtc_hz(&self) -> Option<u64> {
        match self.bdcr >> 8 & 3 {
            1 => self.lse_hz.filter(|_| self.lse.ready),
            2 => self.lsi.ready.then_some(self.family.lsi_hz()),
            3 if self.family == Family::F1 => self.hse_hz.filter(|_| self.hse.ready).map(|hz| hz / 128),
            3 => match self.cfgr >> 16 & 31 {
                n @ 2.. => self.hse_hz.filter(|_| self.hse.ready).map(|hz| hz / u64::from(n)),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether a peripheral gets its clock.
    #[inline]
    pub fn is_open(&self, gate: Gate) -> bool {
        gate == Gate::NONE || self.enr[usize::from(gate.register)] >> gate.bit & 1 != 0
    }
    #[inline]
    pub fn is_reset(&self, gate: Gate) -> bool {
        gate != Gate::NONE && self.rstr[usize::from(gate.register)] >> gate.bit & 1 != 0
    }

    /// HCLK cycles per clock of APB1 and APB2.
    fn apb_dividers(&self) -> [u32; 2] {
        let first = if self.family == Family::F1 { 8 } else { 10 };
        [apb_divider(self.cfgr >> first & 7), apb_divider(self.cfgr >> (first + 3) & 7)]
    }
    /// Clocks of APB2 per clock of the converters of the F1.
    pub fn adc_divider(&self) -> u64 {
        u64::from((self.cfgr >> 14 & 3) + 1) * 2
    }

    pub fn start_lsi(&mut self, now: Ns) {
        if !self.lsi.on {
            self.lsi = Source { on: true, ready_at: Some(now + LSI_START), ready: false };
        }
    }

    pub fn describe(&self) -> serde_json::Value {
        let name = ["HSI", "HSE", "PLL"][self.active.min(2) as usize];
        serde_json::json!({ "source": name, "sysclk_hz": self.sysclk_hz(), "hse_hz": self.hse_hz, "usb_hz": self.usb_hz() })
    }
}

fn apb_divider(bits: u32) -> u32 {
    if bits & 4 == 0 { 1 } else { 2 << (bits & 3) }
}

/// Where the F4 has the register that the F1 has here (RM0008 7.3.11).
fn f1_offset(offset: u32) -> u32 {
    match offset {
        0x00 => 0x00, // CR
        0x04 => 0x08, // CFGR
        0x08 => 0x0C, // CIR
        0x0C => 0x24, // APB2RSTR
        0x10 => 0x20, // APB1RSTR
        0x14 => 0x30, // AHBENR
        0x18 => 0x44, // APB2ENR
        0x1C => 0x40, // APB1ENR
        0x20 => 0x70, // BDCR
        0x24 => 0x74, // CSR
        _ => 0xFFC,
    }
}

impl Soc {
    pub(crate) fn rcc_reset(&mut self, cause: ResetCause) {
        self.rcc.restart(cause);
        self.clock.set_hz(self.now, self.chip.family.hsi_hz());
        self.rcc_update();
    }

    fn switch(source: &mut Source, on: bool, ready_at: Option<Ns>) {
        if source.on != on {
            *source = Source { on, ready_at: ready_at.filter(|_| on), ready: false };
        }
    }

    /// Bring ready flags and the system clock up to date.
    pub(crate) fn rcc_update(&mut self) {
        let now = self.ns();
        let r = &mut self.rcc;
        let mut next: Option<Ns> = None;
        let mut settled = 0;
        for (bit, source) in [
            (0, &mut r.lsi),
            (1, &mut r.lse),
            (2, &mut r.hsi),
            (3, &mut r.hse),
            (4, &mut r.pll),
            (5, &mut r.pll_i2s),
            (6, &mut r.pll_sai),
        ] {
            let Some(at) = source.ready_at.filter(|_| source.on && !source.ready) else { continue };
            if at <= now {
                source.ready = true;
                settled |= 1 << bit;
            } else {
                next = Some(next.map_or(at, |n: Ns| n.min(at)));
            }
        }
        r.cir |= settled;
        let ready = |s: &Source, bit: u32| u32::from(s.ready) << bit;
        r.cr = r.cr & 0x150D_00F9 | ready(&r.hsi, 1) | ready(&r.hse, 17);
        r.cr |= ready(&r.pll, 25) | ready(&r.pll_i2s, 27) | ready(&r.pll_sai, 29);
        r.bdcr = r.bdcr & !2 | ready(&r.lse, 1);
        r.csr = r.csr & !2 | ready(&r.lsi, 1);
        let wanted = r.cfgr & 3;
        let usable = match wanted {
            0 => r.hsi.ready,
            1 => r.hse.ready,
            2 => r.pll.ready,
            _ => false,
        };
        let mut changed = usable && r.active != wanted;
        if usable {
            r.active = wanted;
        }
        let (apb, hz) = (r.apb_dividers(), r.sysclk_hz() / r.ahb_div());
        let irq = r.cir & r.cir >> 8 & 0x7F != 0;
        self.set_irq(line::RCC, irq);
        let at = next.map_or(NEVER, |ns| self.clock.cycles_at(ns));
        self.events.set(slot::RCC, at);
        if hz != self.clock.hz() {
            self.clock.set_hz(self.now, hz);
            self.clock_moved();
            changed = true;
        }
        // timers get twice the APB clock when it is divided, or four times with TIMPRE of the later F4
        let steps = if self.rcc.more[1] >> 24 & 1 != 0 { 4 } else { 2 };
        let tim = apb.map(|d| (d / steps).max(1));
        if (apb, tim) != (self.rcc.apb_div, self.rcc.tim_div) {
            (self.rcc.apb_div, self.rcc.tim_div) = (apb, tim);
            self.timers_reclocked();
            changed = true;
        }
        if changed {
            self.check_clocks();
            self.rcc.look_at = Some(now + SETTLED);
        }
        match self.rcc.look_at {
            Some(at) if at <= now => {
                self.rcc.look_at = None;
                self.check_buses();
            }
            Some(at) => {
                let at = next.map_or(at, |next| next.min(at));
                self.events.set(slot::RCC, self.clock.cycles_at(at));
            }
            None => {}
        }
    }

    /// The buses run at the speed the program has settled on.
    fn check_buses(&mut self) {
        let limits = self.chip.limits.apb;
        for (bus, limit) in limits.into_iter().enumerate() {
            let hz = self.clock.hz() / u64::from(self.rcc.apb_div[bus]);
            // where the whole chip is too fast that has been said
            if hz > limit && self.clock.hz() <= self.chip.limits.hclk {
                let (name, hz, limit) = (self.mcu_name.clone(), hz as f64 / 1e6, limit as f64 / 1e6);
                let bus = format!("APB{}", bus + 1);
                self.fabric.report(Severity::Warning, Kind::Limits, &[&name, &bus], || {
                    format!("{name}: its {bus} bus runs at {hz:.0} MHz but is rated for {limit:.0} MHz")
                });
            }
        }
    }

    /// Limits of the datasheet and the reference manual that nothing in the chip enforces.
    pub(crate) fn check_clocks(&mut self) {
        let (r, hz) = (&self.rcc, self.clock.hz());
        let mhz = |hz: u64| hz as f64 / 1e6;
        let mut mistakes: Vec<(Severity, &str, String)> = Vec::new();
        let limits = &self.chip.limits;
        if hz > limits.hclk {
            // Betaflight's own overclocking of a 168 MHz chip stops at 240 MHz
            let (severity, end) =
                if hz > limits.hclk / 7 * 10 { (Severity::Error, "; a real chip would crash") } else { (Severity::Warning, "") };
            let text =
                format!("but is rated for {:.0} MHz; the crystal may not be the one the firmware expects", mhz(limits.hclk));
            mistakes.push((severity, "clock", format!("it runs at {:.1} MHz {text}{end}", mhz(hz))));
        } else {
            let (needed, set) = (
                (hz - 1) / limits.wait_state,
                u64::from(if r.family == Family::F1 { self.pages.wait_states() } else { self.flash.wait_states() }),
            );
            if set < needed {
                let text =
                    format!("it runs at {:.0} MHz with {set} flash wait states but needs {needed}; it will crash", mhz(hz));
                mistakes.push((Severity::Error, "wait states", text));
            }
        }
        if r.family == Family::F4
            && r.active == 2
            && let Some(input) = r.pll_input_hz()
        {
            let input = input / u64::from(r.pllcfgr & 0x3F).max(1);
            let vco = r.vco_hz().unwrap_or(0);
            if vco > 540_000_000 {
                // a quarter above its limit
                let text = "but goes up to 432 MHz: on a real chip it never locks and the firmware does not start";
                mistakes.push((Severity::Error, "PLL", format!("its PLL is asked for {:.0} MHz {text}", mhz(vco))));
            }
            if !(950_000..=2_100_000).contains(&input) {
                let text = "outside its 1 to 2 MHz range";
                mistakes.push((Severity::Warning, "PLL input", format!("its PLL input is {:.2} MHz, {text}", mhz(input))));
            } else if !(100_000_000..=432_000_000).contains(&vco) {
                let text = format!("its PLL runs at {:.0} MHz, outside its 100 to 432 MHz range", mhz(vco));
                mistakes.push((Severity::Warning, "PLL", text));
            }
        }
        for (severity, about, text) in mistakes {
            self.fabric.report(severity, Kind::Limits, &[&self.mcu_name, about], || format!("{}: {text}", self.mcu_name));
        }
    }

    pub(crate) fn rcc_read(&mut self, offset: u32) -> u32 {
        let offset = if self.chip.family == Family::F1 { f1_offset(offset) } else { offset };
        self.rcc_update();
        let r = &self.rcc;
        match offset {
            0x00 => r.cr,
            0x04 => r.pllcfgr,
            0x08 => r.cfgr & !0xC | r.active << 2,
            0x0C => r.cir,
            0x10 | 0x14 | 0x18 => r.rstr[(offset as usize - 0x10) / 4],
            0x20 | 0x24 => r.rstr[3 + (offset as usize - 0x20) / 4],
            0x30 | 0x34 | 0x38 => r.enr[(offset as usize - 0x30) / 4],
            0x40 | 0x44 => r.enr[3 + (offset as usize - 0x40) / 4],
            0x50 | 0x54 | 0x58 => r.lpenr[(offset as usize - 0x50) / 4],
            0x60 | 0x64 => r.lpenr[3 + (offset as usize - 0x60) / 4],
            0x70 => r.bdcr,
            0x74 => r.csr,
            0x80 => r.sscgr,
            0x84 => r.plli2scfgr,
            0x88..=0x94 => r.more[(offset as usize - 0x88) / 4],
            _ => 0,
        }
    }

    #[cold]
    fn report_no_crystal(&mut self) {
        let name = self.mcu_name.clone();
        self.fabric.report(Severity::Error, Kind::Silent, &[&name, "crystal"], || {
            format!(
                "the firmware switches on the external oscillator of {name}, but no crystal answers at its oscillator pins; \
                 it stays on its slow internal clock, and USB cannot work"
            )
        });
    }

    pub(crate) fn rcc_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let offset = if self.chip.family == Family::F1 { f1_offset(offset) } else { offset };
        if offset == 0x00 && value >> 16 & 1 != 0 && self.rcc.hse_hz.is_none() && !self.rcc.hse.on {
            self.report_no_crystal();
        }
        let now = self.ns();
        let backup_open = self.rcc.pwr_cr >> 8 & 1 != 0;
        let r = &mut self.rcc;
        match offset {
            0x00 => {
                r.cr = value & 0x150D_00F9;
                // the clock in use cannot be switched off (RM0090 7.3.1)
                let on = |bit: u32| value >> bit & 1 != 0;
                Self::switch(&mut r.hsi, on(0) || r.active == 0, Some(now + 2_000));
                Self::switch(&mut r.hse, on(16) || r.active == 1, r.hse_hz.map(|_| now + HSE_START));
                let input = r.pll_input_hz().is_some();
                Self::switch(&mut r.pll, on(24) || r.active == 2, input.then_some(now + PLL_LOCK));
                Self::switch(&mut r.pll_i2s, on(26), input.then_some(now + PLL_LOCK));
                Self::switch(&mut r.pll_sai, on(28), input.then_some(now + PLL_LOCK));
            }
            0x04 => {
                if !r.pll.on {
                    r.pllcfgr = value & 0x7F43_7FFF;
                }
            }
            0x08 => r.cfgr = value,
            0x0C => {
                // bits 16..23 clear the flags 0..7, bits 8..13 enable
                r.cir = r.cir & 0xFF & !(value >> 16 & 0xFF) | value & 0x7F00;
            }
            0x10 | 0x14 | 0x18 | 0x20 | 0x24 => {
                let bus = if offset < 0x20 { (offset as usize - 0x10) / 4 } else { 3 + (offset as usize - 0x20) / 4 };
                r.rstr[bus] = value;
                self.reset_units(mem, bus, value);
            }
            0x30 | 0x34 | 0x38 => r.enr[(offset as usize - 0x30) / 4] = value,
            0x40 | 0x44 => {
                r.enr[3 + (offset as usize - 0x40) / 4] = value;
                self.timers_gated();
                self.signals_moved_by(mem);
            }
            0x50 | 0x54 | 0x58 => r.lpenr[(offset as usize - 0x50) / 4] = value,
            0x60 | 0x64 => r.lpenr[3 + (offset as usize - 0x60) / 4] = value,
            0x70 if backup_open => {
                if value >> 16 & 1 != 0 {
                    r.bdcr = 1 << 16;
                    r.lse = Source::default();
                    self.rtc_backup_reset();
                } else {
                    // once chosen, the RTC's clock stays until the backup domain is reset (RM0090 7.3.20)
                    let source = if r.bdcr & 0x300 != 0 { r.bdcr & 0x300 } else { value & 0x300 };
                    r.bdcr = value & 0x8005 | source;
                    Self::switch(&mut r.lse, value & 1 != 0, r.lse_hz.map(|_| now + LSE_START));
                }
                self.rtc_clock_changed();
            }
            0x74 => {
                if value >> 24 & 1 != 0 {
                    r.csr &= 0x3; // RMVF
                }
                r.csr = r.csr & !1 | value & 1;
                Self::switch(&mut r.lsi, value & 1 != 0, Some(now + LSI_START));
            }
            0x80 => r.sscgr = value,
            0x84 => r.plli2scfgr = value,
            0x88..=0x94 => r.more[(offset as usize - 0x88) / 4] = value,
            _ => {}
        }
        self.rcc_update();
        if matches!(offset, 0x70 | 0x74) {
            self.rtc_clock_changed();
        }
    }

    /// Peripherals whose reset bit is set go back to their reset state.
    fn reset_units(&mut self, mem: &mut Memory, bus: usize, bits: u32) {
        for bit in (0..32).filter(|b| bits >> b & 1 != 0) {
            match self.chip.behind_gate(bus, bit) {
                // the F4 has one reset bit for all three converters, the F1 one for each
                Some(Unit::Adc) if self.chip.family == Family::F1 => self.adc_reset_one(self.chip.adc_behind(bus, bit)),
                Some(unit) => self.reset_unit(mem, unit),
                None => {}
            }
        }
    }

    pub(crate) fn pwr_read(&self, offset: u32) -> u32 {
        match offset {
            0x00 => self.rcc.pwr_cr & self.chip.pwr_bits,
            // BRR follows BRE, and the over-drive of the F42x is ready as soon as it is switched on (RM0090 5.5.3)
            0x04 => self.rcc.pwr_csr | (self.rcc.pwr_csr & 1 << 9) >> 6 | self.rcc.pwr_cr & 0x3_0000,
            _ => 0,
        }
    }
    pub(crate) fn pwr_write(&mut self, offset: u32, value: u32) {
        match offset {
            0x00 => {
                if value & 1 << 2 != 0 {
                    self.rcc.pwr_csr &= !1; // CWUF
                }
                if value & 1 << 3 != 0 {
                    self.rcc.pwr_csr &= !2; // CSBF
                }
                self.rcc.pwr_cr = value & self.chip.pwr_bits;
            }
            0x04 => self.rcc.pwr_csr = self.rcc.pwr_csr & 0x4003 | value & 0x0300,
            _ => {}
        }
    }

    /// Cycles per clock of APB1 (0) or APB2 (1).
    pub(crate) fn apb(&self, bus: u8) -> Cycles {
        Cycles::from(self.rcc.apb_div[usize::from(bus)])
    }
    pub(crate) fn apb1(&self) -> Cycles {
        Cycles::from(self.rcc.apb_div[0])
    }
    pub(crate) fn apb2(&self) -> Cycles {
        Cycles::from(self.rcc.apb_div[1])
    }
}
