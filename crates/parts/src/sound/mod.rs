//! Microphones, audio converters, amplifiers and speakers.
//!
//! Sound is a row of voltages per stretch of about 10 ms: what a converter makes of its samples, and what the amplifier
//! behind it makes of that. The voltages at rest are solved with the rest of the board, so a missing coupling capacitor
//! shows as the direct current through the speaker that it causes.
mod amplifier;
mod bridge;
mod dac;
mod digital_amplifier;
mod heard;
mod microphone;
mod receiver;
mod speaker;
mod stretch;
pub mod wav;

use board::{Ctx, Part, PartSpec, PinId, Severity};
use library::{Figures, models};

pub(crate) fn model(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        "I2sDac" => Box::new(dac::I2sDac::new(spec)),
        "I2sAmp" => Box::new(digital_amplifier::I2sAmp::new(spec)),
        "SpeakerAmp" => Box::new(amplifier::SpeakerAmp::new(spec)),
        "PdmMic" => Box::new(microphone::PdmMic::new(spec)),
        "I2sMic" => Box::new(microphone::I2sMic::new(spec)),
        "Speaker" => Box::new(speaker::Speaker::new(spec)),
        _ => return None,
    })
}

/// Declares every supply of the model table with the range of the entry: `supply`, or `supply_avdd` for one of several,
/// and `supply_max`. Returns false, with a finding, when the part is of no use because pins are missing.
fn declare_supplies(ctx: &mut Ctx, model: &str, figures: &Figures) -> bool {
    let Some(model) = models::find(model) else { return false };
    let name = ctx.reference();
    if model.required.iter().any(|role| ctx.pin(role).is_none()) {
        ctx.report(Severity::Error, "part-pins-missing", &[&name], || format!("{name}: not all of its pins are identified"));
        return false;
    }
    let highest = figures.number("supply_max");
    for (supply, ground) in model.supplies {
        let own = format!("supply_{}", supply.to_ascii_lowercase());
        let [min, _] = figures.range(if figures.value(&own).is_some() { &own } else { "supply" });
        let Some(ground) = ctx.soldered_pin(ground) else { continue };
        for pin in ctx.pins_named(supply) {
            ctx.require_power(pin, ground, min, highest);
            ctx.limit_volts(pin, -0.3, highest);
        }
    }
    true
}

/// The logic inputs of a chip: `input_levels` (shares of the supply) or `input_volts`, and `signal_max` when they take
/// more than the supply.
struct Inputs {
    levels: [f64; 2],
    volts: [f64; 2],
    most: f64,
}

impl Inputs {
    fn new(figures: &Figures) -> Self {
        let (levels, volts) = (figures.range("input_levels"), figures.range("input_volts"));
        Self { levels, volts, most: figures.number("signal_max") }
    }
    /// Call it when the chip comes on.
    fn apply(&self, ctx: &mut Ctx, supply: Option<PinId>, pins: &[Option<PinId>]) {
        let volts = supply.and_then(|pin| ctx.volts(pin)).unwrap_or(3.3);
        let [low, high] = if self.volts == [0.0; 2] { self.levels.map(|share| share * volts) } else { self.volts };
        ctx.set_io(volts, low, high);
        for pin in pins.iter().flatten() {
            ctx.limit_volts(*pin, -0.3, if self.most > 0.0 { self.most } else { volts + 0.3 });
        }
    }
}

fn from_decibels(db: f64) -> f64 {
    10_f64.powf(db / 20.0)
}
