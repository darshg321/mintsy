//! What the cores see besides plain memory, and how their cycles turn into ticks.
//!
//! The cores take turns (`chip.rs`), so the one that runs second makes its accesses a little after the peripherals have moved
//! on. Time never goes back for them: `now` is the latest tick anybody has reached.
use crate::clock::Ticks;
use crate::events::NEVER;
use crate::memory::{BusError, CODE_WINDOW, DATA_WINDOW, Memory};
use crate::soc::Soc;
use crate::unit::{PERIPHERALS, Unit};
use corekit::{Bus, Cycles, Width};

/// A straight line from CPU cycles to ticks, begun anew whenever the CPU clock changes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timeline {
    cycle: Cycles,
    tick: Ticks,
    /// Ticks per cycle.
    step: Ticks,
}

impl Timeline {
    pub const fn new(step: Ticks) -> Self {
        Self { cycle: 0, tick: 0, step }
    }
    #[inline]
    pub fn tick(&self, cycle: Cycles) -> Ticks {
        if cycle >= self.cycle {
            self.tick + (cycle - self.cycle) * self.step
        } else {
            self.tick.saturating_sub((self.cycle - cycle) * self.step) // a core that lags behind the change
        }
    }
    #[inline]
    pub fn tick_or_never(&self, cycle: Cycles) -> Ticks {
        if cycle == Cycles::MAX { NEVER } else { self.tick(cycle) }
    }
    /// The first cycle at or after a tick.
    #[inline]
    pub fn cycle(&self, tick: Ticks) -> Cycles {
        if tick == NEVER { Cycles::MAX } else { self.cycle + tick.saturating_sub(self.tick).div_ceil(self.step) }
    }
    pub fn turn(&mut self, tick: Ticks, step: Ticks) {
        *self = Self { cycle: self.cycle(tick), tick, step };
    }
}

impl Soc {
    /// Brings the peripherals up to the moment of an access.
    #[inline]
    fn arrive(&mut self, mem: &mut Memory, core: usize, now: Cycles) {
        self.core = core;
        let tick = self.timeline.tick(now);
        if tick >= self.events.next() {
            self.run_events(mem, tick);
        }
        self.now = self.now.max(tick);
    }

    /// The cycle at which `tick` is next wanted. Kept, because the cores ask after every access.
    #[inline]
    pub(crate) fn note_deadline(&mut self) {
        let next = self.events.next().min(self.flash_done());
        if next != self.deadline.0 {
            self.deadline = (next, self.timeline.cycle(next));
        }
    }
    pub(crate) fn forget_deadline(&mut self) {
        self.deadline = (NEVER, Cycles::MAX);
        self.note_deadline();
    }

    fn in_windows(&self, address: u32) -> bool {
        let size = self.window();
        (DATA_WINDOW..DATA_WINDOW + size).contains(&address) || (CODE_WINDOW..CODE_WINDOW + size).contains(&address)
    }
}

#[inline(always)]
const fn lane(address: u32, width: Width) -> (u32, u32) {
    let mask = match width {
        Width::Byte => 0xFF,
        Width::Half => 0xFFFF,
        Width::Word => u32::MAX,
    };
    ((address & 3) * 8, mask)
}

impl Bus for Soc {
    fn read(&mut self, mem: &mut Memory, core: usize, address: u32, width: Width, now: Cycles) -> Result<u32, BusError> {
        self.arrive(mem, core, now);
        let (shift, mask) = lane(address, width);
        let value = if address >= PERIPHERALS {
            self.read_word(mem, address & !3)
        } else if self.in_windows(address) {
            self.cache_fault(address, false)
        } else {
            Err(BusError)
        };
        self.note_deadline();
        Ok(value? >> shift & mask)
    }

    fn write(
        &mut self,
        mem: &mut Memory,
        core: usize,
        address: u32,
        width: Width,
        value: u32,
        now: Cycles,
    ) -> Result<(), BusError> {
        self.arrive(mem, core, now);
        let result = if address >= PERIPHERALS {
            let (shift, mask) = lane(address, width);
            // Registers are 32 bits wide. A narrow write keeps the rest, except in a FIFO, where reading would take
            // something out.
            let keep = width != Width::Word && !(matches!(self.unit(address), Unit::Uart(_)) && address & 0xFFC == 0);
            let old = if keep { self.read_word(mem, address & !3)? } else { 0 };
            self.write_word(mem, address & !3, old & !(mask << shift) | (value & mask) << shift)
        } else if self.in_windows(address) {
            self.cache_fault(address, true).map(|_| ())
        } else {
            Err(BusError)
        };
        self.note_deadline();
        result
    }

    #[inline]
    fn deadline(&self, _core: usize) -> Cycles {
        self.deadline.1
    }

    fn tick(&mut self, mem: &mut Memory, core: usize, now: Cycles) {
        self.arrive(mem, core, now);
        self.note_deadline();
    }

    fn waits(&self, core: usize) -> bool {
        self.held[core]
    }

    fn steady(&self, _core: usize, address: u32) -> bool {
        self.is_steady(address)
    }

