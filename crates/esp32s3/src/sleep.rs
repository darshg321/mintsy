//! Light sleep and deep sleep, and what wakes the chip (TRM 10.4). Owner: espsoc.
//!
//! Asleep, both cores and every clock of the digital system stand still; the RTC timer goes on. After light sleep the
//! firmware continues where it was, after deep sleep it starts from the reset vector.
use crate::clock::Ticks;
use crate::memory::Memory;
use crate::reset::ResetCause;
use crate::rtc::{int, reg};
use crate::soc::Soc;
use board::Level;

/// Wake-up sources, `RTC_CNTL_WAKEUP_ENA` (TRM table 10.4-3).
pub(crate) const EXT0: u32 = 1 << 0;
pub(crate) const EXT1: u32 = 1 << 1;
pub(crate) const GPIO: u32 = 1 << 2;
pub(crate) const TIMER: u32 = 1 << 3;
/// UART0, then UART1.
pub(crate) const UART: u32 = 1 << 6;
/// Sources that have a model here.
const KNOWN: u32 = EXT0 | EXT1 | GPIO | TIMER | UART | UART << 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Sleep {
    pub deep: bool,
    pub since: Ticks,
}

impl Soc {
    fn wakeup_sources(&self) -> u32 {
        self.rtc.reg(reg::WAKEUP_STATE) >> 15
    }

    /// `SLEEP_EN` was set.
    pub(crate) fn start_sleep(&mut self, mem: &mut Memory) {
        // DG_WRAP_PD_EN: the digital system loses its supply, which is what makes the sleep deep
        let deep = self.rtc.reg(reg::DIG_PWC) >> 31 != 0;
        let conf = self.rtc.reg(reg::REJECT_CONF);
        let may_reject = conf >> (if deep { 31 } else { 30 }) & 1 != 0;
        let active = self.active_pins(deep) & conf >> 12;
        if may_reject && active != 0 {
            self.rtc.set_reg(reg::REJECT_CAUSE, active);
            self.rtc_raise(int::REJECT);
            return;
        }
        let sources = self.wakeup_sources();
        if sources & !KNOWN != 0 {
            let what = format!("wake-up from sleep by source 0x{:X} (TRM table 10.4-3)", sources & !KNOWN);
            self.report_feature(crate::unit::Unit::RtcCntl, &what);
        }
        self.sleep = Some(Sleep { deep, since: self.now });
        self.stop = true;
        self.systimer_pause(true);
        self.timer_groups_pause(true);
        if deep {
            self.gpio_reset(mem); // the digital pads lose their drivers, those of the RTC part keep them
        }
        self.check_wakeup();
    }

    /// Pins that would wake the chip now.
    fn active_pins(&self, deep: bool) -> u32 {
        let r = &self.rtc;
        let level = |pad: usize| self.gpio.pin(pad).map_or(Level::Floating, |pin| self.fabric.level(pin));
        let is = |pad: usize, high: bool| level(pad) == if high { Level::High } else { Level::Low };
        let conf = r.reg(reg::EXT_WAKEUP_CONF);
        let mut active = 0;
        if is(self.gpio_ext0_pad(), conf >> 30 & 1 != 0) {
            active |= EXT0;
        }
        let chosen = r.reg(reg::EXT_WAKEUP1);
        if (0..22).any(|pad| chosen >> pad & 1 != 0 && is(pad, conf >> 31 != 0)) {
            active |= EXT1;
        }
        if self.gpio_wakes(deep) {
            active |= GPIO;
        }
        active
    }

    /// Looks at the pins while the chip sleeps. Call it after every change of the board.
    pub(crate) fn check_wakeup(&mut self) {
        let Some(sleep) = self.sleep else { return };
        let active = self.active_pins(sleep.deep) & self.wakeup_sources();
        if active != 0 {
            self.wake(active);
        }
    }

