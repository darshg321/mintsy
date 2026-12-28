//! The output stage of an amplifier that pushes a speaker from both sides: at rest both ends are at half the supply.
use super::stretch::Done;
use board::{Branch, Ctx, Kind, PinId, Severity, Sound};
use std::rc::Rc;

/// One end: transistors to the supply and to ground. Of their switching only the average is left.
struct End {
    pin: PinId,
    up: Branch,
    down: Branch,
}

pub(super) struct Bridge {
    ends: [Option<End>; 2],
    /// Both transistors that the current passes.
    ohms: f64,
    /// Supply and offset between the ends as they are applied, `None` while it is off.
    applied: Option<[f64; 2]>,
    /// The offset it would have with a higher supply. A sound has to overcome that before it moves the output.
    pushed: f64,
    /// Loudest voltage of the last stretch.
    peak: f64,
}

impl Bridge {
    /// Call it in `Part::start`.
    pub fn new(ctx: &mut Ctx, supply: PinId, ground: PinId, pins: [Option<PinId>; 2], ohms: f64) -> Self {
        let ends = pins.map(|pin| {
            let pin = pin.filter(|pin| ctx.is_soldered(*pin))?;
            Some(End { pin, up: ctx.branch(supply, pin), down: ctx.branch(pin, ground) })
        });
        Self { ends, ohms: ohms.max(0.01), applied: None, pushed: 0.0, peak: 0.0 }
    }
    /// The fabric has let go of the pins, or is about to.
    pub fn off(&mut self, ctx: &mut Ctx) {
        self.peak = 0.0;
        if self.applied.take().is_some() {
            for end in self.ends.iter().flatten() {
                ctx.open_branch(end.up);
                ctx.open_branch(end.down);
            }
        }
    }
    /// On, with `offset` volts between the ends as far as the supply allows.
    pub fn rest(&mut self, ctx: &mut Ctx, supply: f64, offset: f64) {
        self.pushed = offset;
        let supply = supply.max(0.0); // the wrong way round it is none
        let offset = offset.clamp(-supply, supply);
        if self.applied.is_some_and(|[was, before]| (was - supply).abs() < 1e-3 && (before - offset).abs() < 1e-3) {
            return;
        }
        self.applied = Some([supply, offset]);
        for (end, sign) in self.ends.iter().zip([1.0, -1.0]) {
            let Some(end) = end else { continue };
            let volts = (supply + sign * offset) / 2.0;
            // the current comes from the supply or goes to ground, so that the rail notices it
            if volts >= supply / 2.0 {
                ctx.open_branch(end.down);
                ctx.close_branch(end.up, self.ohms / 2.0, supply - volts);
            } else {
                ctx.open_branch(end.up);
                ctx.close_branch(end.down, self.ohms / 2.0, volts);
            }
        }
    }
    pub fn is_on(&self) -> bool {
        self.applied.is_some()
    }
    pub fn offset(&self) -> f64 {
        self.applied.map_or(0.0, |[_, offset]| offset)
    }
    pub fn peak(&self) -> f64 {
        self.peak
    }
    /// Plays `volts` between the ends, on top of the offset and cut off where the supply ends.
    pub fn play(&mut self, ctx: &mut Ctx, start: u64, rate: u32, volts: &[f32]) {
        let Some([supply, offset]) = self.applied else { return };
        let (supply, offset, pushed) = (supply as f32, offset as f32, self.pushed as f32);
        let wanted = volts.iter().fold(0.0_f32, |most, v| (v + pushed).abs().max(most));
        let clipped = volts.iter().filter(|v| (**v + pushed).abs() > supply).count();
        // a drum may touch the limit, but a tenth of all samples there sounds broken
        if clipped * 10 > volts.len() && pushed.abs() < supply {
            let name = ctx.reference();
            ctx.report(Severity::Warning, Kind::Limits, &[&name], || {
                format!(
                    "{name} should put {wanted:.1} V on its speaker but only has {supply:.1} V: the sound is distorted. Turn it down \
                     to {:.0}%",
                    100.0 * supply / wanted
                )
            });
        }
        let played: Vec<f32> = volts.iter().map(|v| ((v + pushed).clamp(-supply, supply) - offset) / 2.0).collect();
        self.peak = f64::from(played.iter().fold(0.0_f32, |peak, v| v.abs().max(peak))) * 2.0;
        let mirrored: Rc<[f32]> = played.iter().map(|v| -v).collect();
        for (end, volts) in self.ends.iter().zip([played.into(), mirrored]) {
            if let Some(end) = end {
                // the way back through the other end counts as well
                ctx.send_sound(end.pin, Sound { start, rate, volts, ohms: self.ohms });
            }
        }
    }
    /// The left channel of a finished stretch.
    pub fn play_left(&mut self, ctx: &mut Ctx, (start, rate, [volts, _]): Done) {
        self.play(ctx, start, rate, &volts);
    }
}
