//! When each part of the chip next needs attention.
use corekit::Cycles;
pub(crate) use corekit::NEVER;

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
    pub const ADC: usize = 9;
    pub const USART: usize = 10;
    pub const TIMER: usize = 14;
    pub const COUNT: usize = 20;
}

/// The calendar, and what stood in it before the clock of the I/O units stopped.
#[derive(Debug)]
pub(crate) struct Events {
    all: corekit::Events<{ slot::COUNT }>,
    paused: [Cycles; slot::COUNT],
}

impl Events {
    pub fn new() -> Self {
        Self { all: corekit::Events::new(), paused: [NEVER; slot::COUNT] }
    }
    #[inline]
    pub fn next(&self) -> Cycles {
        self.all.next()
    }
    #[inline]
    pub fn set(&mut self, slot: usize, at: Cycles) {
        self.all.set(slot, at);
    }
    pub fn take_due(&mut self, now: Cycles) -> Option<(usize, Cycles)> {
        self.all.take_due(now)
    }
    /// The clock of these units stops.
    pub fn pause(&mut self, slots: std::ops::Range<usize>) {
        for slot in slots {
            self.paused[slot] = self.all.at(slot);
            self.all.set(slot, NEVER);
        }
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
    fn units_without_a_clock_go_on_where_they_stopped() {
        let mut events = Events::new();
        events.set(slot::TIMER, 50);
        events.set(slot::SPI, 80);
        assert_eq!(events.take_due(100), Some((slot::TIMER, 50)));
        events.pause(slot::SPI..slot::TIMER);
        assert_eq!(events.next(), NEVER);
        events.resume(slot::SPI..slot::TIMER, 100);
        assert_eq!((events.take_due(100), events.take_due(180)), (None, Some((slot::SPI, 180))));
        assert_eq!(events.take_due(Cycles::MAX), None);
    }
}
