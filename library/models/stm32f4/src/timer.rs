//! The counter behind TIM1 to TIM14 (RM0090 chapters 17 to 20), as pure arithmetic on time.
//!
//! Nothing ticks. The model remembers the phase of the counter at one moment and works everything else out from
//! the elapsed cycles: its value, the flags raised meanwhile, and when the next event will be.
use crate::dma::{NO_STREAM, source};
use crate::events::NEVER;
use crate::paced::Feed;
use crate::pwm::Pwm;
use cortexm::Cycles;

pub(crate) const CEN: u32 = 1;
pub(crate) const UDIS: u32 = 1 << 1;
pub(crate) const URS: u32 = 1 << 2;
const OPM: u32 = 1 << 3;
const DIR: u32 = 1 << 4;
const CMS: u32 = 3 << 5;
const ARPE: u32 = 1 << 7;

pub(crate) const UIF: u32 = 1;
pub(crate) const CC1IF: u32 = 1 << 1;
/// DIER request enables: UDE at bit 8, CC1DE to CC4DE after it, then COMDE and TDE, in `source` order.
pub(crate) const DMA_ENABLES: u32 = 8;

/// Registers that only take effect at an update event, or at once when their preload is off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Live {
    pub psc: u32,
    pub arr: u32,
    pub ccr: [u32; 4],
}

/// Moments at which a timer event repeats: `first`, `second`, then every `step`. The first gap can differ
/// because new register values come in at the next update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Train {
    first: Cycles,
    second: Cycles,
    pub step: Cycles,
}

impl Train {
    /// A single event; `step` is only what the next one would take.
    pub fn once(at: Cycles, step: Cycles) -> Self {
        Self { first: at, second: at.saturating_add(step), step }
    }
    pub fn at(&self, index: u32) -> Cycles {
        match index {
            0 => self.first,
            n => self.second.saturating_add(Cycles::from(n - 1) * self.step),
        }
    }
    /// How many have happened by `now`.
    pub fn due(&self, now: Cycles) -> u32 {
        if now < self.first {
            0
        } else if now < self.second {
            1
        } else {
            2 + u32::try_from((now - self.second) / self.step.max(1)).unwrap_or(u32::MAX - 2)
        }
    }
}

#[derive(Debug)]
pub(crate) struct Timer {
    /// Capture/compare channels: 0, 1, 2 or 4.
    pub channels: usize,
    /// Largest count.
    pub mask: u32,
    /// Has a main output enable and a repetition counter (TIM1, TIM8).
    pub advanced: bool,
    pub cr1: u32,
    pub cr2: u32,
    pub smcr: u32,
    pub dier: u32,
    pub sr: u32,
    pub ccmr: [u32; 2],
    pub ccer: u32,
    pub psc: u32,
    pub arr: u32,
    pub rcr: u32,
    pub ccr: [u32; 4],
    pub bdtr: u32,
    pub dcr: u32,
    pub or: u32,
    pub live: Live,
    /// The RCC feeds it.
    pub clocked: bool,
    /// Update events so far.
    pub updates: u64,
    /// Overflows left before the next update event.
    pub repeats: u32,
    /// Ticks since the start of the present period, and the cycle at which that was exactly true.
    pub phase: u64,
    pub since: Cycles,
    /// HCLK cycles per kernel clock.
    pub div: u32,
    /// Events left to skip on each input channel (capture prescaler).
    pub skip: [u32; 4],
    /// DMA stream attached to each `source`.
    pub streams: [u8; source::COUNT],
    pub feeds: [Feed; source::COUNT],
    /// Items moved per `source` since `phase` was last brought up to date: not zero only while a circular
    /// stream wraps within one call.
    pub moved: [u32; source::COUNT],
    pub pwm: Pwm,
}