    fn again(&mut self, _core: usize, _now: Cycles) -> Option<Cycles> {
        self.flash_again().map(|end| self.timeline.cycle(end))
    }

    fn pass(&mut self, _core: usize, cycles: Cycles) {
        self.flash_pass(cycles * self.timeline.step);
        self.note_deadline();
    }

    #[inline]
    fn irq_lines(&self, core: usize) -> u32 {
        self.matrix.lines[core]
    }

    fn claim(&mut self, _core: usize, pending: u32) -> u32 {
        self.matrix.claim(pending)
    }

    /// `cpu_gpio_oen`, `cpu_gpio_in` and `cpu_gpio_out` (C3 TRM 1.4): the dedicated GPIOs, which the ESP32-S3 has instructions for.
    fn csr_read(&mut self, _mem: &mut Memory, core: usize, number: u32, _now: Cycles) -> Option<u32> {
        match number {
            0x803 | 0x805 if self.chip.sources.is_some() => {
                let (levels, enabled) = self.gpio_dedicated_outputs();
                Some(u32::from(if number == 0x803 { enabled } else { levels }))
            }
            0x804 if self.chip.sources.is_some() => Some(u32::from(self.gpio_dedicated_inputs(core))),
            _ => None,
        }
    }
    fn csr_write(&mut self, mem: &mut Memory, core: usize, number: u32, value: u32, now: Cycles) -> bool {
        match number {
            0x803 if self.chip.sources.is_some() => {
                self.arrive(mem, core, now);
                self.gpio_dedicated_enable(mem, value as u8);
            }
            0x805 if self.chip.sources.is_some() => self.gpio_dedicate(core, value as u8, self.timeline.tick(now)),
            _ => return false,
        }
        self.note_deadline();
        true
    }

    fn gpio_in(&mut self, core: usize, _now: Cycles) -> u8 {
        self.gpio_dedicated_inputs(core)
    }
    fn gpio_out(&mut self, core: usize, value: u8, now: Cycles) {
        self.gpio_dedicate(core, value, self.timeline.tick(now));
        self.note_deadline();
    }

    /// Something changed that the run loop has to deal with, or the other core sleeps and has just got an interrupt.
    #[inline]
    fn stop(&self, core: usize) -> bool {
        self.stop || self.other_sleeps && self.matrix.rose[1 - core]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;

    #[test]
    fn cycles_and_ticks_agree_across_a_change_of_the_clock() {
        let mut line = Timeline::new(24); // 20 MHz
        assert_eq!((line.tick(100), line.cycle(2400), line.cycle(2401)), (2400, 100, 101));
        line.turn(2400, 2); // 240 MHz
        assert_eq!((line.tick(100), line.tick(110), line.cycle(2420)), (2400, 2420, 110));
        assert_eq!(line.tick(99), 2398);
        assert_eq!(line.cycle(NEVER), Cycles::MAX);
    }

    #[test]
    fn narrow_accesses_reach_their_part_of_the_register() {
        let (mut soc, mut mem) = bench::bare();
        let scratch = 0x6000_8050; // RTC_CNTL_STORE0
        soc.write(&mut mem, 0, scratch, Width::Word, 0x1122_3344, 0).unwrap();
        soc.write(&mut mem, 0, scratch + 1, Width::Byte, 0xAA, 0).unwrap();
        soc.write(&mut mem, 1, scratch + 2, Width::Half, 0xBBCC, 0).unwrap();
        assert_eq!(soc.read(&mut mem, 0, scratch, Width::Word, 0), Ok(0xBBCC_AA44));
        assert_eq!(soc.read(&mut mem, 0, scratch + 3, Width::Byte, 0), Ok(0xBB));
        assert_eq!(soc.read(&mut mem, 0, 0x1000, Width::Word, 0), Err(BusError));
    }

    /// Without this the cores run every round of a loop that waits, and nothing but the speed would tell.
    #[test]
    fn the_cores_hear_which_registers_are_steady() {
        let (mut soc, mut mem) = bench::bare();
        soc.write(&mut mem, 0, 0x600C_0018, Width::Word, u32::MAX, 0).unwrap(); // SYSTEM_PERIP_CLK_EN0: all clocks on
        let (status, fifo) = (0x6000_001C, 0x6000_0000); // UART0
        assert!(Bus::steady(&soc, 0, status) && !Bus::steady(&soc, 0, fifo));
    }

    #[test]
    fn the_deadline_follows_what_an_access_starts() {
        let (mut soc, mut mem) = bench::bare();
        let timer = 0x6002_3000;
        soc.write(&mut mem, 0, timer + 0x1C + 4, Width::Word, 1000, 0).unwrap(); // target 0
        soc.write(&mut mem, 0, timer + 0x50, Width::Word, 1, 0).unwrap();
        soc.write(&mut mem, 0, timer, Width::Word, 0x4600_0000 | 1 << 24, 0).unwrap();
        assert_eq!(soc.deadline(0), 1000 * 30 / 24); // counts of 16 MHz at 20 MHz
    }
}
