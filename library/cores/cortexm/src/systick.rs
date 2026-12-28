//! The 24-bit system timer. Nothing counts: the value is worked out from the cycle at which it reaches zero.

use crate::Cycles;

const ENABLE: u32 = 1;
const TICKINT: u32 = 1 << 1;
/// Set: processor clock. Clear: the external reference, HCLK/8 on STM32F4.
const CLKSOURCE: u32 = 1 << 2;
const COUNTFLAG: u32 = 1 << 16;
const MASK: u32 = 0xFF_FFFF;
/// CALIB of STM32F4: 18750 ticks of HCLK/8 at 150 MHz are 1 ms (RM0090, 10.1.3).
const CALIBRATION: u32 = 18_750;

#[derive(Debug, Clone)]
pub(crate) struct SysTick {
    control: u32,
    reload: u32,
    /// Value while stopped.
    value: u32,
    /// Value the current countdown started from.
    top: u32,
    /// Cycle at which the counter reaches zero while running; `Cycles::MAX` when that never happens.
    zero_at: Cycles,
    /// Cycles per tick of the external reference.
    reference: Cycles,
    calibration: u32,
}

impl SysTick {
    pub const fn new() -> Self {
        Self { control: 0, reload: 0, value: 0, top: 0, zero_at: Cycles::MAX, reference: 8, calibration: CALIBRATION }
    }

    pub fn set_reference(&mut self, reference: Cycles, calibration: u32, now: Cycles) {
        self.calibration = calibration;
        if reference == self.reference {
            return;
        }
        let was = self.current(now);
        self.reference = reference.max(1);
        if self.running() && self.control & CLKSOURCE == 0 && self.zero_at != Cycles::MAX {
            self.zero_at = now + u64::from(was.max(1)) * self.reference;
        }
    }

    fn running(&self) -> bool {
        self.control & ENABLE != 0
    }

    fn divider(&self) -> u64 {
        if self.control & CLKSOURCE != 0 { 1 } else { self.reference }
    }

    fn period(&self) -> u64 {
        (u64::from(self.reload) + 1) * self.divider()
    }

    #[inline(always)]
    pub fn next_event(&self) -> Cycles {
        self.zero_at
    }

    /// Account for every time the counter reached zero up to `now`. True if that raises the exception.
    pub fn advance(&mut self, now: Cycles) -> bool {
        if now < self.zero_at {
            return false;
        }
        self.control |= COUNTFLAG;
        self.top = self.reload;
        self.zero_at = if self.reload == 0 {
            Cycles::MAX // reloading zero keeps it at zero
        } else {
            let period = self.period();
            self.zero_at + ((now - self.zero_at) / period + 1) * period
        };
        self.control & TICKINT != 0
    }

    fn current(&self, now: Cycles) -> u32 {
        if !self.running() {
            return self.value;
        }
        if self.zero_at == Cycles::MAX {
            return 0;
        }
        let left = (self.zero_at - now.min(self.zero_at)).div_ceil(self.divider()) as u32;
        // The cycle at zero comes before the one that shows the reload value.
        if left > self.top { 0 } else { left }
    }

    fn start(&mut self, now: Cycles) {
        self.top = if self.value == 0 { self.reload } else { self.value };
        self.zero_at = match (self.value, self.reload) {
            (0, 0) => Cycles::MAX,
            (0, _) => now + self.period(),
            (value, _) => now + u64::from(value) * self.divider(),
        };
    }

    /// `offset` from 0xE000_E010. Call `advance` first.
    pub fn read(&mut self, offset: u32, now: Cycles) -> u32 {
        match offset {
            0 => {
                let control = self.control;
                self.control &= !COUNTFLAG;
                control
            }
            4 => self.reload,
            8 => self.current(now),
            12 => self.calibration,
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u32, value: u32, now: Cycles) {
        match offset {
            0 => {
                let was = self.current(now);
                self.control = self.control & COUNTFLAG | value & (ENABLE | TICKINT | CLKSOURCE);
                self.value = was;
                if self.running() {
                    self.start(now);
                } else {
                    self.zero_at = Cycles::MAX;
                }
            }
            4 => {
                let stuck = self.running() && self.zero_at == Cycles::MAX;
                self.reload = value & MASK;
                if stuck {
                    self.start(now);
                }
            }
            8 => {
                // any write clears the counter; it reloads on the next clock
                self.value = 0;
                self.control &= !COUNTFLAG;
                if self.running() {
                    self.start(now);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_down_and_wraps() {
        let mut timer = SysTick::new();
        timer.write(4, 9, 0);
        timer.write(8, 0, 0);
        timer.write(0, ENABLE | TICKINT | CLKSOURCE, 100);
        assert_eq!(timer.next_event(), 110);
        assert_eq!(timer.read(8, 104), 6);
        assert!(!timer.advance(109));
        assert!(timer.advance(110));
        assert_eq!(timer.read(8, 110), 0);
        assert_eq!(timer.next_event(), 120);
        assert_eq!(timer.read(8, 111), 9);
        assert_eq!((timer.read(0, 111) >> 16) & 1, 1);
        assert_eq!((timer.read(0, 111) >> 16) & 1, 0);
        assert!(timer.advance(155));
        assert_eq!(timer.next_event(), 160);
    }

    #[test]
    fn external_clock_is_eight_times_slower() {
        let mut timer = SysTick::new();
        timer.write(4, 99, 0);
        timer.write(0, ENABLE, 0);
        assert_eq!(timer.next_event(), 800);
        assert_eq!(timer.read(8, 80), 90);
        timer.write(0, 0, 80);
        assert_eq!((timer.read(8, 5000), timer.next_event()), (90, Cycles::MAX));
    }
}
