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
mod stretch;
pub mod wav;

use board::{Ctx, Figures, Kind, Model, Part, PartSpec, PinId, Severity};

fn model(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        "I2sDac" => Box::new(dac::I2sDac::new(spec)),
        "I2sAmp" => Box::new(digital_amplifier::I2sAmp::new(spec)),
        "SpeakerAmp" => Box::new(amplifier::SpeakerAmp::new(spec)),
        "PdmMic" => Box::new(microphone::PdmMic::new(spec)),
        "I2sMic" => Box::new(microphone::I2sMic::new(spec)),
        _ => return None,
    })
}

/// Declares every supply of the model table with the range of the entry: `supply`, or `supply_avdd` for one of several,
/// and `supply_max`. Returns false, with a finding, when the part is of no use because pins are missing.
fn declare_supplies(ctx: &mut Ctx, model: &Model, figures: &Figures) -> bool {
    let name = ctx.reference();
    if model.required.iter().any(|role| ctx.pin(role).is_none()) {
        ctx.report(Severity::Error, Kind::Library, &[&name], || format!("{name}: not all of its pins are identified"));
        return false;
    }
    let highest = figures.number("supply_max");
    // speakers run from the power supply, everything else from the first in the row: the analog one of a converter
    let supply = model.supplies.iter().find(|(supply, _)| *supply == "PVDD").or(model.supplies.first());
    if let Some(supply) = supply.and_then(|(supply, _)| ctx.soldered_pin(supply)) {
        ctx.feed_rest(supply);
    }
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

pub const I2SDAC: Model = Model {
    name: "I2sDac",
    roles: &[
        "AVDD", "DVDD", "CPVDD", "AGND", "DGND", "CPGND", "BCK", "LRCK", "DIN", "SCK", "FMT", "FLT", "DEMP", "XSMT", "OUTL",
        "OUTR", "LDOO", "VNEG", "CAPP", "CAPM", "NC",
    ],
    required: &["AVDD", "AGND", "BCK", "LRCK", "DIN", "OUTL", "OUTR"],
    supplies: &[("AVDD", "AGND"), ("DVDD", "DGND"), ("CPVDD", "CPGND")],
    outputs: &["OUTL", "OUTR"],
    needs: &["supply", "supply_max", "full_scale_volts", "output_ohms", "sample_rate", "slots"],
    ..Model::CHIP
};

pub const I2SAMP: Model = Model {
    name: "I2sAmp",
    roles: &["VDD", "GND", "BCLK", "LRCLK", "DIN", "SD_MODE", "GAIN_SLOT", "OUTP", "OUTN", "NC", "EP"],
    required: &["VDD", "GND", "BCLK", "LRCLK", "DIN", "OUTP", "OUTN"],
    supplies: &[("VDD", "GND")],
    outputs: &["OUTP", "OUTN"],
    needs: &[
        "supply",
        "supply_max",
        "sample_rates",
        "slots",
        "reference_dbv",
        "gains",
        "gain_ohms",
        "mode_volts",
        "mode_pull_down",
        "rds_on",
    ],
    ..Model::CHIP
};

pub const SPEAKERAMP: Model = Model {
    name: "SpeakerAmp",
    roles: &[
        "VDD", "PVDD", "GND", "PGND", "1IN+", "1IN-", "1OUT+", "1OUT-", "2IN+", "2IN-", "2OUT+", "2OUT-", "SHDN", "MUTE", "VREF",
        "NC", "EP",
    ],
    required: &["VDD", "GND", "1IN+", "1OUT+", "1OUT-"],
    supplies: &[("VDD", "GND"), ("PVDD", "PGND")],
    outputs: &["1OUT+", "1OUT-", "2OUT+", "2OUT-"],
    needs: &["supply", "supply_max", "input_volts", "gain", "input_ohms", "rest_share", "rds_on", "start_us"],
    ..Model::CHIP
};

pub const PDMMIC: Model = Model {
    name: "PdmMic",
    roles: &["VDD", "GND", "CLK", "DATA", "LR", "NC"],
    required: &["VDD", "GND", "CLK", "DATA"],
    supplies: &[("VDD", "GND")],
    outputs: &["DATA"],
    needs: &["supply", "supply_max", "input_levels", "clock_hz", "sleep_hz", "sensitivity_dbfs", "snr_db", "wake_us"],
    ..Model::CHIP
};

pub const I2SMIC: Model = Model {
    name: "I2sMic",
    roles: &["VDD", "GND", "SCK", "WS", "SD", "LR", "NC"],
    required: &["VDD", "GND", "SCK", "WS", "SD"],
    supplies: &[("VDD", "GND")],
    needs: &["supply", "supply_max", "input_levels", "sample_rate", "bits", "sensitivity_dbfs", "snr_db", "wake_us"],
    ..Model::CHIP
};

board::module! { parts: { &I2SDAC => model, &I2SAMP => model, &SPEAKERAMP => model, &PDMMIC => model, &I2SMIC => model } }
