//! Component models. `model` turns a part of the netlist into its behaviour; the netlist decides the wiring.
//! Pin roles and params are listed in DESIGN.md.
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod analog;
mod battery;
mod coupling;
mod discrete;
mod encoder;
mod fet;
mod inputs;
mod logic;
mod oscillator;
mod passive;
mod power;
mod power_switch;
mod regulator;
mod speaker;
mod supply;
mod switch;
mod trial;

pub use trial::{Trial, trial};

use board::{Part, PartSpec};

/// The model for a part, or `None` when there is none (the fabric then leaves its pins floating).
pub fn model(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        // chips
        // passives. Resistors, ferrites, crystals and coupling capacitors are part of the fabric itself.
        "Capacitor" if passive::Capacitor::matters(spec) => Box::new(passive::Capacitor::new(spec)),
        "Diode" | "Led" => Box::new(passive::Diode::new(spec)),
        "PMosfet" => Box::new(fet::Mosfet::new(spec, true)),
        "NMosfet" => Box::new(fet::Mosfet::new(spec, false)),
        "Switch" => Box::new(switch::Switch::new(spec)),
        "UsbConnector" => Box::new(passive::UsbConnector::default()),
        // power
        "Ldo" => Box::new(regulator::Ldo::new(spec)),
        "Buck" | "BuckSw" => Box::new(regulator::Buck::new(spec)),
        "Battery" => Box::new(battery::Battery::new(spec)),
        "UsbHost" => Box::new(battery::UsbHost::new(spec)),
        "Supply" => Box::new(supply::Supply::new(spec)),
        // logic
        "Logic" => return logic::new(spec),
        "DiodeArray" => Box::new(discrete::DiodeArray::new(spec)),
        "Npn" => Box::new(discrete::Bipolar::new(spec, false)),
        "Pnp" => Box::new(discrete::Bipolar::new(spec, true)),
        "OpAmp" => Box::new(analog::Amplifier::new(spec, false)),
        "Comparator" => Box::new(analog::Amplifier::new(spec, true)),
        "LoadSwitch" => Box::new(power_switch::LoadSwitch::new(spec)),
        "Supervisor" => Box::new(power_switch::Supervisor::new(spec)),
        "Thermistor" => Box::new(inputs::Thermistor::new(spec)),
        "Potentiometer" => Box::new(inputs::Potentiometer::new(spec)),
        "Selector" => Box::new(switch::Selector::new(spec)),
        "Encoder" => Box::new(encoder::Encoder::new(spec)),
        "Oscillator" => Box::new(oscillator::Oscillator::new(spec)),
        "Relay" => Box::new(inputs::Relay::new(spec)),
        // plug-in modules
        "Speaker" => Box::new(speaker::Speaker::new(spec)),
        _ => return power::model(spec).or_else(|| loader::make(spec)),
    })
}
