//! USB devices to plug into a board that is a USB host: keyboard, mouse, memory stick. Sections are those of the USB 2.0
//! specification unless another document is named.
mod engine;
mod gadget;
mod keyboard;
mod keys;
mod mouse;
mod storage;

use board::{Model, Part, PartSpec};
use gadget::Device;

pub fn model(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let low_speed = spec.params.get("low_speed").and_then(serde_json::Value::as_bool).unwrap_or(false);
    Some(match spec.model.as_str() {
        "UsbKeyboard" => Box::new(Device::new(low_speed, keyboard::MILLIAMPS, keyboard::Keyboard::new(spec, low_speed))),
        "UsbMouse" => Box::new(Device::new(low_speed, mouse::MILLIAMPS, mouse::Mouse::new(low_speed))),
        "UsbStick" => Box::new(Device::new(false, storage::MILLIAMPS, storage::Stick::new(spec))),
        _ => return None,
    })
}

const USB: Model = Model { roles: &["VBUS", "GND", "DP", "DM", "CC"], supplies: &[("VBUS", "GND")], ..Model::PLUG };

pub const USBKEYBOARD: Model = Model { name: "UsbKeyboard", ..USB };

pub const USBMOUSE: Model = Model { name: "UsbMouse", ..USB };

pub const USBSTICK: Model = Model { name: "UsbStick", ..USB };

board::module! { parts: { &USBKEYBOARD => model, &USBMOUSE => model, &USBSTICK => model } }
