//! Timer/Counters 0 to 5 (chapters "8-bit Timer/Counter0 with PWM", "16-bit Timer/Counter1 with PWM" and "8-bit Timer/Counter2 with PWM and
//! Asynchronous Operation" of DS40002061 and DS40002211).
//!
//! A counter is not moved tick by tick. It is known where it was at some tick of its clock, and everything until now is worked out when
//! somebody asks. An event is only scheduled for what somebody waits for: an enabled interrupt, an edge at a pad, a start of the ADC.
//!
//! The registers are in `timer_registers`.
//!
//! What happens at a match happens at the end of the count that matches, when the counter goes on (figure "Timer/Counter Timing
//! Diagram, Setting of OCF0x"), and the same goes for the edges at the pads.
use crate::chip::Chip;
use crate::events::{NEVER, slot};
use crate::ports::{Output, Signal};
use crate::soc::Soc;
use avr::Cycles;

/// PWM with a period below this is on the wire as its average.
const FAST_NS: u64 = 50_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shape {
    Normal,
    /// Clear timer on compare match.
    Ctc,
    Fast,
    /// Up and down. `true`: phase and frequency correct, compare values change at the bottom.
    Phase(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Top {
    Fixed(u16),
    /// OCRnA.
    Compare,
    /// ICRn.
    Capture,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    Stopped,
    /// The clock of the I/O units divided by this.
    Clock(u32),
    /// Edges at the pin Tn, rising ones or falling ones.
    Pin(bool),
    /// A clock of its own in hertz, divided: the 32 kHz crystal at TOSC1 (`ASSR`) or the PLL.
    Own(u32, u32),
}

/// How the registers are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Layout {
    Plain,
    /// Timer/Counter 1 of the ATtiny25, 45 and 85.
    Small,
    /// Timer/Counter 4 of the ATmega16U4 and 32U4: ten bits, channels A, B and D.
    Fast,
}

#[derive(Debug)]
pub(crate) struct Timer {
    pub n: u8,
    pub(crate) wide: bool,
    /// TCCRnA to TCCRnE, ASSR (0 for none).
    pub(crate) control: [u16; 5],
    pub(crate) asynchronous: u16,
    pub(crate) layout: Layout,
    pub channels: usize,
    /// COMnx of the channels with the meaning of the plain timers (1 toggles, 2 clears at a match on the way up, 3 sets), which of them
    /// make PWM, and which have the inverted signal on a second pad.
    pub(crate) action: [u8; 3],
    pub(crate) pwm: [bool; 3],
    pub(crate) paired: [bool; 3],
    pub(crate) shape: Shape,
    pub(crate) top: Top,
    pub(crate) source: Source,
    pub(crate) count: u16,
    pub(crate) down: bool,
    /// Tick at which the counter came to `count`.
    pub(crate) at: u64,
    /// Compare values in use, and those that were written and wait for the end of the period.
    pub(crate) compare: [u16; 3],
    pub(crate) waiting: [u16; 3],
    pub(crate) icr: u16,
    /// The one register through which the high bytes go.
    pub(crate) temp: u8,
    /// TCNTn was written: "blocks any compare match in the next timer clock cycle".
    pub(crate) blocked: bool,
    /// Compare outputs.
    pub(crate) out: [bool; 3],
    /// Edges counted at Tn.
    edges: u64,
    overflow: Option<usize>,
    matches: [Option<usize>; 3],
    capture: Option<usize>,
    /// Flags that start the ADC, as (address, mask).
    pub triggers: Option<(u16, u8)>,
}

#[derive(Debug)]
pub(crate) struct Timers {
    pub list: Vec<Timer>,
    /// Cycles during which the clock of the I/O units stood still, and since when it does.
    lost: Cycles,
    frozen: Option<Cycles>,
    /// When the shared prescaler was reset last, in cycles of the I/O clock, and the one of Timer/Counter 2.
    pub base: [Cycles; 2],
    /// TSM keeps prescalers in reset.
    pub held: [bool; 2],
    pub crystal: u64,
}

impl Timers {
    pub fn new(chip: &Chip) -> Self {
        let sources = crate::map::sources(chip);
        let list = (0..6)
            .filter_map(|n| {
                let address = |name: &str| chip.address(&name.replace('n', &n.to_string()));
                let source = |name: &str| {
                    let number = chip.interrupt(&[format!("TIMER{n}_{name}").as_str()])?;
                    sources.iter().position(|source| source.number == number)
                };
                let layout = if address("TCCRn") != 0 {
                    Layout::Small
                } else if address("TCnH") != 0 {
                    Layout::Fast
                } else {
                    Layout::Plain
                };
                let wide = address("TCNTnH") != 0;
                let control = match layout {
                    // COM1B and PWM1B are in GTCCR
                    Layout::Small => [address("TCCRn"), chip.address("GTCCR"), 0, 0, 0],
                    _ => ["TCCRnA", "TCCRnB", "TCCRnC", "TCCRnD", "TCCRnE"].map(address),
                };
                (control[0] != 0 && control[1] != 0).then(|| Timer {
                    n: n as u8,
                    wide,
                    control,
                    asynchronous: if n == 2 { chip.address("ASSR") } else { 0 },
                    layout,
                    channels: if wide && address("OCRnCL") != 0 || layout == Layout::Fast { 3 } else { 2 },
                    action: [0; 3],
                    pwm: [false; 3],
                    paired: [false; 3],
                    shape: Shape::Normal,
                    top: Top::Fixed(if wide { 0xFFFF } else { 0xFF }),
                    source: Source::Stopped,
                    count: 0,
                    down: false,
                    at: 0,
                    compare: [0; 3],
                    waiting: [0; 3],
                    icr: if layout == Layout::Plain { 0 } else { 0xFF },
                    temp: 0,
                    blocked: false,
                    out: [false; 3],
                    edges: 0,
                    overflow: source("OVF"),
                    matches: [source("COMPA"), source("COMPB"), source("COMPC").or_else(|| source("COMPD"))],
                    capture: source("CAPT"),
                    triggers: None,
                })
            })
            .collect();
        Self { list, lost: 0, frozen: None, base: [0; 2], held: [false; 2], crystal: 0 }
    }
    pub fn index(&self, n: u8) -> usize {
        self.list.iter().position(|timer| timer.n == n).unwrap_or(0)
    }
    /// Cycles of the I/O clock until now.
    pub fn io(&self, now: Cycles) -> Cycles {
        self.frozen.unwrap_or(now) - self.lost
    }
}

impl Timer {
    fn max(&self) -> u16 {
        match self.layout {
            Layout::Fast => 0x3FF,
            _ if self.wide => 0xFFFF,
            _ => 0xFF,
        }
    }
    pub fn top(&self) -> u16 {
        match self.top {
            Top::Fixed(top) => top,
            Top::Compare => self.compare[0],
            Top::Capture => self.icr,
        }
    }
    /// Highest count of this round: a counter that is already past its top goes on to the end.
    fn end(&self) -> u16 {
        if self.count > self.top() { self.max() } else { self.top() }
    }
    pub fn is_phase(&self) -> bool {
        matches!(self.shape, Shape::Phase(_))
    }
    /// Ticks of a whole period.
    fn period(&self) -> u64 {
        let top = u64::from(self.top());
        if self.is_phase() { (2 * top).max(1) } else { top + 1 }
    }
    /// Ticks until the counter leaves `value`, `None` if it never gets there.
    fn leaving(&self, value: u16) -> Option<u64> {
        let (count, value, top, end) = (u64::from(self.count), u64::from(value), u64::from(self.top()), u64::from(self.end()));
        if self.is_phase() {
            if value > top {
                return None;
            }
            let count = count.min(top);
            let steps = match (self.down, value.cmp(&count)) {
                (false, std::cmp::Ordering::Less) => (top - count) + (top - value) + 1,
                (false, _) => value - count + 1,
                (true, std::cmp::Ordering::Greater) => count + value + 1,
                (true, _) => count - value + 1,
            };
            return Some(steps);
        }
        if value >= count && value <= end {
            let steps = value - count + 1;
            return if steps == 1 && self.blocked { (value <= top).then_some(1 + self.period()) } else { Some(steps) };
        }
        (value <= top).then_some(end - count + 1 + value + 1)
    }
    /// Ticks until the counter turns or starts over.
    fn turning(&self) -> u64 {
        let count = u64::from(self.count);
        if !self.is_phase() {
            return u64::from(self.end()) - count + 1;
        }
        let top = u64::from(self.top());
        if self.down { count + 1 } else { top.saturating_sub(count) + 1 }
    }
    /// Goes on by `steps`, which end at the next turn at the latest.
    fn go(&mut self, steps: u64) {
        self.blocked = false;
        if self.is_phase() {
            let top = self.top();
            if self.down {
                if steps > u64::from(self.count) {
                    (self.count, self.down) = (1.min(top), false);
                } else {
                    self.count -= steps as u16;
                }
            } else if steps > u64::from(top.saturating_sub(self.count)) {
                (self.count, self.down) = (top.saturating_sub(1), top > 0);
            } else {
                self.count += steps as u16;
            }
        } else if steps > u64::from(self.end() - self.count) {
            self.count = 0;
        } else {
            self.count += steps as u16;
        }
        self.at += steps;
    }
}

impl Soc {
    // ---- time --------------------------------------------------------------------------------------------
    /// The prescaler of a timer: 1 for those that have one of their own.
    pub fn prescaler(&self, t: usize) -> usize {
        let timer = &self.timers.list[t];
        usize::from(timer.asynchronous != 0 || timer.layout == Layout::Small)
    }
    pub fn timer_ticks(&self, t: usize, now: Cycles) -> u64 {
        let timer = &self.timers.list[t];
        match timer.source {
            Source::Stopped => timer.at,
            Source::Pin(_) => timer.edges,
            Source::Clock(divider) => {
                let p = self.prescaler(t);
                if self.timers.held[p] { timer.at } else { (self.timers.io(now) - self.timers.base[p]) / u64::from(divider) }
            }
            Source::Own(hz, divider) => {
                (u128::from(self.clock.ns(now)) * u128::from(hz) / 1_000_000_000 / u128::from(divider)) as u64
            }
        }
    }
    /// The cycle at which a tick happens.
    fn timer_cycle(&self, t: usize, tick: u64) -> Cycles {
        match self.timers.list[t].source {
            Source::Stopped | Source::Pin(_) => NEVER,
            Source::Clock(divider) => {
                let p = self.prescaler(t);
                if self.timers.held[p] || self.timers.frozen.is_some() {
                    return NEVER;
                }
                self.timers.base[p] + tick * u64::from(divider) + self.timers.lost
            }
            Source::Own(hz, divider) => {
                let ns = (u128::from(tick) * u128::from(divider) * 1_000_000_000).div_ceil(u128::from(hz.max(1)));
                self.clock.cycles_at(ns as u64)
            }
        }
    }
    /// The clock of the I/O units stops or goes on.
    pub fn timers_freeze(&mut self, frozen: bool) {
        (0..self.timers.list.len()).for_each(|t| self.timer_sync(t));
        match (self.timers.frozen, frozen) {
            (None, true) => self.timers.frozen = Some(self.now),
            (Some(since), false) => {
                self.timers.lost += self.now - since;
                self.timers.frozen = None;
            }
            _ => {}
        }
        self.timers_schedule();
    }

    /// Brings a counter up to now, with all that happened on the way.
    pub fn timer_sync(&mut self, t: usize) {
        let ticks = self.timer_ticks(t, self.now);
        let timer = &self.timers.list[t];
        let mut left = ticks.saturating_sub(timer.at);
        if left == 0 {
            return;
        }
        while left > 0 {
            // many rounds nobody looked at all do the same: two and an even number of others are left out
            let timer = &self.timers.list[t];
            let two = 2 * timer.period();
            if left > 4 * two && timer.count <= timer.top() {
                let skipped = (left / two - 2) * two;
                self.timers.list[t].at += skipped;
                left -= skipped;
            }
            let timer = &self.timers.list[t];
            let turning = timer.turning();
            let matching = (0..timer.channels).filter_map(|c| timer.leaving(timer.compare[c]));
            let steps = matching.fold(turning, u64::min);
            if steps > left {
                self.timers.list[t].go(left);
                break;
            }
            left -= steps;
            self.timer_step(t, steps, turning == steps);
        }
    }

    /// The counter goes on to where something happens, `turns`: at the end of a round.
    fn timer_step(&mut self, t: usize, steps: u64, turns: bool) {
        let timer = &self.timers.list[t];
        let (phase, was_down) = (timer.is_phase(), timer.down);
        let matched: [bool; 3] = std::array::from_fn(|c| c < timer.channels && timer.leaving(timer.compare[c]) == Some(steps));
        let past_top = !phase && timer.count > timer.top();
        self.timers.list[t].go(steps);
        for channel in (0..3).filter(|c| matched[*c]) {
            let timer = &self.timers.list[t];
            // at the turning points the direction that follows counts
            let down = phase && if turns { !was_down } else { was_down };
            let source = timer.matches[channel];
            // fast PWM starts over at this very moment, and a compare value at the top leaves the output as it is
            if !(turns && timer.shape == Shape::Fast && timer.pwm[channel] && timer.action[channel] != 1) {
                self.timer_match(t, channel, down);
            }
            self.raise(source);
        }
        if !turns {
            return;
        }
        let timer = &self.timers.list[t];
        let (overflow, capture) = (timer.overflow, timer.capture);
        let at_top = !phase || !was_down;
        let update = match timer.shape {
            Shape::Fast => true,
            Shape::Phase(at_bottom) => at_bottom != at_top,
            _ => false,
        };
        if at_top && timer.top == Top::Capture && !past_top {
            self.raise(capture);
        }
        if update && self.timers.list[t].compare != self.timers.list[t].waiting {
            self.timers.list[t].compare = self.timers.list[t].waiting;
            self.timer_apply(t);
        }
        let timer = &self.timers.list[t];
        let overflows = match timer.shape {
            Shape::Normal | Shape::Fast => true,
            Shape::Ctc => past_top || timer.top() == timer.max(),
            Shape::Phase(_) => !at_top,
        };
        if timer.shape == Shape::Fast {
            self.timer_bottom(t);
        }
        if overflows {
            self.raise(overflow);
        }
    }

    // ---- compare outputs ---------------------------------------------------------------------------------
    /// A match does to the output what COMnx says (tables "Compare Output Mode").
    pub fn timer_match(&mut self, t: usize, channel: usize, down: bool) {
        let timer = &self.timers.list[t];
        let pwm = timer.pwm[channel];
        let level = match timer.action[channel] {
            0 => return,
            1 if !pwm || self.timer_toggles(t, channel) => !timer.out[channel],
            1 => return,
            action => (action == 3) != down,
        };
        self.timer_drive(t, channel, level);
    }
    /// Fast PWM: the outputs start over at the bottom.
    fn timer_bottom(&mut self, t: usize) {
        for channel in 0..self.timers.list[t].channels {
            let timer = &self.timers.list[t];
            match timer.action[channel] {
                2 if timer.pwm[channel] => self.timer_drive(t, channel, true),
                3 if timer.pwm[channel] => self.timer_drive(t, channel, false),
                _ => {}
            }
        }
    }
    fn timer_drive(&mut self, t: usize, channel: usize, level: bool) {
        let timer = &mut self.timers.list[t];
        if std::mem::replace(&mut timer.out[channel], level) != level {
            let n = timer.n;
            // the edge belongs to the tick, which `now` is at whenever somebody can see it
            self.signal_apply(Signal::Compare(n, channel as u8));
            if self.timers.list[t].paired[channel] {
                self.signal_apply(Signal::Inverted(n, channel as u8));
            }
        }
    }
    /// In the PWM modes COMnA = 1 toggles OCnA if OCRnA is the top, and does nothing elsewhere.
    fn timer_toggles(&self, t: usize, channel: usize) -> bool {
        let timer = &self.timers.list[t];
        channel == 0
            && timer.layout == Layout::Plain
            && (timer.top == Top::Compare || timer.wide && timer.shape == Shape::Fast && timer.top == Top::Capture)
    }
    /// Too fast for edges: high for this share of the time.
    fn timer_average(&self, t: usize, channel: usize) -> Option<f64> {
        let timer = &self.timers.list[t];
        let ns = match timer.source {
            Source::Clock(divider) => u64::from(divider) * timer.period() * 1_000_000_000 / self.clock.hz(),
            Source::Own(hz, divider) => u64::from(divider) * timer.period() * 1_000_000_000 / u64::from(hz.max(1)),
            _ => return None,
        };
        if timer.shape == Shape::Normal || ns >= FAST_NS {
            return None;
        }
        let (value, top) = (timer.compare[channel], timer.top());
        let action = timer.action[channel];
        if !timer.pwm[channel] || action == 1 {
            return (value <= top && action == 1).then_some(0.5);
        }
        let share = if timer.is_phase() {
            f64::from(value.min(top)) / f64::from(top.max(1))
        } else {
            (f64::from(value.min(top)) + 1.0) / (f64::from(top) + 1.0)
        };
        Some(if action == 3 { 1.0 - share } else { share })
    }
    /// What a compare output puts on its pad, `None` while the timer has not got it.
    /// `inverted`: the second pad, which some timers have for the opposite signal.
    pub fn timer_output(&self, n: u8, channel: u8, inverted: bool) -> Option<Output> {
        let t = self.timers.list.iter().position(|timer| timer.n == n)?;
        let channel = usize::from(channel);
        let timer = &self.timers.list[t];
        if channel >= timer.channels || inverted && !timer.paired[channel] {
            return None;
        }
        let pwm = timer.pwm[channel];
        match timer.action[channel] {
            0 => return None,
            1 if pwm && !self.timer_toggles(t, channel) => return None,
            _ => {}
        }
        match self.timer_average(t, channel).map(|share| if inverted { 1.0 - share } else { share }) {
            Some(share) if share <= 0.0 => Some(Output::Low),
            Some(share) if share >= 1.0 => Some(Output::High),
            Some(share) => Some(Output::Average(share)),
            None => Some(Output::from(timer.out[channel] != inverted)),
        }
    }

    // ---- scheduling --------------------------------------------------------------------------------------
    /// Ticks until something that somebody waits for, or with `all` until anything that a register shows.
    fn timer_next(&self, t: usize, all: bool) -> Option<u64> {
        let timer = &self.timers.list[t];
        let mut next: Option<u64> = None;
        let mut take = |steps: Option<u64>| next = [next, steps].into_iter().flatten().min();
        let triggers =
            |source: Option<usize>| timer.triggers.is_some() && source.is_some_and(|s| Some(self.flag_of(s)) == timer.triggers);
        let mut edges = false;
        for channel in 0..timer.channels {
            let driven = timer.action[channel] != 0
                && [Signal::Compare(timer.n, channel as u8), Signal::Inverted(timer.n, channel as u8)]
                    .into_iter()
                    .any(|signal| self.signal_is_output(signal))
                && self.timer_average(t, channel).is_none();
            edges |= driven;
            if all || driven || self.is_awaited(timer.matches[channel]) || triggers(timer.matches[channel]) {
                take(timer.leaving(timer.compare[channel]));
            }
        }
        let pwm = matches!(timer.shape, Shape::Fast | Shape::Phase(_));
        let captures = timer.top == Top::Capture && self.is_awaited(timer.capture);
        // new compare values start at the end of a round
        let changes = pwm && timer.compare != timer.waiting && timer.action != [0; 3];
        if all || edges && pwm || captures || changes || self.is_awaited(timer.overflow) || triggers(timer.overflow) {
            take(Some(timer.turning()));
        }
        next
    }
    pub fn timer_schedule(&mut self, t: usize) {
        let at = self.timer_next(t, false).map_or(NEVER, |steps| self.timer_cycle(t, self.timers.list[t].at + steps));
        self.events.set(slot::TIMER + t, at);
    }
    pub fn timers_schedule(&mut self) {
        (0..self.timers.list.len()).for_each(|t| self.timer_schedule(t));
    }
    pub fn timer_event(&mut self, t: usize) {
        if t >= self.timers.list.len() {
            return;
        }
        self.timer_sync(t);
        self.timer_schedule(t);
    }
    /// The outputs again, after the mode or a compare value has changed.
    pub fn timer_apply(&mut self, t: usize) {
        let (n, channels) = (self.timers.list[t].n, self.timers.list[t].channels);
        for channel in 0..channels as u8 {
            self.signal_apply(Signal::Compare(n, channel));
            if self.timers.list[t].layout != Layout::Plain {
                self.signal_apply(Signal::Inverted(n, channel));
            }
        }
    }
    /// The CPU has another clock.
    pub fn timer_reclocked(&mut self, t: usize) {
        self.timer_apply(t);
        self.timer_schedule(t);
    }
    /// A flag register or an enable register is about to be used: brings those timers up to date that it belongs to.
    pub fn timers_sync(&mut self, address: u16) {
        for t in 0..self.timers.list.len() {
            let timer = &self.timers.list[t];
            let mine =
                |source: Option<usize>| source.is_some_and(|s| self.flag_of(s).0 == address || self.enable_of(s).0 == address);
            if mine(timer.overflow) {
                self.timer_sync(t);
            }
        }
    }
    /// Until when a counter or its flags stay as they are.
    pub fn timer_steady(&self, address: u16, now: Cycles) -> Cycles {
        let mut until = NEVER;
        for (t, timer) in self.timers.list.iter().enumerate() {
            let is_flag = timer.overflow.is_some_and(|s| self.flag_of(s).0 == address);
            let is_register = matches!(self.kinds[usize::from(address)], crate::map::Kind::Timer(n, _) if n == timer.n);
            if !(is_flag || is_register) || timer.source == Source::Stopped {
                continue;
            }
            let ticks = self.timer_ticks(t, now);
            let next = if is_register { 1 } else { self.timer_next(t, true).unwrap_or(1).saturating_sub(ticks - timer.at) };
            until = until.min(if next == 0 { 0 } else { self.timer_cycle(t, ticks + next) });
        }
        until
    }

    // ---- pins --------------------------------------------------------------------------------------------
    pub fn timer_edge(&mut self, n: u8, high: bool) {
        let t = self.timers.index(n);
        let timer = &mut self.timers.list[t];
        if timer.n == n && timer.source == Source::Pin(high) && self.timers.frozen.is_none() {
            timer.edges += 1;
            self.timer_event(t);
        }
    }
    /// An edge at ICPn: the one that ICESn asks for keeps the count.
    pub fn timer_capture(&mut self, n: u8, high: bool) {
        let t = self.timers.index(n);
        let timer = &self.timers.list[t];
        let rising = self.reg(timer.control[1]) & 0x40 != 0;
        if timer.n != n || timer.top == Top::Capture || high != rising || self.timers.frozen.is_some() {
            return;
        }
        self.timer_sync(t);
        let timer = &mut self.timers.list[t];
        timer.icr = timer.count;
        let source = timer.capture;
        self.raise(source);
    }

    pub fn timers_reset(&mut self) {
        let crystal = self.timers.crystal;
        self.timers = Timers::new(&self.chip);
        (self.timers.crystal, self.timers.base) = (crystal, [self.now; 2]);
    }
    /// Frequency of the crystal at TOSC1, 0 without one.
    pub fn set_watch_crystal(&mut self, hz: u64) {
        self.timers.crystal = hz;
    }
}
