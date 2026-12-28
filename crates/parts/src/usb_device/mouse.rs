//! `UsbMouse`: three buttons and a wheel, with the boot protocol of HID 1.11.
use super::Plug;
use super::engine::{Engine, Function, Setup, configuration_descriptor, device_descriptor};
use super::keyboard::{boot_interface, hid_descriptor};
use crate::electrical::{flag, number};
use board::{Ctx, Ns, Part, PartSpec, PinId, Setting, UsbDevice, UsbPacket, UsbReply};
use serde_json::{Value, json};

/// Appendix E.10 with a wheel: three buttons, five bits of nothing, X, Y and the wheel as relative bytes.
const REPORT: [u8; 52] = [
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95,
    0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81,
    0x25, 0x7F, 0x75, 0x08, 0x95, 0x03, 0x81, 0x06, 0xC0, 0xC0,
];
const MILLIAMPS: u16 = 100;

struct Motion {
    low_speed: bool,
    boot: bool,
    idle: u8,
    buttons: u8,
    /// Way still to go: x, y, wheel.
    left: [i32; 3],
    changed: bool,
}

impl Function for Motion {
    fn descriptor(&self, kind: u8, _interface: bool) -> Option<Vec<u8>> {
        Some(match kind {
            1 => device_descriptor(if self.low_speed { 8 } else { 64 }, 2),
            2 => configuration_descriptor(MILLIAMPS, &boot_interface(2, REPORT.len(), 4, 10)),
            0x21 => hid_descriptor(REPORT.len()),
            0x22 => REPORT.to_vec(),
            _ => return None,
        })
    }
    fn string(&self, index: u8) -> Option<String> {
        ["BoardSim", "USB Mouse", "0002"].get(usize::from(index) - 1).map(|text| (*text).to_owned())
    }
    fn reset(&mut self) {
        (self.boot, self.idle, self.left, self.changed) = (false, 0, [0; 3], false);
    }
    fn request(&mut self, setup: Setup, _data: &[u8], _now: Ns) -> Option<Vec<u8>> {
        match (setup.kind, setup.request) {
            (0xA1, 1) => return Some(vec![self.buttons, 0, 0, 0]),
            (0xA1, 2) => return Some(vec![self.idle]),
            (0xA1, 3) => return Some(vec![u8::from(!self.boot)]),
            (0x21, 10) => self.idle = (setup.value >> 8) as u8,
            (0x21, 11) => self.boot = setup.value == 0,
            _ => return None,
        }
        Some(Vec::new())
    }
    fn offer(&mut self, _endpoint: u8, _now: Ns) -> Option<Vec<u8>> {
        if !std::mem::take(&mut self.changed) {
            return None;
        }
        let mut report = vec![self.buttons];
        for left in &mut self.left {
            let step = (*left).clamp(-127, 127);
            *left -= step;
            report.push(step as i8 as u8);
        }
        self.changed = self.left != [0; 3];
        report.truncate(if self.boot { 3 } else { 4 });
        Some(report)
    }
}

pub(super) struct Mouse {
    plug: Plug,
    engine: Engine,
    motion: Motion,
}

impl Mouse {
    pub fn new(spec: &PartSpec) -> Self {
        let low_speed = spec.params.get("low_speed").and_then(Value::as_bool).unwrap_or(false);
        let motion = Motion { low_speed, boot: false, idle: 0, buttons: 0, left: [0; 3], changed: false };
        Self { plug: Plug::new(low_speed, f64::from(MILLIAMPS) / 2e3), engine: Engine::new(low_speed), motion }
    }
}

impl Part for Mouse {
    fn start(&mut self, ctx: &mut Ctx) {
        self.plug.start(ctx);
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.engine.power_on();
        self.motion.reset();
        self.plug.show(ctx, on);
    }
    fn usb_device(&mut self) -> Option<&mut dyn UsbDevice> {
        (self.plug.connected && self.plug.lines.is_some()).then_some(self as &mut dyn UsbDevice)
    }
    fn describe(&self) -> Value {
        json!({
            "connected": self.plug.connected, "state": self.engine.state(), "buttons": self.motion.buttons,
            "protocol": if self.motion.boot { "boot" } else { "report" }, "leaves_out": "suspend and remote wake-up",
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::switch("connected", "Plugged in")]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "connected" => {
                self.plug.connected = flag(key, value)?;
                let on = ctx.powered();
                self.on_power(ctx, on);
                return Ok(());
            }
            "move" => {
                let way = value.as_array().filter(|way| way.len() == 2).ok_or("move needs [x, y]")?;
                for (left, step) in self.motion.left.iter_mut().zip(way) {
                    *left = left.saturating_add(number(key, step)? as i32);
                }
            }
            "wheel" => self.motion.left[2] = self.motion.left[2].saturating_add(number(key, value)? as i32),
            "buttons" => self.motion.buttons = number(key, value)? as u8 & 7,
            _ => return Err(format!("no setting named {key}")),
        }
        self.motion.changed = true;
        Ok(())
    }
}

impl UsbDevice for Mouse {
    fn lines(&self) -> [PinId; 2] {
        self.plug.lines.unwrap_or([PinId(u32::MAX); 2])
    }
    fn bus_reset(&mut self, _ctx: &mut Ctx) {
        self.engine.bus_reset();
        self.motion.reset();
    }
    fn transaction(&mut self, ctx: &mut Ctx, packet: &UsbPacket) -> UsbReply {
        self.engine.transaction(&mut self.motion, ctx.now(), packet)
    }
}
