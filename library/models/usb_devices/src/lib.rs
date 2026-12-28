//! USB devices to plug into a board that is a USB host: keyboard, mouse, memory stick. Sections are those of the USB 2.0
//! specification unless another document is named.
mod engine;
mod keyboard;
mod keys;
mod mouse;
mod storage;

use board::{Ctx, Model, Part, PartSpec, PinId};
use kit::electrical::{Consumer, wired};

pub fn model(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        "UsbKeyboard" => Box::new(keyboard::Keyboard::new(spec)),
        "UsbMouse" => Box::new(mouse::Mouse::new(spec)),
        "UsbStick" => Box::new(storage::Stick::new(spec)),
        _ => return None,
    })
}

/// The plug: supply, the pull-up that tells the host about the device, and the resistor of a USB-C plug.
pub(crate) struct Plug {
    pub connected: bool,
    pub lines: Option<[PinId; 2]>,
    low_speed: bool,
    contact: Option<PinId>,
    supply: Consumer,
    amps: f64,
}

/// 7.2.1: a device has to work from 4.4 V at its plug; leave some for the cable.
const VBUS: [f64; 2] = [4.0, 5.5];
/// 7.1.5: 1.5k to 3.3 V on D+ at full speed, on D- at low speed.
const PULL_UP: (f64, f64) = (3.3, 1.5e3);
/// USB Type-C specification, table 4-25: a device pulls CC down with 5.1k.
const CONTACT_PULL_DOWN: f64 = 5.1e3;

impl Plug {
    pub fn new(low_speed: bool, amps: f64) -> Self {
        Self { connected: true, lines: None, low_speed, contact: None, supply: Consumer::default(), amps }
    }
    pub fn start(&mut self, ctx: &mut Ctx) {
        self.contact = wired(ctx, "CC");
        if let Some(pin) = self.contact {
            ctx.drive(pin, 0.0, CONTACT_PULL_DOWN);
        }
        let (Some(vbus), Some(ground)) = (wired(ctx, "VBUS"), wired(ctx, "GND")) else { return };
        ctx.require_power(vbus, ground, VBUS[0], VBUS[1]);
        self.supply = Consumer::new(Some(vbus));
        self.lines = ctx.soldered_pin("DP").zip(ctx.soldered_pin("DM")).map(|(plus, minus)| [plus, minus]);
    }
    /// Shows the device to the host or takes it away. Releasing pins lets go of the CC resistor too, so that is redone.
    pub fn show(&mut self, ctx: &mut Ctx, powered: bool) {
        let on = powered && self.connected;
        self.supply.set(ctx, if on { self.amps } else { 0.0 });
        if !powered {
            self.supply.forget();
        }
        if let Some([plus, minus]) = self.lines {
            let pin = if self.low_speed { minus } else { plus };
            if on {
                ctx.drive(pin, PULL_UP.0, PULL_UP.1);
            } else {
                ctx.release(pin);
            }
        }
        match self.contact {
            Some(pin) if self.connected => ctx.drive(pin, 0.0, CONTACT_PULL_DOWN),
            Some(pin) => ctx.release(pin),
            None => {}
        }
    }
}

const USB: Model = Model { roles: &["VBUS", "GND", "DP", "DM", "CC"], supplies: &[("VBUS", "GND")], ..Model::PLUG };

pub const USBKEYBOARD: Model = Model { name: "UsbKeyboard", ..USB };

pub const USBMOUSE: Model = Model { name: "UsbMouse", ..USB };

pub const USBSTICK: Model = Model { name: "UsbStick", ..USB };

board::module! { parts: { &USBKEYBOARD => model, &USBMOUSE => model, &USBSTICK => model } }
