//! `RTC_CNTL` (TRM chapter 10): what goes on while the rest of the chip sleeps or is reset. The 48-bit RTC timer, the RTC and
//! the super watchdog, software resets, the stall of the cores, scratch registers, brown-out. Sleep itself is in
//! `sleep.rs`. Owner: espsoc.
use crate::chips::{Chip, Values};
use crate::clock::{RC_FAST_HZ, RC_SLOW_HZ, TICK_HZ, Ticks, ticks_of};
use crate::counter::{Bite, Watchdog};
use crate::events::{NEVER, slot};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::reset::{ResetCause, ResetDepth};
use crate::soc::Soc;
use crate::timer_group::WATCHDOG_KEY;

/// Reset values that are not zero (`soc/rtc_cntl_reg.h`).
pub(crate) const RESET: Values = &[
    (0x00, 0x1C00_A000),
    (0x1C, 0x2814_0403),
    (0x20, 0x0108_0000),
    (0x24, 0x1416_0A08),
    (0x28, 0x1020_0A08),
    (0x2C, 0x8000),
    (0x30, 0x1020_0A08),
    (0x34, 0x44_0000),
    (0x38, 0x3000),
    (0x3C, 0x6_0000),
    (0x60, 0x6_6C80),
    (0x74, 0x1158_321C),
    (0x78, 0x40_0000),
    (0x7C, 0x0AB0_BE0A),
    (0x80, 0x1_0800),
    (0x84, 0xA000_0000),
    (0x88, 0x925),
    (0x90, 0x54_5010),
    (0x94, 0xAA80_5080),
    (0x98, 0x1_3214),
    (0x9C, 0x3_0D40),
    (0xA0, 0x1_3880),
    (0xA4, 0xFFF),
    (0xA8, 0xFFF),
    (0xB0, WATCHDOG_KEY),
    (0xB4, 0x04B0_0000),
    (0xB8, SUPER_KEY),
    (0xE8, 0x43FF_0010),
    (0xF8, 0x0FF0_0000),
    (0x100, 0x10_0200),
    (0x104, 0x8A_0810),
    (0x108, 0x1000_0100),
    (0x10C, 0x8_40CC),
    (0x110, 0xF000_0102),
    (0x114, 0x7800_0000),
    (0x118, 0x5000_0000),
    (0x11C, 0x96AA_8800),
    (0x124, 0x7F_FFFF),
    (0x134, 0xC800),
    (0x140, 0x2834_0000),
    (0x148, 0x7),
];

/// Register offsets.
pub(crate) mod reg {
    pub const OPTIONS0: usize = 0x00;
    pub const SLEEP_TIMER0: usize = 0x04;
    pub const SLEEP_TIMER1: usize = 0x08;
    pub const TIME_UPDATE: usize = 0x0C;
    pub const TIME_LOW0: usize = 0x10;
    pub const STATE0: usize = 0x18;
    pub const RESET_STATE: usize = 0x38;
    pub const WAKEUP_STATE: usize = 0x3C;
    pub const INT_ENA: usize = 0x40;
    pub const INT_RAW: usize = 0x44;
    pub const INT_ST: usize = 0x48;
    pub const INT_CLR: usize = 0x4C;
    pub const EXT_WAKEUP_CONF: usize = 0x64;
    pub const REJECT_CONF: usize = 0x68;
    pub const CLK_CONF: usize = 0x74;
    pub const PWC: usize = 0x88;
    pub const DIG_PWC: usize = 0x90;
    pub const DIG_ISO: usize = 0x94;
    pub const WDT_CONFIG0: usize = 0x98;
    pub const WDT_FEED: usize = 0xAC;
    pub const WDT_KEY: usize = 0xB0;
    pub const SWD_CONF: usize = 0xB4;
    pub const SWD_KEY: usize = 0xB8;
    pub const CPU_STALL: usize = 0xBC;
    pub const LOW_POWER_ST: usize = 0xD0;
    pub const PAD_HOLD: usize = 0xD8;
    pub const DIG_PAD_HOLD: usize = 0xDC;
    pub const EXT_WAKEUP1: usize = 0xE0;
    pub const EXT_WAKEUP1_STATUS: usize = 0xE4;
    pub const BROWN_OUT: usize = 0xE8;
    pub const TOUCH_CTRL1: usize = 0x108;
    pub const USB_CONF: usize = 0x120;
    pub const REJECT_CAUSE: usize = 0x128;
    pub const OPTION1: usize = 0x12C;
    pub const WAKEUP_CAUSE: usize = 0x130;
    pub const INT_ENA_SET: usize = 0x138;
    pub const INT_ENA_CLR: usize = 0x13C;
    pub const DATE: usize = 0x1FC;
    /// Only in the ESP32-C3.
    pub const GPIO_WAKEUP: usize = 0x310;
}

