//! The two interrupt outputs of the ICM-42688-P (14.3, 14.49 to 14.53).
use super::registers::{
    DATA_READY, FIFO_FULL, FIFO_THRESHOLD, INT_CONFIG, INT_CONFIG0, INT_CONFIG1, INT_SOURCE0, INT_SOURCE3, INT_STATUS,
    INTF_CONFIG5,
};
use super::{Icm42688p, PULSE_END, US};
use board::{Ctx, Kind, Ns, PinId, Severity};

/// 14.50: longest pulse and shortest gap unless switched to the fast settings.
const SLOW_PULSE: Ns = 100 * US;
const FAST_PULSE: Ns = 8 * US;

/// One interrupt output, decoded from the INT registers.
#[derive(Clone, Copy, Default)]
pub(super) struct IntLine {
    pub pin: Option<PinId>,
    /// INT2 shares its pad with FSYNC and CLKIN.
    is_output: bool,
    routes: u8,
    latched: bool,
    push_pull: bool,
    active_high: bool,
    active: bool,
    pending: u8,
    released_at: Option<Ns>,
}

impl IntLine {
    /// After a reset only the wiring stays.
    pub fn reset(&mut self) {
        *self = Self { pin: self.pin, ..Self::default() };
    }
}

impl Icm42688p {
    /// Decode the interrupt registers.
    pub(super) fn configure_lines(&mut self, ctx: &mut Ctx) {
        let setup = self.register(INT_CONFIG);
        for (index, shift, routes) in [(0, 0, INT_SOURCE0), (1, 3, INT_SOURCE3)] {
            let routes = self.register(routes);
            let is_output = index == 0 || self.banks[1][INTF_CONFIG5] & 0b110 == 0;
            let line = &mut self.lines[index];
            line.active_high = setup >> shift & 1 != 0;
            line.push_pull = setup >> shift & 2 != 0;
            let latched = setup >> shift & 4 != 0;
            if line.latched && !latched {
                (line.active, line.pending) = (false, 0); // no pulse is running that could end it
            }
            line.latched = latched;
            line.routes = routes;
            line.is_output = is_output;
            line.pending &= routes;
            if line.latched {
                line.active = line.pending != 0;
            }
            self.show_line(ctx, index);
        }
        self.latched = self.lines.iter().any(|line| line.latched);
    }

    /// The pulse time of a line is over.
    pub(super) fn end_pulse(&mut self, ctx: &mut Ctx, index: usize) {
        let line = &mut self.lines[index];
        if !line.latched {
            line.active = false;
            line.released_at = Some(ctx.now());
            self.show_line(ctx, index);
        }
    }

    pub(super) fn raise(&mut self, ctx: &mut Ctx, events: u8) {
        self.banks[0][INT_STATUS as usize] |= events;
        let timing = self.register(INT_CONFIG1);
        let width = if timing & 0x40 != 0 { FAST_PULSE } else { SLOW_PULSE };
        let gap = if timing & 0x20 != 0 { 0 } else { SLOW_PULSE };
        for index in 0..2 {
            let line = &mut self.lines[index];
            let routed = events & line.routes;
            if routed == 0 {
                continue;
            }
            if line.latched {
                line.pending |= routed;
                if line.active {
                    continue;
                }
            } else {
                // Still pulsing or inside the minimum gap: this interrupt is lost, as 14.50 warns for ODR >= 4 kHz.
                if line.active || line.released_at.is_some_and(|at| ctx.now() < at + gap) {
                    continue;
                }
                ctx.after(width, PULSE_END + index as u32);
            }
            line.active = true;
            self.show_line(ctx, index);
        }
        let used = self.lines.iter().any(|line| line.routes & DATA_READY != 0);
        if timing & 0x10 != 0 && events & DATA_READY != 0 && used && !self.async_reset_reported {
            self.async_reset_reported = true;
            let name = &self.reference;
            ctx.report(Severity::Warning, Kind::Signal, &[name, "its interrupts"], || {
                format!("{name}: its interrupt pins may misbehave with the settings it got (INT_ASYNC_RESET is 1)")
            });
        }
    }

    fn show_line(&self, ctx: &mut Ctx, index: usize) {
        let line = &self.lines[index];
        let Some(pin) = line.pin else { return };
        let high = line.active == line.active_high;
        if !line.is_output || (!line.push_pull && high) {
            ctx.release(pin);
        } else {
            ctx.drive_logic(pin, high);
        }
    }

    /// A read that clears latched interrupts. `INT_CONFIG0` picks which read counts, two bits per source.
    pub(super) fn clear_interrupts(&mut self, ctx: &mut Ctx, sources: &[(u8, u8)], by_status: bool) {
        let options = self.register(INT_CONFIG0);
        for index in 0..2 {
            let line = &mut self.lines[index];
            if !line.latched || !line.active {
                continue;
            }
            for &(bit, shift) in sources {
                let option = options >> shift & 3;
                if if by_status { option != 2 } else { option >= 2 } {
                    line.pending &= !bit;
                }
            }
            if by_status {
                line.pending &= DATA_READY | FIFO_THRESHOLD | FIFO_FULL;
            }
            if line.pending == 0 {
                line.active = false;
                self.show_line(ctx, index);
            }
        }
    }
}
