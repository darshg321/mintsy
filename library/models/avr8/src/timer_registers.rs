//! The registers of the Timer/Counters: modes, clocks, compare values. How they count is in `timer`.
use crate::map::TimerReg;
use crate::soc::Soc;
use crate::timer::{Layout, Shape, Source, Top};

/// Modes by WGM: tables "Waveform Generation Mode Bit Description".
fn mode(wide: bool, wgm: u8) -> (Shape, Top) {
    if !wide {
        return match wgm {
            1 => (Shape::Phase(false), Top::Fixed(0xFF)),
            2 => (Shape::Ctc, Top::Compare),
            3 => (Shape::Fast, Top::Fixed(0xFF)),
            5 => (Shape::Phase(false), Top::Compare),
            7 => (Shape::Fast, Top::Compare),
            _ => (Shape::Normal, Top::Fixed(0xFF)),
        };
    }
    match wgm {
        1..=3 => (Shape::Phase(false), Top::Fixed((0x100 << (wgm - 1)) - 1)),
        4 => (Shape::Ctc, Top::Compare),
        5..=7 => (Shape::Fast, Top::Fixed((0x100 << (wgm - 5)) - 1)),
        8 => (Shape::Phase(true), Top::Capture),
        9 => (Shape::Phase(true), Top::Compare),
        10 => (Shape::Phase(false), Top::Capture),
        11 => (Shape::Phase(false), Top::Compare),
        12 => (Shape::Ctc, Top::Capture),
        14 => (Shape::Fast, Top::Capture),
        15 => (Shape::Fast, Top::Compare),
        _ => (Shape::Normal, Top::Fixed(0xFFFF)),
    }
}

/// What the control registers say.
struct Setup {
    shape: Shape,
    top: Top,
    source: Source,
    action: [u8; 3],
    pwm: [bool; 3],
    paired: [bool; 3],
}

/// Tables "Compare Output Mode" of the two timers with inverted outputs: in PWM, 1 is as 2 and has both outputs.
fn paired((com, pwm): (u8, bool)) -> (u8, bool, bool) {
    match com {
        1 if pwm => (2, true, true),
        _ => (com, pwm, false),
    }
}

impl Soc {
    pub fn timer_count(&mut self, n: u8) -> u8 {
        let t = self.timers.index(n);
        self.timer_sync(t);
        let timer = &mut self.timers.list[t];
        let [low, high] = timer.count.to_le_bytes();
        timer.temp = high;
        low
    }
    pub fn timer_read(&mut self, n: u8, register: TimerReg, address: u16) -> u8 {
        let t = self.timers.index(n);
        let timer = &mut self.timers.list[t];
        match register {
            TimerReg::Control(_) => self.reg(address),
            TimerReg::CountLow => self.timer_count(n),
            TimerReg::CountHigh | TimerReg::TopHigh => timer.temp,
            TimerReg::CompareLow(c) => {
                let [low, high] = timer.waiting[usize::from(c)].to_le_bytes();
                if timer.layout == Layout::Fast {
                    timer.temp = high;
                }
                low
            }
            // the compare registers of sixteen bits are read without TEMP
            TimerReg::CompareHigh(c) => timer.waiting[usize::from(c)].to_le_bytes()[1],
            TimerReg::TopLow => {
                let [low, high] = timer.icr.to_le_bytes();
                timer.temp = high;
                low
            }
        }
    }
    pub fn timer_write(&mut self, n: u8, register: TimerReg, address: u16, value: u8) {
        let t = self.timers.index(n);
        self.timer_sync(t);
        let timer = &mut self.timers.list[t];
        let word = u16::from_le_bytes([value, if timer.wide || timer.layout == Layout::Fast { timer.temp } else { 0 }]);
        match register {
            TimerReg::CountHigh | TimerReg::CompareHigh(_) | TimerReg::TopHigh => {
                timer.temp = value;
                return;
            }
            TimerReg::CountLow => {
                (timer.count, timer.blocked) = (word, true);
                // the way down starts at the top
                timer.down &= timer.is_phase() && word < timer.top();
            }
            TimerReg::CompareLow(c) => {
                let c = usize::from(c);
                timer.waiting[c] = word;
                if matches!(timer.shape, Shape::Normal | Shape::Ctc) {
                    timer.compare[c] = word;
                }
            }
            // ICRn is only a register of the program where it is the top
            TimerReg::TopLow if timer.top == Top::Capture || timer.layout != Layout::Plain => timer.icr = word,
            TimerReg::TopLow => {}
            TimerReg::Control(which) => self.timer_control(t, which, address, value),
        }
        self.timer_apply(t);
        self.timer_schedule(t);
    }

