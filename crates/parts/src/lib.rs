//! Component models. `model` turns a part of the netlist into its behaviour; the netlist decides the wiring.
//! Pin roles and params are listed in DESIGN.md.
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod analog;
pub mod at7456e;
mod battery;
pub mod bmp280;
mod bus_chips;
mod camera;
pub mod card;
mod compass;
mod crsf;
mod discrete;
mod dshot;
mod electrical;
mod esc;
mod fet;
mod font;
mod ftdi;
mod gps;
pub mod icm42688p;
mod inputs;
mod logic;
pub mod max3421e;
mod passive;
mod power;
mod power_switch;
mod regulator;
pub mod sound;
mod switch;
mod uart;
mod usb_device;
mod usb_front;
mod usb_serial;
mod vga;
pub mod w25q128;

use board::{Part, PartSpec};

/// The model for a part, or `None` when there is none (the fabric then leaves its pins floating).
pub fn model(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        // chips
        "ICM42688P" => icm42688p::new(spec),
        "BMP280" => bmp280::new(spec),
        "W25Q128" => w25q128::new(spec),
        "AT7456E" => at7456e::new(spec),
        "MAX3421E" => max3421e::new(spec),
        "UsbSerial" | "Ftdi" => usb_front::new(spec),
        // passives. Resistors, ferrites, crystals and coupling capacitors are part of the fabric itself.
        "Capacitor" => match spec.param_f64("volts_max", 0.0) {
            rating if rating > 0.0 => Box::new(passive::Capacitor::new(rating)),
            _ => return None,
        },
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
        "Relay" => Box::new(inputs::Relay::new(spec)),
        // plug-in modules
        "Esc4in1" => Box::new(esc::Esc4in1::new(spec)),
        "CrsfReceiver" => Box::new(crsf::CrsfReceiver::new(spec)),
        "GpsUblox" => Box::new(gps::GpsUblox::new(spec)),
        "Qmc5883l" => Box::new(compass::Qmc5883l::new(spec)),
        "AnalogCamera" => Box::new(camera::AnalogCamera::new(spec)),
        "VtxTramp" => Box::new(camera::VtxTramp::new(spec)),
        "VgaMonitor" => Box::new(vga::VgaMonitor::new(spec)),
        _ => {
            return bus_chips::model(spec)
                .or_else(|| power::model(spec))
                .or_else(|| card::model(spec))
                .or_else(|| usb_device::model(spec))
                .or_else(|| sound::model(spec));
        }
    })
}