/// Bits of the interrupt registers.
pub(crate) mod int {
    pub const WAKEUP: u32 = 1 << 0;
    pub const REJECT: u32 = 1 << 1;
    pub const WATCHDOG: u32 = 1 << 3;
    pub const BROWN_OUT: u32 = 1 << 9;
    pub const MAIN_TIMER: u32 = 1 << 10;
}

/// Opens the registers of the super watchdog (TRM 13.3.2).
const SUPER_KEY: u32 = 0x8F1D_312A;
/// "Slightly less than one second" (TRM 13.3). The manual does not say so, but it cannot run in download mode: neither the ROM
/// nor `esptool` on a UART feeds it, and chips stay in that mode for minutes.
const SUPER_TICKS: Ticks = TICK_HZ / 100 * 95;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SlowClock {
    RcSlow,
    Crystal32k,
    /// `RC_FAST_CLK` by 256.
    RcFastDiv,
}

/// The RTC timer. It goes on through every reset but power-on, and its clock is no whole number of ticks.
#[derive(Debug, Clone, Copy)]
struct RtcTimer {
    value: u64,
    since: Ticks,
    /// 0: its clock stands still.
    hz: u64,
}

impl RtcTimer {
    fn at(&self, now: Ticks) -> u64 {
        self.value + (u128::from(now - self.since) * u128::from(self.hz) / u128::from(TICK_HZ)) as u64
    }
    fn reaches(&self, value: u64) -> Ticks {
        if self.hz == 0 { NEVER } else { self.since + ticks_of(value.saturating_sub(self.value), self.hz) }
    }
}

#[derive(Debug)]
pub(crate) struct Rtc {
    regs: [u32; 0x100],
    timer: RtcTimer,
    shown: u64,
    /// `MAIN_TIMER_ALARM_EN` was written and the alarm has not struck.
    pub alarm: bool,
    watchdog: Watchdog,
    super_fed: Ticks,
    /// `RESET_CAUSE_PROCPU` and `_APPCPU`.
    pub causes: [ResetCause; 2],
}

impl Rtc {
    /// `FORCE_DOWNLOAD_BOOT`: resets that leave this register alone end in download mode, as if GPIO0 were low (TRM chapter 8).
    /// Arduino uses it when the computer asks for a new program over USB OTG.
    pub fn forces_download(&self) -> bool {
        self.reg(reg::OPTION1) & 1 != 0
    }
    /// `SW_HW_USB_PHY_SEL`: the choice is `SW_USB_PHY_SEL`, 1 for USB OTG.
    pub fn gives_usb_to_otg(&self) -> bool {
        self.reg(reg::USB_CONF) >> 19 & 3 == 3
    }
    pub fn new(chip: &Chip) -> Self {
        let mut rtc = Self {
            regs: [0; 0x100],
            timer: RtcTimer { value: 0, since: 0, hz: RC_SLOW_HZ },
            shown: 0,
            alarm: false,
            watchdog: Watchdog::new(),
            super_fed: 0,
            causes: [ResetCause::Chip; 2],
        };
        rtc.restore(chip);
        rtc
    }
    fn restore(&mut self, chip: &Chip) {
        self.regs = [0; 0x100];
        for (offset, value) in chip.rtc_reset {
            self.regs[offset / 4] = *value;
        }
    }