    /// `cause` has happened. Ends the sleep if it is one of the chosen sources.
    pub(crate) fn wake(&mut self, cause: u32) {
        let Some(sleep) = self.sleep else { return };
        let cause = cause & self.wakeup_sources();
        if cause == 0 {
            return;
        }
        self.sleep = None;
        self.rtc.set_reg(reg::WAKEUP_CAUSE, cause);
        if cause & EXT1 != 0 {
            let high = self.rtc.reg(reg::EXT_WAKEUP_CONF) >> 31 != 0;
            let wanted = if high { Level::High } else { Level::Low };
            let chosen = self.rtc.reg(reg::EXT_WAKEUP1);
            let hit = (0..22).filter(|pad| chosen >> pad & 1 != 0);
            let hit = hit.filter(|pad| self.gpio.pin(*pad).is_some_and(|pin| self.fabric.level(pin) == wanted));
            let status = hit.fold(0, |bits, pad| bits | 1 << pad);
            self.rtc.set_reg(reg::EXT_WAKEUP1_STATUS, status);
        }
        self.systimer_pause(false);
        self.timer_groups_pause(false);
        self.rtc_raise(int::WAKEUP);
        if sleep.deep {
            self.ask_reset(ResetCause::DeepSleep);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;
    use crate::clock::TICK_HZ;

    const RTC: u32 = 0x6000_8000;

    fn sleep_for_10_ms(deep: bool) -> Soc {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, RTC + 0x90, u32::from(deep) << 31).unwrap();
        soc.write_word(&mut mem, RTC + 0x3C, TIMER << 15).unwrap();
        soc.write_word(&mut mem, RTC + 0x04, 1360).unwrap();
        soc.write_word(&mut mem, RTC + 0x08, 1 << 16).unwrap();
        soc.write_word(&mut mem, RTC + 0x18, 1 << 31).unwrap();
        soc.run_events(&mut mem, TICK_HZ / 1000 * 9);
        assert!(soc.sleep.is_some());
        soc.run_events(&mut mem, TICK_HZ / 1000 * 11);
        assert!(soc.sleep.is_none());
        assert_eq!(soc.read_word(&mut mem, RTC + 0x130), Ok(TIMER));
        // the system timer stood still
        soc.write_word(&mut mem, 0x6002_3004, 1 << 30).unwrap();
        assert_eq!(soc.read_word(&mut mem, 0x6002_3044), Ok(16_000));
        soc
    }

    #[test]
    fn the_timer_wakes_from_light_sleep() {
        assert_eq!(sleep_for_10_ms(false).take_reset(), None);
    }

    #[test]
    fn waking_from_deep_sleep_is_a_reset() {
        assert_eq!(sleep_for_10_ms(true).take_reset(), Some((ResetCause::DeepSleep, [true; 2])));
    }

    /// What `esp_light_sleep_start` does before it sleeps again: it clears the cause of a rejection.
    #[test]
    fn a_later_change_of_the_register_does_not_send_the_chip_to_sleep_again() {
        let mut soc = sleep_for_10_ms(false);
        let (_, mut mem) = bench::bare();
        let state = soc.read_word(&mut mem, RTC + 0x18).unwrap();
        soc.write_word(&mut mem, RTC + 0x18, state | 1 << 1).unwrap();
        assert!(soc.sleep.is_none());
    }

    #[test]
    fn a_pin_wakes_the_chip() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, RTC + 0x3C, EXT1 << 15).unwrap();
        soc.write_word(&mut mem, RTC + 0xE0, 1 << 4).unwrap();
        soc.write_word(&mut mem, RTC + 0x64, 1 << 31).unwrap(); // any high
        soc.write_word(&mut mem, RTC + 0x18, 1 << 31).unwrap();
        assert!(soc.sleep.is_some());
        let pin = soc.gpio.pin(4).unwrap();
        soc.fabric.drive(pin, 3.3, 100.0);
        soc.pump(&mut mem);
        assert!(soc.sleep.is_none());
        assert_eq!(soc.read_word(&mut mem, RTC + 0xE4), Ok(1 << 4));
    }
}