impl Timer {
    /// `index` is zero-based: 0 is TIM1.
    pub fn new(index: usize) -> Self {
        let mask = if matches!(index, 1 | 4) { u32::MAX } else { 0xFFFF };
        Self {
            channels: match index {
                0..=4 | 7 => 4,
                8 | 11 => 2,
                5 | 6 => 0,
                _ => 1,
            },
            mask,
            advanced: matches!(index, 0 | 7),
            cr1: 0,
            cr2: 0,
            smcr: 0,
            dier: 0,
            sr: 0,
            ccmr: [0; 2],
            ccer: 0,
            psc: 0,
            arr: mask,
            rcr: 0,
            ccr: [0; 4],
            bdtr: 0,
            dcr: 0,
            or: 0,
            live: Live { arr: mask, ..Live::default() },
            clocked: true,
            updates: 0,
            repeats: 0,
            phase: 0,
            since: 0,
            div: 1,
            skip: [0; 4],
            streams: [NO_STREAM; source::COUNT],
            feeds: Default::default(),
            moved: [0; source::COUNT],
            pwm: Pwm::default(),
        }
    }

    pub fn tick(&self) -> Cycles {
        Cycles::from(self.div) * (Cycles::from(self.live.psc) + 1)
    }
    /// The counter is blocked while ARR is zero (RM0090 17.3.1).
    pub fn running(&self) -> bool {
        self.cr1 & CEN != 0 && self.live.arr != 0 && self.clocked
    }
    fn centred(&self) -> bool {
        self.cr1 & CMS != 0
    }
    /// Ticks per counting period with this auto-reload value.
    pub fn period(&self, arr: u32) -> u64 {
        if self.centred() { u64::from(arr.max(1)) * 2 } else { u64::from(arr) + 1 }
    }
    /// Phase at which the present period ends. An up-counter that is already past ARR runs on to its limit.
    fn wrap(&self) -> u64 {
        let period = self.period(self.live.arr);
        if self.phase < period { period } else { u64::from(self.mask) + 1 }
    }

    pub fn count(&self) -> u32 {
        let arr = u64::from(self.live.arr);
        let count = if self.centred() {
            if self.phase <= arr { self.phase } else { (arr * 2).saturating_sub(self.phase) }
        } else if self.cr1 & DIR != 0 {
            arr.saturating_sub(self.phase)
        } else {
            self.phase
        };
        count as u32 & self.mask
    }
    pub fn set_count(&mut self, count: u32) {
        let (count, arr) = (u64::from(count & self.mask), u64::from(self.live.arr));
        self.phase = if !self.centred() && self.cr1 & DIR != 0 { arr.saturating_sub(count) } else { count };
    }

    /// Phase at which the counter equals `ccr`, in 1..=period. A value above ARR matches at the overflow
    /// (RM0090 17.4.5, CC1IF).
    fn match_phase(&self, ccr: u32, arr: u32) -> u64 {
        let period = self.period(arr);
        let phase = if ccr > arr {
            period
        } else if self.centred() {
            // flagged while counting down only, or up (modes 2 and 3; the second match of mode 3 is left out)
            if self.cr1 & CMS == 1 << 5 { period - u64::from(ccr) } else { u64::from(ccr) }
        } else if self.cr1 & DIR != 0 {
            u64::from(arr - ccr)
        } else {
            u64::from(ccr)
        };
        if phase == 0 { period } else { phase }
    }

    /// True if the channel is an output, so that compare matches mean something.
    pub fn is_output(&self, channel: usize) -> bool {
        channel < self.channels && self.channel_mode(channel).trailing_zeros() >= 2
    }
    /// The channel's byte in CCMR1 or CCMR2.
    pub fn channel_mode(&self, channel: usize) -> u32 {
        self.ccmr[channel / 2] >> (channel % 2 * 8) & 0xFF
    }
    /// The channel's four bits in CCER: `CCxE`, `CCxP`, `CCxNE`, `CCxNP`.
    pub fn channel_enable(&self, channel: usize) -> u32 {
        self.ccer >> (channel * 4) & 15
    }

    /// Raise the compare flags for phases in `from+1..=to`.
    fn mark(&mut self, from: u64, to: u64) {
        for channel in 0..self.channels {
            if self.is_output(channel) {
                let at = self.match_phase(self.live.ccr[channel], self.live.arr);
                if from < at && at <= to {
                    self.sr |= CC1IF << channel;
                }
            }
        }
    }