    pub fn reg(&self, offset: usize) -> u32 {
        self.regs[offset / 4]
    }
    pub fn set_reg(&mut self, offset: usize, value: u32) {
        self.regs[offset / 4] = value;
    }

    /// `SW_STALL_APPCPU` holds 0x86 in two pieces, six bits in one register and two in another. The same for the PRO CPU.
    pub fn stalls(&self, core: usize) -> bool {
        let (high, low) = (self.reg(reg::CPU_STALL), self.reg(reg::OPTIONS0));
        let (high, low) = if core == 0 { (high >> 26, low >> 2) } else { (high >> 20, low) };
        (high & 0x3F) << 2 | low & 3 == 0x86
    }
    /// The core starts from RTC slow memory instead of the ROM (TRM 10.6).
    pub fn starts_from_rtc(&self, core: usize) -> bool {
        self.reg(reg::RESET_STATE) >> (13 - core) & 1 == 0
    }

    fn target(&self) -> u64 {
        u64::from(self.reg(reg::SLEEP_TIMER1) & 0xFFFF) << 32 | u64::from(self.reg(reg::SLEEP_TIMER0))
    }
    /// When the RTC timer gets to its alarm, if that is set.
    pub fn alarm_at(&self) -> Ticks {
        if self.alarm { self.timer.reaches(self.target()) } else { NEVER }
    }

    /// Length of a stage of the RTC watchdog. `EFUSE_WDT_DELAY_SEL` is 0, which doubles the first (TRM 13.2.2.2).
    fn hold(&self, stage: usize) -> Ticks {
        let cycles = u64::from(self.reg(reg::WDT_CONFIG0 + 4 + 4 * stage)) << u32::from(stage == 0);
        ticks_of(cycles, self.timer.hz.max(1))
    }
    fn pauses_in_sleep(&self) -> bool {
        self.reg(reg::WDT_CONFIG0) >> 9 & 1 != 0
    }
    fn guards_boot(&self) -> bool {
        self.reg(reg::WDT_CONFIG0) >> 12 & 1 != 0
    }
    /// Neither `SWD_AUTO_FEED_EN` nor `SWD_DISABLE`.
    fn super_on(&self) -> bool {
        self.reg(reg::SWD_CONF) >> 30 == 0
    }
}

impl Soc {
    pub(crate) fn slow_clock_hz(&self, clock: SlowClock) -> Option<u64> {
        match clock {
            SlowClock::RcSlow => Some(RC_SLOW_HZ),
            SlowClock::RcFastDiv => Some(RC_FAST_HZ / 256),
            SlowClock::Crystal32k => {
                self.gpio.pin(self.chip.slow_crystal).and_then(|pin| self.fabric.crystal_hz(pin)).map(|hz| hz.round() as u64)
            }
        }
    }

    /// `RTC_SLOW_CLK` was switched to another source.
    fn rtc_reclocked(&mut self) {
        let clock = [SlowClock::RcSlow, SlowClock::Crystal32k, SlowClock::RcFastDiv, SlowClock::RcSlow]
            [(self.rtc.reg(reg::CLK_CONF) >> 30) as usize];
        let hz = self.slow_clock_hz(clock).unwrap_or(0);
        if hz != self.rtc.timer.hz {
            self.rtc.timer = RtcTimer { value: self.rtc.timer.at(self.now), since: self.now, hz };
        }
    }

