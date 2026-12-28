//! When each part of the chip next needs attention. One slot per peripheral, so nothing is allocated and the common
//! question ("is anything due?") is a single comparison.
use crate::clock::Ticks;

pub(crate) const NEVER: Ticks = Ticks::MAX;

/// Slot numbers. Arrays of peripherals use `UART + n` and so on. `Soc::run_events` says who gets which.
pub(crate) mod slot {
    // system half
    pub const BOARD: usize = 0;
    pub const RTC: usize = 1;
    pub const SYSTIMER: usize = 2;
    pub const TIMER_GROUP: usize = 3; // 2
    pub const FLASH: usize = 5;
    pub const CRYPTO: usize = 6;
    pub const SYSTEM: usize = 7;
    // pin half
    pub const GPIO: usize = 8;
    pub const UART: usize = 9; // 3
    pub const I2C: usize = 12; // 2
    pub const SPI: usize = 14; // 2
    pub const GDMA: usize = 16; // 5 channels
    pub const I2S: usize = 21; // 2
    pub const LEDC: usize = 23;
    pub const RMT: usize = 24;
    pub const PCNT: usize = 25;
    pub const MCPWM: usize = 26; // 2
    pub const ADC: usize = 28;
    pub const USB: usize = 29;
    pub const LCD_CAM: usize = 30;
    pub const USB_OTG: usize = 31;
    pub const COUNT: usize = 32;
}

#[derive(Debug)]
pub(crate) struct Events {
    at: [Ticks; slot::COUNT],
    next: Ticks,
}

impl Events {
    pub fn new() -> Self {
        Self { at: [NEVER; slot::COUNT], next: NEVER }
    }

    #[inline]
    pub fn next(&self) -> Ticks {
        self.next
    }

    /// Ask for a call at `at`, instead of any earlier wish of this slot. `NEVER` cancels.
    #[inline]
    pub fn set(&mut self, slot: usize, at: Ticks) {
        let before = std::mem::replace(&mut self.at[slot], at);
        if at <= self.next {
            self.next = at;
        } else if before == self.next {
            self.next = self.at.iter().copied().fold(NEVER, Ticks::min);
        }
    }

    /// Take the earliest event at or before `now`. Its slot is cleared.
    pub fn take_due(&mut self, now: Ticks) -> Option<(usize, Ticks)> {
        let at = self.next;
        if at > now || at == NEVER {
            return None;
        }
        let slot = self.at.iter().position(|a| *a == at)?;
        self.set(slot, NEVER);
        Some((slot, at))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earliest_first_and_rescheduling_moves_the_deadline() {
        let mut events = Events::new();
        events.set(slot::UART, 50);
        events.set(slot::SPI, 20);
        assert_eq!(events.next(), 20);
        events.set(slot::SPI, 80);
        assert_eq!(events.next(), 50);
        assert_eq!(events.take_due(49), None);
        assert_eq!(events.take_due(100), Some((slot::UART, 50)));
        assert_eq!(events.take_due(100), Some((slot::SPI, 80)));
        assert_eq!(events.take_due(Ticks::MAX), None);
    }
}
