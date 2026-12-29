//! `UsbMouse`: three buttons and a wheel, with the boot protocol of HID 1.11.
use super::engine::{Function, Setup, configuration_descriptor, device_descriptor};
use super::gadget::Gadget;
use super::keyboard::{boot_interface, hid_descriptor};
use board::{Ctx, Ns};
use kit::electrical::number;
use serde_json::{Value, json};

/// Appendix E.10 with a wheel: three buttons, five bits of nothing, X, Y and the wheel as relative bytes.
const REPORT: [u8; 52] = [
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03, 0x15, 0x00, 0x25, 0x01, 0x95,
    0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01, 0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81,
    0x25, 0x7F, 0x75, 0x08, 0x95, 0x03, 0x81, 0x06, 0xC0, 0xC0,
];
pub(super) const MILLIAMPS: u16 = 100;

pub(super) struct Mouse {
    low_speed: bool,
    boot: bool,
    idle: u8,
    buttons: u8,
    /// Way still to go: x, y, wheel.
    left: [i32; 3],
    changed: bool,
}

impl Mouse {
    pub fn new(low_speed: bool) -> Self {
        Self { low_speed, boot: false, idle: 0, buttons: 0, left: [0; 3], changed: false }
    }
}

impl Function for Mouse {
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

impl Gadget for Mouse {
    fn describe(&self) -> Value {
        json!({
            "buttons": self.buttons, "protocol": if self.boot { "boot" } else { "report" },
            "leaves_out": "suspend and remote wake-up",
        })
    }
    fn set(&mut self, _ctx: &mut Ctx, key: &str, value: &Value, _ready: bool) -> Result<(), String> {
        match key {
            "move" => {
                let way = value.as_array().filter(|way| way.len() == 2).ok_or("move needs [x, y]")?;
                for (left, step) in self.left.iter_mut().zip(way) {
                    *left = left.saturating_add(number(key, step)? as i32);
                }
            }
            "wheel" => self.left[2] = self.left[2].saturating_add(number(key, value)? as i32),
            "buttons" => self.buttons = number(key, value)? as u8 & 7,
            _ => return Err(format!("no setting named {key}")),
        }
        self.changed = true;
        Ok(())
    }
}