    /// What a reset leaves of the RTC part (TRM 7.1.3). The causes are recorded by the caller.
    pub(crate) fn rtc_reset(&mut self, depth: ResetDepth) {
        let now = self.now;
        if depth == ResetDepth::Chip {
            self.rtc = Rtc::new(self.chip);
            self.rtc.timer.since = now;
        } else if depth == ResetDepth::System {
            self.rtc.restore(self.chip);
            self.rtc.alarm = false;
        }
        if depth >= ResetDepth::Core {
            // flash boot protection comes back with every boot
            let config = self.rtc.reg(reg::WDT_CONFIG0) | 1 << 12;
            self.rtc.set_reg(reg::WDT_CONFIG0, config);
            self.rtc.set_reg(reg::CPU_STALL, 0);
            self.rtc.set_reg(reg::OPTIONS0, self.rtc.reg(reg::OPTIONS0) & !0xF);
            self.rtc.watchdog.switch(now, false);
            self.rtc.watchdog.switch(now, self.flash_boot);
            self.rtc.super_fed = now;
        }
        self.rtc_reclocked();
        self.rtc_update();
    }

    /// Whether the watchdog runs: it was switched on, or it guards the start from flash and there is one.
    pub(crate) fn rtc_guard(&mut self) {
        let on = self.rtc.reg(reg::WDT_CONFIG0) >> 31 != 0 || self.rtc.guards_boot() && self.flash_boot;
        self.rtc.watchdog.switch(self.now, on);
    }

    pub(crate) fn rtc_update(&mut self) {
        let r = &self.rtc;
        let super_at = if r.super_on() && self.flash_boot { r.super_fed + SUPER_TICKS } else { NEVER };
        let bites_at = if self.rtc_watchdog_paused() { NEVER } else { r.watchdog.next(|s| r.hold(s)) };
        let next = bites_at.min(super_at).min(r.alarm_at());
        let pending = r.reg(reg::INT_RAW) & r.reg(reg::INT_ENA) != 0;
        self.events.set(slot::RTC, next);
        self.set_source(source::RTC_CORE, pending);
    }

    pub(crate) fn rtc_raise(&mut self, bits: u32) {
        let raw = self.rtc.reg(reg::INT_RAW) | bits;
        self.rtc.set_reg(reg::INT_RAW, raw);
        self.rtc_update();
    }

    pub(crate) fn rtc_event(&mut self) {
        let now = self.now;
        if self.rtc.alarm_at() <= now {
            self.rtc.alarm = false;
            self.rtc_raise(int::MAIN_TIMER);
            self.wake(crate::sleep::TIMER);
        }
        if self.rtc.super_on() && self.flash_boot && self.rtc.super_fed + SUPER_TICKS <= now {
            self.rtc.super_fed = now;
            self.ask_reset(ResetCause::SuperWatchdog);
        }
        let holds: [Ticks; 4] = std::array::from_fn(|stage| self.rtc.hold(stage));
        while !self.rtc_watchdog_paused()
            && let Some(stage) = self.rtc.watchdog.expire(now, |s| holds[s])
        {
            let config = self.rtc.reg(reg::WDT_CONFIG0);
            let bite = Bite::from_bits(config >> (28 - 3 * stage) & 7);
            let bite = if stage == 0 && self.rtc.guards_boot() { Bite::System } else { bite };
            match bite {
                Bite::Nothing => {}
                Bite::Interrupt => self.rtc_raise(int::WATCHDOG),
                Bite::Cpu => {
                    self.ask_cpu_reset(ResetCause::RwdtCpu, [config >> 11 & 1 != 0, config >> 10 & 1 != 0]);
                    break;
                }
                Bite::Core => {
                    self.ask_reset(ResetCause::RwdtCore);
                    break;
                }
                Bite::System => {
                    self.ask_reset(ResetCause::RwdtSystem);
                    break;
                }
            }
        }
        self.rtc_update();
    }

