//! The charge cycle of a lithium cell, shared by all chargers: a trickle into an empty cell, constant current, constant
//! voltage, termination, recharge, and the safety timers.
use crate::electrical::MS;
use crate::regulator::{Mode, Output};
use board::{Ctx, Ns, PinId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Not allowed to charge.
    Off,
    /// The cell is so empty that it gets a small current first.
    Precharge,
    Charging,
    Done,
    /// Nothing at the battery pin holds a voltage.
    Absent,
    /// A safety timer ran out.
    Fault,
}

/// What the data sheet and the resistors around the chip say.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Settings {
    pub volts: f64,
    /// Fast charge starts here.
    pub fast_from: f64,
    pub fast_amps: f64,
    pub precharge_amps: f64,
    /// Current at which the cell counts as full. 0 = it never stops.
    pub done_amps: f64,
    /// A full cell is charged again when it falls this far below `volts`.
    pub recharge_drop: f64,
    /// Seconds for the first and for the whole charge at full current, infinite when the timers are off.
    pub precharge_seconds: f64,
    pub charge_seconds: f64,
}

pub(crate) struct Cycle {
    pub settings: Settings,
    pin: PinId,
    output: Output,
    pub phase: Phase,
    /// The first cycle since power came, CE was toggled or an overvoltage ended. Status outputs only show this one.
    pub first: bool,
    paused: bool,
    /// The current is below `done_amps` and the deglitch time runs.
    ending: bool,
    waiting: bool,
    /// Seconds of full charge current so far, as the safety timer counts them, and when that was worked out.
    counted: f64,
    counted_at: Ns,
    rate: f64,
    /// First of the timer tokens it may use.
    token: u32,
}

/// Timer tokens it uses from `token` on.
pub(crate) const TOKENS: u32 = 3;
const DEGLITCH: u32 = 0;
const LOOK_AGAIN: u32 = 1;
const SAFETY: u32 = 2;
/// BQ24075 data sheet 8.5: termination 25 ms, recharge 62.5 ms, 250 ms for each half of the battery detection.
const DEGLITCH_NS: Ns = 25 * MS;
const RECHARGE_NS: Ns = 62_500_000;
const DETECT_NS: Ns = 500 * MS;
/// Below this no cell is connected, or its protection is open.
const NO_CELL: f64 = 1.0;

impl Cycle {
    pub fn new(ctx: &mut Ctx, pin: PinId, settings: Settings, token: u32) -> Self {
        ctx.limit_amps(pin, f64::INFINITY); // `Output` has its own limit
        Self {
            settings,
            pin,
            output: Output::new(pin, 0.005, 0.0, false),
            phase: Phase::Off,
            first: true,
            paused: false,
            ending: false,
            waiting: false,
            counted: 0.0,
            counted_at: 0,
            rate: 0.0,
            token,
        }
    }

    /// A new start, as after power-on.
    pub fn reset(&mut self, ctx: &mut Ctx) {
        for token in [DEGLITCH, LOOK_AGAIN, SAFETY] {
            ctx.cancel(self.token + token);
        }
        (self.phase, self.first, self.ending, self.waiting) = (Phase::Off, true, false, false);
        (self.counted, self.rate) = (0.0, 0.0);
    }

    pub fn is_charging(&self) -> bool {
        matches!(self.phase, Phase::Precharge | Phase::Charging)
    }
    /// Current into the cell.
    pub fn amps(&self, ctx: &Ctx) -> f64 {
        self.output.amps(ctx)
    }
    /// The current it would take if it got all it wants.
    pub fn demand(&self, ctx: &Ctx) -> f64 {
        match self.phase {
            _ if !self.is_charging() || self.paused => 0.0,
            _ if self.output.mode == Mode::Holding => self.amps(ctx),
            Phase::Precharge => self.settings.precharge_amps,
            _ => self.settings.fast_amps,
        }
    }