    /// Bring phase and flags up to `now`.
    pub fn advance(&mut self, now: Cycles) {
        while self.running() {
            let tick = self.tick();
            let ticks = now.saturating_sub(self.since) / tick;
            if ticks == 0 {
                return;
            }
            let left = self.wrap() - self.phase;
            if ticks < left {
                self.mark(self.phase, self.phase + ticks);
                self.phase += ticks;
                self.since += ticks * tick;
                return;
            }
            self.mark(self.phase, self.phase + left);
            self.since += left * tick;
            self.phase = 0;
            self.overflow();
            self.skip_periods(now);
        }
        self.since = now;
    }

    /// Whole periods pass in one step once nothing is waiting for the next update.
    fn skip_periods(&mut self, now: Cycles) {
        if !self.running() {
            return;
        }
        let length = self.period(self.live.arr) * self.tick();
        let whole = now.saturating_sub(self.since) / length;
        if whole > 0 && self.repeats == 0 && self.rcr == 0 && self.live == self.loaded() {
            self.mark(0, self.period(self.live.arr));
            if self.cr1 & UDIS == 0 {
                self.sr |= UIF;
                self.updates += whole;
            }
            self.since += whole * length;
        }
    }

    fn overflow(&mut self) {
        if self.repeats > 0 {
            self.repeats -= 1;
            return;
        }
        self.update(true);
        if self.cr1 & OPM != 0 {
            self.cr1 &= !CEN;
        }
    }

    /// Update event: preloaded registers take effect.
    fn update(&mut self, flag: bool) {
        self.repeats = if self.advanced { self.rcr } else { 0 };
        if self.cr1 & UDIS == 0 {
            self.updates += 1;
            self.live = self.loaded();
            if flag {
                self.sr |= UIF;
            }
        }
    }

    /// EGR.UG: restart the period and load the registers.
    pub fn force_update(&mut self, now: Cycles) {
        self.advance(now);
        self.phase = 0;
        self.since = now;
        self.update(self.cr1 & URS == 0);
    }

    /// Register values as they will be after the next update.
    fn loaded(&self) -> Live {
        Live { psc: self.psc, arr: self.arr, ccr: self.ccr }
    }

    /// Registers without preload act at once.
    pub fn load_direct(&mut self) {
        if self.cr1 & ARPE == 0 {
            // keep the count, not the phase, when a down-counter's top moves
            let count = self.count();
            self.live.arr = self.arr;
            if self.cr1 & DIR != 0 {
                self.set_count(count);
            }
        }
        for channel in 0..self.channels {
            if self.channel_mode(channel) & 8 == 0 || !self.is_output(channel) {
                self.live.ccr[channel] = self.ccr[channel];
            }
        }
    }

    /// When the present period ends.
    pub fn next_overflow(&self) -> Cycles {
        if self.running() { self.since + (self.wrap() - self.phase) * self.tick() } else { NEVER }
    }

    /// The coming update events or compare matches, whichever `source` names.
    pub fn train(&self, source: usize) -> Option<Train> {
        if !self.running() {
            return None;
        }
        let next = if self.cr1 & UDIS == 0 { self.loaded() } else { self.live };
        let tick = Cycles::from(self.div) * (Cycles::from(next.psc) + 1);
        let period = self.period(next.arr) * tick;
        let overflow = self.next_overflow();
        let on_update = source == source::UPDATE || self.cr2 & 1 << 3 != 0; // CCDS moves the CCx requests too
        if on_update {
            let step = period * (Cycles::from(if self.advanced { self.rcr } else { 0 }) + 1);
            let first = overflow + Cycles::from(self.repeats) * self.period(self.live.arr) * self.tick();
            return Some(Train { first, second: first + step, step });
        }
        let channel = source.checked_sub(source::CHANNEL).filter(|c| self.is_output(*c))?;
        let after = overflow + self.match_phase(next.ccr[channel], next.arr) * tick;
        let here = self.match_phase(self.live.ccr[channel], self.live.arr);
        let (first, second) =
            if here > self.phase { (self.since + (here - self.phase) * self.tick(), after) } else { (after, after + period) };
        Some(Train { first, second, step: period })
    }