    pub(crate) fn rtc_read(&mut self, offset: u32) -> u32 {
        let r = &self.rtc;
        match offset as usize {
            reg::TIME_LOW0 => r.shown as u32,
            0x14 => (r.shown >> 32) as u32 & 0xFFFF,
            reg::RESET_STATE => r.reg(reg::RESET_STATE) & !0xFFF | (r.causes[1] as u32) << 6 | r.causes[0] as u32,
            reg::INT_ST => r.reg(reg::INT_RAW) & r.reg(reg::INT_ENA),
            // the power state machine is idle, everything is powered (XPD bits) and may be woken
            reg::LOW_POWER_ST => 1 << 27 | 1 << 19 | 1 << 18 | 1 << 8 | 1 << 6 | 1 << 4 | 1 << 2 | 1,
            reg::DATE => 0x210_1271,
            _ => self.rtc.regs.get(offset as usize / 4).copied().unwrap_or(0),
        }
    }

    /// `RTC_CNTL_WDT_PAUSE_IN_SLP`
    fn rtc_watchdog_paused(&self) -> bool {
        self.sleep.is_some() && self.rtc.pauses_in_sleep()
    }
    /// The chip has slept for so long.
    pub(crate) fn rtc_slept(&mut self, ticks: Ticks) {
        if self.rtc.pauses_in_sleep() {
            self.rtc.watchdog.stood_still(ticks);
        }
    }

    /// Pads that keep their state whatever the peripherals want (`gpio_hold_en`, and what deep sleep needs).
    fn held_pads(&self) -> u64 {
        let (rtc_pads, (digital_pads, first)) = (self.chip.held_with_rtc, self.chip.held_digital);
        let r = &self.rtc;
        let mut held = u64::from(r.reg(reg::PAD_HOLD)) & rtc_pads;
        held |= u64::from(r.reg(reg::DIG_PAD_HOLD)) << first & digital_pads;
        if r.reg(reg::PWC) >> 21 & 1 != 0 {
            held |= rtc_pads;
        }
        // DG_PAD_FORCE_HOLD, unless DG_PAD_FORCE_UNHOLD
        if r.reg(reg::DIG_ISO) >> 14 & 3 == 2 {
            held |= digital_pads;
        }
        held
    }

    /// The supply of the chip, when it changes. The detector compares it with the threshold in the analog register
    /// `I2C_BOD_THRESHOLD`; its levels are those of ESP-IDF (`power_supply/port`).
    pub(crate) fn rtc_brown_out(&mut self, volts: f64) {
        let conf = self.rtc.reg(reg::BROWN_OUT);
        let low = conf >> 30 & 1 != 0 && volts < self.chip.brown_out[usize::from(self.regi2c.value(0x61, 5) & 7)];
        let before = conf >> 31 != 0;
        self.rtc.set_reg(reg::BROWN_OUT, conf & !(1 << 31) | u32::from(low) << 31);
        if !low || before {
            return;
        }
        if conf >> 26 & 1 != 0 {
            self.ask_reset(ResetCause::BrownOut);
        }
        self.rtc_raise(int::BROWN_OUT);
    }

