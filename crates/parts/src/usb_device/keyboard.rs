//! `UsbKeyboard`: a HID keyboard with the boot protocol. Sections are those of HID 1.11.
use super::Plug;
use super::engine::{Engine, Function, Setup, configuration_descriptor, device_descriptor};
use super::keys;
use crate::electrical::{MS, flag};
use board::{Ctx, Ns, Part, PartSpec, PinId, Setting, UsbDevice, UsbPacket, UsbReply};
use serde_json::{Value, json};
use std::collections::VecDeque;

/// Requests of 7.2.
const GET_REPORT: u8 = 1;
const GET_IDLE: u8 = 2;
const GET_PROTOCOL: u8 = 3;
const SET_REPORT: u8 = 9;
const SET_IDLE: u8 = 10;
const SET_PROTOCOL: u8 = 11;

/// Appendix B.1, the descriptor of a boot keyboard: eight modifiers, a reserved byte, five LEDs, six keys.
const REPORT: [u8; 63] = [
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x08, 0x81,
    0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x95, 0x05, 0x75, 0x01, 0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, 0x95, 0x01,
    0x75, 0x03, 0x91, 0x01, 0x95, 0x06, 0x75, 0x08, 0x15, 0x00, 0x25, 0x65, 0x05, 0x07, 0x19, 0x00, 0x29, 0x65, 0x81, 0x00, 0xC0,
];
const MILLIAMPS: u16 = 100;
/// Longest string that is typed at once.
const TYPE_MAX: usize = 10_000;

/// HID descriptor and interrupt endpoint 1 for a boot device, 6.2.1 and 9.6.6 of USB 2.0.
pub(super) fn boot_interface(protocol: u8, report: usize, packet: u8, interval: u8) -> Vec<u8> {
    let mut data = vec![9, 4, 0, 0, 1, 3, 1, protocol, 0];
    data.extend(hid_descriptor(report));
    data.extend([7, 5, 0x81, 3, packet, 0, interval]);
    data
}
pub(super) fn hid_descriptor(report: usize) -> Vec<u8> {
    let [low, high] = (report as u16).to_le_bytes();
    vec![9, 0x21, 0x11, 0x01, 0, 1, 0x22, low, high]
}

struct Keys {
    low_speed: bool,
    name: String,
    /// Keys and modifiers that are down.
    held: Vec<u8>,
    modifiers: u8,
    /// Reports the host has not fetched.
    queue: VecDeque<[u8; 8]>,
    /// Pause after which an unchanged report is repeated, 7.2.4. 0 = only changes count.
    idle: Ns,
    last: Ns,
    boot: bool,
    leds: u8,
}

impl Keys {
    fn report(&self) -> [u8; 8] {
        let mut report = [self.modifiers, 0, 0, 0, 0, 0, 0, 0];
        if self.held.len() > 6 {
            report[2..].fill(1); // more keys than fit: "ErrorRollOver"
        } else {
            report[2..2 + self.held.len()].copy_from_slice(&self.held);
        }
        report
    }
    fn changed(&mut self) {
        let report = self.report();
        self.queue.push_back(report);
    }
}

impl Function for Keys {
    fn descriptor(&self, kind: u8, _interface: bool) -> Option<Vec<u8>> {
        Some(match kind {
            1 => device_descriptor(if self.low_speed { 8 } else { 64 }, 1),
            2 => configuration_descriptor(MILLIAMPS, &boot_interface(1, REPORT.len(), 8, 10)),
            0x21 => hid_descriptor(REPORT.len()),
            0x22 => REPORT.to_vec(),
            _ => return None,
        })
    }
    fn string(&self, index: u8) -> Option<String> {
        Some(match index {
            1 => "BoardSim".into(),
            2 => self.name.clone(),
            3 => "0001".into(),
            _ => return None,
        })
    }
    fn reset(&mut self) {
        self.queue.clear();
        (self.boot, self.idle, self.leds) = (false, 500 * MS, 0);
    }
    fn request(&mut self, setup: Setup, data: &[u8], _now: Ns) -> Option<Vec<u8>> {
        match (setup.kind, setup.request) {
            (0xA1, GET_REPORT) => return Some(self.report().to_vec()),
            (0xA1, GET_IDLE) => return Some(vec![(self.idle / (4 * MS)) as u8]),
            (0xA1, GET_PROTOCOL) => return Some(vec![u8::from(!self.boot)]),
            (0x21, SET_REPORT) => self.leds = data.first().copied().unwrap_or(0) & 0x1F,
            (0x21, SET_IDLE) => self.idle = Ns::from(setup.value >> 8) * 4 * MS,
            (0x21, SET_PROTOCOL) => self.boot = setup.value == 0,
            _ => return None,
        }
        Some(Vec::new())
    }
    fn offer(&mut self, _endpoint: u8, now: Ns) -> Option<Vec<u8>> {
        if let Some(report) = self.queue.pop_front() {
            self.last = now;
            return Some(report.to_vec());
        }
        if self.idle > 0 && now >= self.last + self.idle {
            self.last = now;
            return Some(self.report().to_vec());
        }
        None
    }
}