    /// `run`: the chip may charge at all. `paused`: it waits, e.g. for the cell to cool down; timers stop.
    /// `allowed`: what is left for the cell after the rest of the board; less than it wants keeps it from terminating.
    pub fn settle(&mut self, ctx: &mut Ctx, run: bool, paused: bool, allowed: f64) {
        if !run {
            if self.phase != Phase::Off {
                self.reset(ctx);
            }
            self.output.settle(ctx, None);
            return;
        }
        self.paused = paused;
        let volts = ctx.volts(self.pin);
        if self.phase == Phase::Off {
            self.phase = Phase::Precharge;
            self.count(ctx, 0.0);
        }
        if self.is_charging() && !paused {
            let low = volts.is_some_and(|volts| volts < self.settings.fast_from);
            let phase = if low { Phase::Precharge } else { Phase::Charging };
            if phase != self.phase {
                // each of the two has its own timer
                self.phase = phase;
                (self.counted, self.counted_at) = (0.0, ctx.now());
                self.arm_safety(ctx);
            }
        }
        if !self.is_charging() || paused {
            self.output.settle(ctx, None);
            self.count(ctx, 0.0);
            self.stop_ending(ctx);
            if self.phase == Phase::Done {
                self.watch_full_cell(ctx, volts);
            }
            return;
        }
        let wanted = if self.phase == Phase::Precharge { self.settings.precharge_amps } else { self.settings.fast_amps };
        self.output.trip_amps = wanted.min(allowed).max(0.0);
        self.output.settle(ctx, Some(self.settings.volts));
        let amps = self.output.amps(ctx);
        let cut = allowed < wanted;
        self.count(ctx, if cut { (allowed / wanted).max(0.0) } else { 1.0 });
        let full = self.output.mode != Mode::Limiting && amps < self.settings.done_amps && !cut;
        if !full {
            self.stop_ending(ctx);
        } else if !std::mem::replace(&mut self.ending, true) {
            ctx.after(DEGLITCH_NS, self.token + DEGLITCH);
        }
    }

    fn stop_ending(&mut self, ctx: &mut Ctx) {
        if std::mem::take(&mut self.ending) {
            ctx.cancel(self.token + DEGLITCH);
        }
    }

    fn watch_full_cell(&mut self, ctx: &mut Ctx, volts: Option<f64>) {
        let low = volts.is_none_or(|volts| volts < self.settings.volts - self.settings.recharge_drop);
        if low && !std::mem::replace(&mut self.waiting, true) {
            ctx.after(RECHARGE_NS, self.token + LOOK_AGAIN);
        }
    }

    /// Moves the safety timer on. It runs slower while the cell gets less than the set current.
    fn count(&mut self, ctx: &mut Ctx, rate: f64) {
        let seconds = (ctx.now() - self.counted_at) as f64 / 1e9;
        self.counted += seconds * self.rate;
        self.counted_at = ctx.now();
        if (rate - self.rate).abs() < 0.01 {
            return;
        }
        self.rate = rate;
        self.arm_safety(ctx);
    }
    fn arm_safety(&self, ctx: &mut Ctx) {
        ctx.cancel(self.token + SAFETY);
        let limit = if self.phase == Phase::Precharge { self.settings.precharge_seconds } else { self.settings.charge_seconds };
        if limit.is_finite() && self.rate > 0.0 {
            ctx.after(((limit - self.counted) / self.rate * 1e9).max(1e6) as Ns, self.token + SAFETY);
        }
    }

    /// Returns false when the token is not one of its own. The caller settles afterwards.
    pub fn on_timer(&mut self, ctx: &mut Ctx, token: u32) -> bool {
        match token.checked_sub(self.token) {
            Some(DEGLITCH) => {
                if std::mem::take(&mut self.ending) {
                    (self.phase, self.first) = (Phase::Done, false);
                }
            }
            Some(LOOK_AGAIN) => {
                self.waiting = false;
                let volts = ctx.volts(self.pin).unwrap_or(0.0);
                match self.phase {
                    // the pin is let go of: only a cell still holds a voltage
                    Phase::Done if volts < NO_CELL => {
                        self.phase = Phase::Absent;
                        self.waiting = true;
                        ctx.after(DETECT_NS, self.token + LOOK_AGAIN);
                    }
                    Phase::Done if volts < self.settings.volts - self.settings.recharge_drop => self.begin(ctx),
                    // offer some current: that closes the protection of a pack, and finds a new cell
                    Phase::Absent => self.begin(ctx),
                    _ => {}
                }
            }
            Some(SAFETY) => {
                self.count(ctx, self.rate);
                let limit =
                    if self.phase == Phase::Precharge { self.settings.precharge_seconds } else { self.settings.charge_seconds };
                if self.is_charging() && self.counted >= limit - 1e-3 {
                    self.phase = Phase::Fault;
                } else {
                    self.arm_safety(ctx);
                }
            }
            _ => return false,
        }
        true
    }
    fn begin(&mut self, ctx: &mut Ctx) {
        self.phase = Phase::Precharge;
        (self.counted, self.counted_at, self.rate) = (0.0, ctx.now(), 0.0);
    }
}