    pub(crate) fn rtc_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let now = self.now;
        let offset = offset as usize;
        match offset {
            reg::OPTIONS0 => {
                self.rtc.set_reg(offset, value & !(1 << 31 | 3 << 4));
                self.stop = true; // the stall may have changed
                if value >> 31 != 0 {
                    self.ask_reset(ResetCause::Software);
                } else if value >> 4 & 3 != 0 {
                    self.ask_cpu_reset(ResetCause::SoftwareCpu, [value >> 5 & 1 != 0, value >> 4 & 1 != 0]);
                }
            }
            reg::CPU_STALL => {
                self.rtc.set_reg(offset, value);
                self.stop = true;
            }
            reg::SLEEP_TIMER1 => {
                self.rtc.set_reg(offset, value & 0xFFFF);
                self.rtc.alarm |= value >> 16 & 1 != 0;
                self.rtc_update();
            }
            reg::TIME_UPDATE => {
                self.rtc.set_reg(offset, value & 0x7FFF_FFFF);
                if value >> 31 != 0 {
                    self.rtc.shown = self.rtc.timer.at(now) & 0xFFFF_FFFF_FFFF;
                }
            }
            reg::STATE0 => {
                // SLEEP_EN is over when the chip wakes: ESP-IDF sets it anew for each sleep, never clears it, and changes other
                // bits of the register in between
                self.rtc.set_reg(offset, value & !(1 << 31 | 3));
                if value & 2 != 0 {
                    self.rtc.set_reg(reg::REJECT_CAUSE, 0);
                }
                if value >> 31 != 0 {
                    self.start_sleep(mem);
                }
            }
            reg::RESET_STATE => {
                // bits 16 and 17 clear the flags of the cores in 14 and 15, 22 and 23 those of JTAG in 20 and 21
                let clear = value >> 2 & (3 << 14 | 3 << 20);
                let flags = self.rtc.reg(offset) & (3 << 14 | 3 << 20) & !clear;
                self.rtc.set_reg(offset, value & (3 << 24 | 3 << 18 | 3 << 12) | flags);
            }
            // bit 6 clears the status in the bits below
            reg::GPIO_WAKEUP => {
                let status = if value >> 6 & 1 != 0 { 0 } else { self.rtc.reg(offset) & 0x3F };
                self.rtc.set_reg(offset, value & !0x3F | status);
            }
            reg::INT_ENA => self.rtc.set_reg(offset, value & 0x1F_FFFF),
            reg::INT_ENA_SET => self.rtc.set_reg(reg::INT_ENA, self.rtc.reg(reg::INT_ENA) | value & 0x1F_FFFF),
            reg::INT_ENA_CLR => self.rtc.set_reg(reg::INT_ENA, self.rtc.reg(reg::INT_ENA) & !value),
            reg::INT_CLR => self.rtc.set_reg(reg::INT_RAW, self.rtc.reg(reg::INT_RAW) & !value),
            reg::CLK_CONF => {
                self.rtc.set_reg(offset, value);
                self.rtc_reclocked();
            }
            reg::WDT_CONFIG0..=0xA8 if self.rtc.reg(reg::WDT_KEY) == WATCHDOG_KEY => {
                self.rtc.set_reg(offset, value);
                self.rtc_guard();
            }
            reg::WDT_FEED if self.rtc.reg(reg::WDT_KEY) == WATCHDOG_KEY => {
                if value >> 31 != 0 {
                    self.rtc.watchdog.feed(now);
                }
            }
            reg::SWD_CONF if self.rtc.reg(reg::SWD_KEY) == SUPER_KEY => {
                self.rtc.set_reg(offset, value & !(3 << 28 | 3));
                if value >> 29 & 1 != 0 {
                    self.rtc.super_fed = now;
                }
            }
            reg::EXT_WAKEUP1 => {
                self.rtc.set_reg(offset, value & 0x3F_FFFF);
                if value >> 22 & 1 != 0 {
                    self.rtc.set_reg(reg::EXT_WAKEUP1_STATUS, 0);
                }
            }
            reg::BROWN_OUT => self.rtc.set_reg(offset, self.rtc.reg(offset) & 1 << 31 | value & !(1 << 31 | 1 << 29)),
            reg::PAD_HOLD | reg::DIG_PAD_HOLD | reg::PWC | reg::DIG_ISO => {
                // in DIG_ISO bits 9 and 10 are the state of the automatic hold and its clear bit
                let kept = if offset == reg::DIG_ISO { value & !(3 << 9) } else { value };
                self.rtc.set_reg(offset, kept);
                let held = self.held_pads();
                self.gpio_hold(mem, held);
            }
            reg::USB_CONF => {
                self.rtc.set_reg(offset, value);
                self.usb_select_phy(mem, self.rtc.gives_usb_to_otg());
            }
            // read only, or locked
            reg::TIME_LOW0
            | 0x14
            | reg::INT_RAW
            | reg::INT_ST
            | reg::WDT_CONFIG0..=0xA8
            | reg::WDT_FEED
            | reg::SWD_CONF
            | reg::LOW_POWER_ST
            | 0xD4
            | reg::EXT_WAKEUP1_STATUS
            | reg::REJECT_CAUSE
            | reg::WAKEUP_CAUSE => {}
            _ => {
                if let Some(register) = self.rtc.regs.get_mut(offset / 4) {
                    *register = value;
                }
            }
        }
        self.rtc_update();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;

