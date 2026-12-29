//! A device on its plug: what keyboard, mouse and memory stick have in common as parts of a board.
use super::engine::{Engine, Function};
use board::{Ctx, Part, PinId, Setting, UsbDevice, UsbPacket, UsbReply};
use kit::electrical::{Consumer, flag, wired};
use serde_json::{Value, json};

/// What a device does beside its USB side.
pub(crate) trait Gadget: Function {
    fn start(&mut self, _ctx: &mut Ctx) {}
    /// It was plugged in or unplugged, or its supply came or went.
    fn begin(&mut self) {
        self.reset();
    }
    fn on_timer(&mut self, _ctx: &mut Ctx) {}
    /// All that the plug and the bus do not show.
    fn describe(&self) -> Value;
    fn settings(&self) -> Vec<Setting> {
        Vec::new()
    }
    /// `ready`: the board has set the device up.
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value, ready: bool) -> Result<(), String>;
}

pub(crate) struct Device<G> {
    plug: Plug,
    engine: Engine,
    gadget: G,
}

impl<G: Gadget + 'static> Device<G> {
    /// `milliamps` as in the descriptor. It takes half of that.
    pub fn new(low_speed: bool, milliamps: u16, gadget: G) -> Self {
        Self { plug: Plug::new(low_speed, f64::from(milliamps) / 2e3), engine: Engine::new(low_speed), gadget }
    }
}

impl<G: Gadget + 'static> Part for Device<G> {
    fn start(&mut self, ctx: &mut Ctx) {
        self.plug.start(ctx);
        self.gadget.start(ctx);
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.engine.power_on();
        self.gadget.begin();
        self.plug.show(ctx, on);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.gadget.on_timer(ctx);
    }
    fn usb_device(&mut self) -> Option<&mut dyn UsbDevice> {
        (self.plug.connected && self.plug.lines.is_some()).then_some(self as &mut dyn UsbDevice)
    }
    fn describe(&self) -> Value {
        let mut state = self.gadget.describe();
        state["connected"] = json!(self.plug.connected);
        state["state"] = json!(self.engine.state());
        state
    }
    fn settings(&self) -> Vec<Setting> {
        let mut settings = vec![Setting::switch("connected", "Plugged in")];
        settings.extend(self.gadget.settings());
        settings
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        if key != "connected" {
            return self.gadget.set(ctx, key, value, self.engine.configuration != 0);
        }
        self.plug.connected = flag(key, value)?;
        let on = ctx.powered();
        self.on_power(ctx, on);
        Ok(())
    }
}

impl<G: Gadget + 'static> UsbDevice for Device<G> {
    fn lines(&self) -> [PinId; 2] {
        self.plug.lines.unwrap_or([PinId(u32::MAX); 2])
    }
    fn bus_reset(&mut self, _ctx: &mut Ctx) {
        self.engine.bus_reset();
        self.gadget.reset();
    }
    fn transaction(&mut self, ctx: &mut Ctx, packet: &UsbPacket) -> UsbReply {
        self.engine.transaction(&mut self.gadget, ctx.now(), packet)
    }
}

/// The plug: supply, the pull-up that tells the host about the device, and the resistor of a USB-C plug.
struct Plug {
    connected: bool,
    lines: Option<[PinId; 2]>,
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
    fn new(low_speed: bool, amps: f64) -> Self {
        Self { connected: true, lines: None, low_speed, contact: None, supply: Consumer::default(), amps }
    }
    fn start(&mut self, ctx: &mut Ctx) {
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
    fn show(&mut self, ctx: &mut Ctx, powered: bool) {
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
