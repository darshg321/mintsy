//! When each part of the chip next needs attention. One slot per unit, so nothing is allocated and the common question ("is
//! anything due?") is a single comparison.
use avr::Cycles;

pub(crate) const NEVER: Cycles = Cycles::MAX;

/// Slot numbers. Units that there are several of use `TIMER + n` and so on.
pub(crate) mod slot {
    pub const BOARD: usize = 0;
    pub const WATCHDOG: usize = 1;
    pub const EEPROM: usize = 2;
    pub const PROGRAM: usize = 3;
    pub const COMPARATOR: usize = 4;
    pub const USB: usize = 5;
    /// From here on they stand still while the clock of the I/O units does.
    pub const SPI: usize = 6;
    pub const TWI: usize = 7;
    pub const USI: usize = 8;
    pub const ADC: usize = 9;
    pub const USART: usize = 10;
    pub const TIMER: usize = 14;
    pub const COUNT: usize = 20;
}

#[derive(Debug)]
pub(crate) struct Events {
    at: [Cycles; slot::COUNT],
    next: Cycles,
    paused: [Cycles; slot::COUNT],
}

impl Events {
    pub fn new() -> Self {
        Self { at: [NEVER; slot::COUNT], next: NEVER, paused: [NEVER; slot::COUNT] }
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
    /// Takes the earliest event at or before `now`. Its slot is cleared.
    pub fn take_due(&mut self, now: Cycles) -> Option<(usize, Cycles)> {
        let at = self.next;
        if at > now || at == NEVER {
            return None;
        }
        let slot = self.at.iter().position(|a| *a == at)?;
        self.set(slot, NEVER);
        Some((slot, at))
    }
    /// The clock of these units stops.
    pub fn pause(&mut self, slots: std::ops::Range<usize>) {
        for slot in slots {
            self.paused[slot] = std::mem::replace(&mut self.at[slot], NEVER);
        }
        self.next = self.at.iter().copied().fold(NEVER, Cycles::min);
    }
    /// It goes on, after so many cycles.
    pub fn resume(&mut self, slots: std::ops::Range<usize>, by: Cycles) {
        for slot in slots {
            let at = std::mem::replace(&mut self.paused[slot], NEVER);
            if at != NEVER {
                self.set(slot, at + by);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn earliest_first_and_rescheduling_moves_the_deadline() {
        let mut events = Events::new();
        events.set(slot::TIMER, 50);
        events.set(slot::SPI, 20);
        assert_eq!(events.next(), 20);
        events.set(slot::SPI, 80);
        assert_eq!(events.next(), 50);
        assert_eq!(events.take_due(49), None);
        assert_eq!(events.take_due(100), Some((slot::TIMER, 50)));
        events.pause(slot::SPI..slot::TIMER);
        assert_eq!(events.next(), NEVER);
        events.resume(slot::SPI..slot::TIMER, 100);
        assert_eq!((events.take_due(100), events.take_due(180)), (None, Some((slot::SPI, 180))));
        assert_eq!(events.take_due(Cycles::MAX), None);
    }
}