    fn timer_control(&mut self, t: usize, which: u8, address: u16, value: u8) {
        let timer = &self.timers.list[t];
        // FOCnx, first channel first: they read as 0 and do nothing for channels that make PWM
        let (mask, force) = match (timer.layout, which) {
            (Layout::Plain, 1) if !timer.wide => (0xC0, [0x80, 0x40, 0]),
            (Layout::Plain, 2) if timer.wide => (0xE0, [0x80, 0x40, 0x20]),
            (Layout::Fast, 0) => (0x0C, [0x08, 0x04, 0]),
            (Layout::Fast, 2) => (0x02, [0, 0, 0x02]),
            _ => (0, [0; 3]),
        };
        self.set_reg(address, value & !mask);
        self.timer_setup(t);
        for channel in (0..3).filter(|c| value & force[*c] != 0) {
            if !self.timers.list[t].pwm[channel] {
                self.timer_match(t, channel, false);
            }
        }
        if self.timers.list[t].layout == Layout::Fast && which == 1 && value & 0x40 != 0 {
            self.timer_restart_prescaler(0);
            self.set_reg(address, value & !0x40);
        }
    }

    fn timer_plain(&self, t: usize) -> Setup {
        let timer = &self.timers.list[t];
        let (a, b) = (self.reg(timer.control[0]), self.reg(timer.control[1]));
        let asynchronous = timer.asynchronous != 0 && self.reg(timer.asynchronous) & 0x20 != 0 && self.timers.crystal != 0;
        let shift: [u32; 8] = if timer.asynchronous != 0 { [0, 0, 3, 5, 6, 7, 8, 10] } else { [0, 0, 3, 6, 8, 10, 0, 0] };
        let source = match b & 7 {
            0 => Source::Stopped,
            6 if timer.asynchronous == 0 => Source::Pin(false),
            7 if timer.asynchronous == 0 => Source::Pin(true),
            select if asynchronous => Source::Own(self.timers.crystal as u32, 1 << shift[usize::from(select)]),
            select => Source::Clock(1 << shift[usize::from(select)]),
        };
        let wgm = a & 3 | if timer.wide { b >> 1 & 0xC } else { b >> 1 & 4 };
        let (shape, top) = mode(timer.wide, wgm);
        let pwm = !matches!(shape, Shape::Normal | Shape::Ctc);
        Setup { shape, top, source, action: [a >> 6, a >> 4 & 3, a >> 2 & 3], pwm: [pwm; 3], paired: [false; 3] }
    }
    /// The clock of the two fast timers: 1 to 16384 of the CPU clock, or of the PLL if that is chosen.
    fn timer_source(&self, select: u8) -> Source {
        match (select, self.pll_for_timers()) {
            (0, _) => Source::Stopped,
            (_, Some(hz)) => Source::Own(hz, 1 << (select - 1)),
            (_, None) => Source::Clock(1 << (select - 1)),
        }
    }
    /// Atmel-2586 section 12.3: TCCR1, and GTCCR for channel B. OCR1C is the top with CTC1 or PWM.
    fn timer_small(&self, t: usize) -> Setup {
        let timer = &self.timers.list[t];
        let (a, b) = (self.reg(timer.control[0]), self.reg(timer.control[1]));
        let channels = [(a >> 4 & 3, a & 0x40 != 0), (b >> 4 & 3, b & 0x40 != 0), (0, false)].map(paired);
        let pwm = channels.map(|(_, pwm, _)| pwm);
        let shape = if pwm.contains(&true) {
            Shape::Fast
        } else if a & 0x80 != 0 {
            Shape::Ctc
        } else {
            Shape::Normal
        };
        let top = if shape == Shape::Normal { Top::Fixed(0xFF) } else { Top::Capture };
        let action = channels.map(|(action, ..)| action);
        Setup { shape, top, source: self.timer_source(a & 15), action, pwm, paired: channels.map(|(.., both)| both) }
    }
    /// Atmel-7766 section 15.12: OCR4C is always the top.
    fn timer_fast(&self, t: usize) -> Setup {
        let timer = &self.timers.list[t];
        let [a, b, c, d, _] = timer.control.map(|address| self.reg(address));
        let channels = [(a >> 6, a & 2 != 0), (a >> 4 & 3, a & 1 != 0), (c >> 2 & 3, c & 1 != 0)].map(paired);
        let pwm = channels.map(|(_, pwm, _)| pwm);
        let shape = if d & 1 != 0 { Shape::Phase(true) } else { Shape::Fast };
        let action = channels.map(|(action, ..)| action);
        Setup {
            shape,
            top: Top::Capture,
            source: self.timer_source(b & 15),
            action,
            pwm,
            paired: channels.map(|(.., both)| both),
        }
    }
    /// Mode, clock and outputs from the control registers.
    pub fn timer_setup(&mut self, t: usize) {
        let setup = match self.timers.list[t].layout {
            Layout::Plain => self.timer_plain(t),
            Layout::Small => self.timer_small(t),
            Layout::Fast => self.timer_fast(t),
        };
        self.timers.list[t].source = setup.source;
        let ticks = self.timer_ticks(t, self.now);
        let timer = &mut self.timers.list[t];
        (timer.shape, timer.top, timer.at) = (setup.shape, setup.top, if setup.source == Source::Stopped { 0 } else { ticks });
        (timer.action, timer.pwm, timer.paired) = (setup.action, setup.pwm, setup.paired);
        timer.down &= timer.is_phase();
        if matches!(timer.shape, Shape::Normal | Shape::Ctc) {
            timer.compare = timer.waiting;
        }
        if timer.layout == Layout::Fast {
            let [_, b, _, d, e] = timer.control.map(|address| self.reg(address));
            if d & 2 != 0 || d & 0x40 != 0 || e & 0x40 != 0 || b & 0x80 != 0 {
                self.unmodelled("PWM6, fault protection, inversion or the enhanced mode of Timer/Counter 4");
            }
        }
    }
    /// The PLL has started, stopped or changed.
    pub fn timers_reclock_pll(&mut self) {
        for t in 0..self.timers.list.len() {
            if self.timers.list[t].layout != Layout::Plain {
                self.timer_sync(t);
                self.timer_setup(t);
                self.timer_apply(t);
                self.timer_schedule(t);
            }
        }
    }