    /// Next moment that raises an interrupt.
    pub fn next_interrupt(&self) -> Cycles {
        let mut at = NEVER;
        if self.dier & UIF != 0 && self.sr & UIF == 0 && self.cr1 & UDIS == 0 {
            at = self.train(source::UPDATE).map_or(NEVER, |t| t.first);
        }
        for channel in 0..self.channels {
            let flag = CC1IF << channel;
            if self.dier & flag != 0 && self.sr & flag == 0 && self.is_output(channel) {
                // `train` would answer for the update when CCDS is set, but the flag still comes from the match
                let here = self.match_phase(self.live.ccr[channel], self.live.arr);
                let next = if !self.running() {
                    NEVER
                } else if here > self.phase {
                    self.since + (here - self.phase) * self.tick()
                } else {
                    self.next_overflow()
                };
                at = at.min(next);
            }
        }
        at
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counting(arr: u32, ccr: u32) -> Timer {
        let mut timer = Timer::new(7);
        (timer.arr, timer.ccr[0], timer.cr1) = (arr, ccr, CEN);
        timer.load_direct();
        timer
    }

    #[test]
    fn counts_and_flags_follow_elapsed_time() {
        let mut timer = counting(99, 10);
        timer.div = 2;
        timer.advance(18);
        assert_eq!((timer.count(), timer.sr), (9, 0));
        timer.advance(21);
        assert_eq!((timer.count(), timer.sr & CC1IF), (10, CC1IF));
        assert_eq!(timer.sr & UIF, 0);
        timer.advance(200);
        assert_eq!((timer.count(), timer.sr & UIF), (0, UIF));
        timer.advance(200 * 1_000_000 + 40);
        assert_eq!(timer.count(), 20);
    }

    #[test]
    fn a_preloaded_period_starts_after_the_present_one() {
        let mut timer = counting(99, 10);
        timer.cr1 |= ARPE;
        timer.advance(50);
        timer.arr = 199;
        timer.load_direct();
        let train = timer.train(source::CHANNEL).expect("running");
        assert_eq!((train.at(0), train.at(1), train.at(2)), (110, 310, 510));
        assert_eq!((train.due(109), train.due(110), train.due(309), train.due(510)), (0, 1, 1, 3));
        timer.advance(310);
        assert_eq!((timer.count(), timer.live.arr), (10, 199));
    }

    #[test]
    fn trains_agree_with_the_flags_step_by_step() {
        for (arr, ccr) in [(7, 0), (7, 3), (7, 7), (7, 9), (1, 1)] {
            let mut timer = counting(arr, ccr);
            timer.advance(5);
            timer.sr = 0;
            let train = timer.train(source::CHANNEL).expect("running");
            let mut seen = 0;
            for now in 6..100 {
                timer.advance(now);
                if std::mem::take(&mut timer.sr) & CC1IF != 0 {
                    assert_eq!(train.at(seen), now, "arr {arr} ccr {ccr}");
                    seen += 1;
                }
                assert_eq!(train.due(now), seen);
            }
            assert!(seen > 10);
        }
    }

    #[test]
    fn down_and_centre_aligned_counting() {
        let mut timer = counting(9, 3);
        timer.cr1 |= DIR;
        timer.set_count(9);
        timer.advance(4);
        assert_eq!((timer.count(), timer.sr & CC1IF), (5, 0));
        timer.advance(6);
        assert_eq!((timer.count(), timer.sr & CC1IF), (3, CC1IF));
        let mut timer = counting(10, 3);
        timer.cr1 |= 2 << 5;
        timer.advance(12);
        assert_eq!(timer.count(), 8);
        timer.advance(21);
        assert_eq!(timer.count(), 1);
    }

    #[test]
    fn one_pulse_mode_stops() {
        let mut timer = counting(9, 3);
        timer.cr1 |= OPM;
        timer.advance(500);
        assert_eq!((timer.cr1 & CEN, timer.count(), timer.sr & UIF), (0, 0, UIF));
        assert_eq!(timer.next_overflow(), NEVER);
    }

    #[test]
    fn repetition_counter_divides_updates() {
        let mut timer = counting(9, 3);
        timer.rcr = 3;
        timer.force_update(0);
        timer.sr = 0;
        assert_eq!(timer.train(source::UPDATE).map(|t| (t.at(0), t.at(1))), Some((40, 80)));
        timer.advance(39);
        assert_eq!(timer.sr & UIF, 0);
        timer.advance(40);
        assert_eq!(timer.sr & UIF, UIF);
    }
}
