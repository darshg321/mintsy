//! When each part of the chip next needs attention. One slot per peripheral, so nothing is allocated and the
//! common question ("is anything due?") is a single comparison.
use cortexm::Cycles;

pub(crate) const NEVER: Cycles = Cycles::MAX;

/// Slot numbers. Arrays of peripherals use `SPI + n` and so on.
pub(crate) mod slot {
    pub const BOARD: usize = 0;
    pub const USB: usize = 1;
    pub const RCC: usize = 2;
    pub const FLASH: usize = 3;
    pub const RTC: usize = 4;
    pub const WWDG: usize = 5;
    pub const COPY: usize = 6;
    pub const SPI: usize = 7;
    pub const I2C: usize = SPI + crate::chip::SPIS;
    pub const USART: usize = I2C + crate::chip::I2CS;
    pub const ADC: usize = USART + crate::chip::USARTS;
    pub const TIM: usize = ADC + crate::chip::ADCS;
    pub const COUNT: usize = TIM + crate::chip::TIMS;
}

#[derive(Debug)]
pub(crate) struct Events {
    at: [Cycles; slot::COUNT],
    next: Cycles,
}

impl Events {
    pub fn new() -> Self {
        Self { at: [NEVER; slot::COUNT], next: NEVER }
    }

    #[inline]
    pub fn next(&self) -> Cycles {
        self.next
    }

    #[inline]
    pub fn set(&mut self, slot: usize, at: Cycles) {
        let before = std::mem::replace(&mut self.at[slot], at);
        if at <= self.next {
            self.next = at;
        } else if before == self.next {
            self.next = self.at.iter().copied().fold(NEVER, Cycles::min);
        }
    }

    /// Take the earliest event at or before `now`. Its slot is cleared.
    pub fn take_due(&mut self, now: Cycles) -> Option<(usize, Cycles)> {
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
        events.set(slot::TIM, 50);
        events.set(slot::SPI, 20);
        assert_eq!(events.next(), 20);
        events.set(slot::SPI, 80);
        assert_eq!(events.next(), 50);
        assert_eq!(events.take_due(49), None);
        assert_eq!(events.take_due(100), Some((slot::TIM, 50)));
        assert_eq!(events.take_due(100), Some((slot::SPI, 80)));
        assert_eq!(events.take_due(Cycles::MAX), None);
    }
}