    fn timer_restart_prescaler(&mut self, p: usize) {
        self.timers.base[p] = self.timers.io(self.now);
        for t in 0..self.timers.list.len() {
            if self.prescaler(t) == p && matches!(self.timers.list[t].source, Source::Clock(_)) {
                self.timers.list[t].at = 0;
            }
        }
    }
    /// GTCCR: resets prescalers, and holds them there with TSM.
    pub fn timer_sync_write(&mut self, address: u16, value: u8) {
        (0..self.timers.list.len()).for_each(|t| self.timer_sync(t));
        let hold = value & 0x80 != 0;
        let small = self.timers.list.iter().position(|timer| timer.layout == Layout::Small);
        // PSR1 of the small ones is for their Timer/Counter 1, elsewhere bit 1 is for Timer/Counter 2
        for (p, bit) in [(0, 1), (1, 2)] {
            let reset = value & bit != 0;
            if !reset && !self.timers.held[p] {
                continue;
            }
            self.timers.held[p] = hold && reset;
            self.timer_restart_prescaler(p);
        }
        // without TSM the hardware clears the bits at once
        let kept = if hold { value } else { value & !3 };
        if let Some(t) = small {
            self.set_reg(address, kept & !0x0C);
            self.timer_setup(t);
            for (channel, bit) in [(0, 4), (1, 8)] {
                if value & bit != 0 && !self.timers.list[t].pwm[channel] {
                    self.timer_match(t, channel, false);
                }
            }
            self.timer_apply(t);
        } else {
            self.set_reg(address, kept);
        }
        self.timers_schedule();
    }
}