    const RTC: u32 = 0x6000_8000;

    #[test]
    fn the_rtc_timer_counts_the_slow_clock_through_a_core_reset() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, RTC + 0xB8, SUPER_KEY).unwrap();
        soc.write_word(&mut mem, RTC + 0xB4, 1 << 30).unwrap();
        soc.run_events(&mut mem, TICK_HZ);
        soc.reset(&mut mem, ResetCause::Software, [true; 2]);
        soc.run_events(&mut mem, 2 * TICK_HZ);
        soc.write_word(&mut mem, RTC + 0x0C, 1 << 31).unwrap();
        assert_eq!(soc.read_word(&mut mem, RTC + 0x10), Ok(2 * 136_000));
        assert_eq!(soc.read_word(&mut mem, RTC + 0x38).unwrap() & 0xFFF, 0x03 << 6 | 0x03);
    }

    #[test]
    fn scratch_registers_survive_everything_but_power_on() {
        let (mut soc, mut mem) = bench::bare();
        for (cause, kept) in [(ResetCause::Software, 77), (ResetCause::DeepSleep, 77), (ResetCause::Chip, 0)] {
            soc.write_word(&mut mem, RTC + 0x50, 77).unwrap();
            soc.reset(&mut mem, cause, [true; 2]);
            assert_eq!(soc.read_word(&mut mem, RTC + 0x50), Ok(kept));
        }
    }

    #[test]
    fn core_1_is_stalled_by_the_two_pieces_of_0x86() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, RTC, 2).unwrap(); // SW_STALL_APPCPU_C0
        assert!(!soc.rtc.stalls(1));
        soc.write_word(&mut mem, RTC + 0xBC, 0x21 << 20).unwrap(); // SW_STALL_APPCPU_C1
        assert!(soc.rtc.stalls(1) && !soc.rtc.stalls(0));
    }

    #[test]
    fn an_unfed_super_watchdog_resets_the_chip() {
        let (mut soc, mut mem) = bench::bare();
        soc.run_events(&mut mem, TICK_HZ / 2);
        assert_eq!(soc.take_reset(), None);
        soc.run_events(&mut mem, TICK_HZ);
        assert_eq!(soc.take_reset(), Some((ResetCause::SuperWatchdog, [true; 2])));
    }

    #[test]
    fn the_rtc_watchdog_is_locked_by_its_key_and_doubles_its_first_stage() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, RTC + 0xB4, 1 << 31).unwrap(); // feed the super watchdog by itself
        soc.write_word(&mut mem, RTC + 0x9C, 1360).unwrap(); // 10 ms, doubled
        soc.write_word(&mut mem, RTC + 0x98, 1 << 31 | 4 << 28).unwrap();
        soc.write_word(&mut mem, RTC + 0xB0, 1).unwrap();
        soc.write_word(&mut mem, RTC + 0x98, 0).unwrap();
        soc.run_events(&mut mem, TICK_HZ / 1000 * 19);
        assert_eq!(soc.take_reset(), None);
        soc.run_events(&mut mem, TICK_HZ / 1000 * 21);
        assert_eq!(soc.take_reset(), Some((ResetCause::RwdtSystem, [true; 2])));
    }
}