pub(super) struct Keyboard {
    plug: Plug,
    engine: Engine,
    keys: Keys,
    /// Strokes still to type, and whether the first of them is down.
    typing: VecDeque<(u8, u8)>,
    down: bool,
    /// Half the time of a stroke.
    pace: Ns,
    typed: u64,
}

const STROKE: u32 = 0;

impl Keyboard {
    pub fn new(spec: &PartSpec) -> Self {
        let low_speed = spec.params.get("low_speed").and_then(Value::as_bool).unwrap_or(false);
        Self {
            plug: Plug::new(low_speed, f64::from(MILLIAMPS) / 2e3),
            engine: Engine::new(low_speed),
            keys: Keys {
                low_speed,
                name: spec.param_str("name", "USB Keyboard").to_owned(),
                held: Vec::new(),
                modifiers: 0,
                queue: VecDeque::new(),
                idle: 500 * MS,
                last: 0,
                boot: false,
                leds: 0,
            },
            typing: VecDeque::new(),
            down: false,
            pace: (1e9 / spec.param_f64("strokes_per_second", 20.0).clamp(1.0, 100.0) / 2.0) as Ns,
            typed: 0,
        }
    }
    fn hold(&mut self, held: Vec<u8>, modifiers: u8) {
        (self.keys.held, self.keys.modifiers) = (held, modifiers);
        self.keys.changed();
    }
}

impl Part for Keyboard {
    fn start(&mut self, ctx: &mut Ctx) {
        self.plug.start(ctx);
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.engine.power_on();
        self.keys.reset();
        self.typing.clear();
        self.down = false;
        self.plug.show(ctx, on);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        let Some((usage, modifiers)) = self.typing.front().copied() else { return };
        if self.down {
            self.typing.pop_front();
            self.hold(Vec::new(), 0);
            self.typed += 1;
        } else {
            self.hold(vec![usage], modifiers);
        }
        self.down = !self.down;
        if !self.typing.is_empty() {
            ctx.after(self.pace, STROKE);
        }
    }
    fn usb_device(&mut self) -> Option<&mut dyn UsbDevice> {
        (self.plug.connected && self.plug.lines.is_some()).then_some(self as &mut dyn UsbDevice)
    }
    fn describe(&self) -> Value {
        let led = |bit: u8| self.keys.leds >> bit & 1 == 1;
        json!({
            "connected": self.plug.connected, "state": self.engine.state(), "protocol": if self.keys.boot { "boot" } else { "report" },
            "num_lock": led(0), "caps_lock": led(1), "scroll_lock": led(2), "typed": self.typed, "waiting": self.typing.len(),
            "leaves_out": "suspend and remote wake-up, media keys",
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::switch("connected", "Plugged in"), Setting::text("type", "Type")]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "connected" => {
                self.plug.connected = flag(key, value)?;
                let on = ctx.powered();
                self.on_power(ctx, on);
                return Ok(());
            }
            "type" | "keys" if self.engine.configuration == 0 => {
                return Err("the board has not set the keyboard up yet: nobody would see the keys".into());
            }
            "type" => {
                let text = value.as_str().ok_or("type needs a text")?;
                let strokes = text.chars().map(|c| keys::for_character(c).ok_or_else(|| format!("a US keyboard has no {c:?}")));
                let strokes = strokes.collect::<Result<Vec<_>, _>>()?;
                if self.typing.len() + strokes.len() > TYPE_MAX {
                    return Err(format!("more than {TYPE_MAX} keys at once"));
                }
                let idle = self.typing.is_empty();
                self.typing.extend(strokes);
                if idle && !self.typing.is_empty() {
                    ctx.after(self.pace, STROKE);
                }
            }
            "keys" => {
                let names = value.as_array().ok_or("keys needs a list of names, like [\"shift\", \"a\"]")?;
                let (mut held, mut modifiers) = (Vec::new(), 0);
                for name in names {
                    let known = name.as_str().and_then(keys::by_name);
                    let (usage, bit) = known.ok_or_else(|| format!("there is no key called {name}"))?;
                    modifiers |= bit;
                    held.extend((usage != 0).then_some(usage));
                }
                self.hold(held, modifiers);
            }
            _ => return Err(format!("no setting named {key}")),
        }
        Ok(())
    }
}

impl UsbDevice for Keyboard {
    fn lines(&self) -> [PinId; 2] {
        self.plug.lines.unwrap_or([PinId(u32::MAX); 2])
    }
    fn bus_reset(&mut self, _ctx: &mut Ctx) {
        self.engine.bus_reset();
        self.keys.reset();
    }
    fn transaction(&mut self, ctx: &mut Ctx, packet: &UsbPacket) -> UsbReply {
        self.engine.transaction(&mut self.keys, ctx.now(), packet)
    }
}
