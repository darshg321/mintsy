//! A 4-in-1 ESC with four motors and propellers.
mod dshot;

use board::{Ctx, Kind, Model, Ns, Part, PartSpec, PinId, Severity, Wave};
use dshot::{Extended, Frame, FrameError, decode, encode_extended, encode_period, telemetry_wave};
use kit::uart::supply_range;
use serde_json::{Value, json};
use std::rc::Rc;

#[derive(Default)]
struct Motor {
    pin: Option<PinId>,
    /// Last frame understood, and when.
    frame: Option<(Frame, Ns)>,
    throttle: f64,
    rpm: f64,
    reversed: bool,
    last_command: Option<u16>,
    /// The same command in a row. Settings need six.
    repeats: u32,
    extended: bool,
    frames: u64,
    replies: u64,
    checksum_errors: u64,
    shape_errors: u64,
}

pub(crate) struct Esc4in1 {
    supply_range: (f64, f64),
    pole_pairs: f64,
    kv: f64,
    /// Volts at `CURR` per ampere.
    amps_scale: f64,
    /// Current of one motor at full throttle and nominal voltage.
    motor_amps: f64,
    supply: Option<PinId>,
    current_out: Option<PinId>,
    motors: [Motor; 4],
    volts: f64,
    amps: f64,
    drawn: f64,
    armed: bool,
    /// Since when every connected motor has been told to stand still.
    idle_since: Option<Ns>,
    ticks: u64,
}

const TICK: u32 = 1;
const TICK_NS: Ns = 1_000_000;
/// ESCs refuse to spin until they have seen zero throttle for a while.
const ARMING_NS: Ns = 300_000_000;
/// Without a frame for this long the motors stop.
const SIGNAL_LOST_NS: Ns = 100_000_000;
/// Time constant of a 2 inch propeller speeding up and slowing down.
const SPIN_UP_S: f64 = 0.035;
const SPIN_DOWN_S: f64 = 0.055;
/// A propeller keeps the motor at this share of its no-load speed.
const LOADED: f64 = 0.75;
/// From the end of the frame to the start bit of the answer.
const TURNAROUND_NS: Ns = 30_000;

impl Esc4in1 {
    pub fn new(spec: &PartSpec) -> Self {
        Self {
            supply_range: supply_range(spec, 3.0, 27.0),
            pole_pairs: spec.param_f64("pole_pairs", 7.0).max(1.0),
            kv: spec.param_f64("kv", 8000.0),
            amps_scale: spec.param_f64("amps_scale", 0.04), // Betaflight's default current scale of 400
            motor_amps: spec.param_f64("motor_amps", 6.0),
            supply: None,
            current_out: None,
            motors: Default::default(),
            volts: 0.0,
            amps: 0.0,
            drawn: 0.0,
            armed: false,
            idle_since: None,
            ticks: 0,
        }
    }

    fn accept(&mut self, index: usize, frame: Frame, ctx: &mut Ctx) {
        let motor = &mut self.motors[index];
        motor.frames += 1;
        motor.frame = Some((frame, ctx.now()));
        motor.throttle = f64::from(frame.value.saturating_sub(47)) / 2000.0;
        if (1..48).contains(&frame.value) {
            motor.repeats = if motor.last_command == Some(frame.value) { motor.repeats + 1 } else { 1 };
            motor.last_command = Some(frame.value);
            if motor.repeats == 6 && motor.rpm < 1.0 {
                match frame.value {
                    7 | 20 => motor.reversed = false,
                    8 | 21 => motor.reversed = true,
                    13 => motor.extended = true,
                    14 => motor.extended = false,
                    _ => {}
                }
            }
        } else {
            motor.repeats = 0;
        }
    }

    /// What to answer: mostly speed, now and then one of the slow values when the firmware asked for them.
    fn telemetry(&self, index: usize) -> u16 {
        let motor = &self.motors[index];
        // the firmware takes this exact answer to its request as proof that extended telemetry is on
        if let Some((Frame { value: 13, .. }, _)) = motor.frame
            && motor.extended
        {
            return encode_extended(Extended::State, 0);
        }
        if motor.extended {
            let slot = motor.replies % 400;
            let value = match slot {
                0 => Some((Extended::Celsius, 30.0 + self.amps)),
                100 => Some((Extended::QuarterVolts, self.volts * 4.0)),
                200 => Some((Extended::Amps, self.amps / 4.0)),
                300 => Some((Extended::State, 0.0)),
                _ => None,
            };
            if let Some((kind, value)) = value {
                return encode_extended(kind, value.clamp(0.0, 255.0) as u8);
            }
        }
        encode_period(60e6 / (motor.rpm * self.pole_pairs).max(1e-3))
    }

    fn spin(&mut self, ctx: &mut Ctx) {
        let now = ctx.now();
        let still = self.motors.iter().filter_map(|m| m.frame).all(|(f, _)| f.value < 48);
        let signal = self.motors.iter().any(|m| m.frame.is_some());
        self.idle_since = if signal && still { self.idle_since.or(Some(now)) } else { None };
        self.armed |= self.idle_since.is_some_and(|since| now - since >= ARMING_NS);
        self.volts = self.supply.and_then(|p| ctx.volts(p)).unwrap_or(0.0);
        let full_speed = self.kv * self.volts * LOADED;
        let mut amps = 0.05; // the ESC itself
        for motor in &mut self.motors {
            if motor.frame.is_some_and(|(_, at)| now - at > SIGNAL_LOST_NS) {
                (motor.frame, motor.throttle) = (None, 0.0);
            }
            let target = if self.armed { motor.throttle * full_speed } else { 0.0 };
            let constant = if target > motor.rpm { SPIN_UP_S } else { SPIN_DOWN_S };
            motor.rpm += (target - motor.rpm) * (1.0 - (-(TICK_NS as f64) * 1e-9 / constant).exp());
            if target == 0.0 && motor.rpm < 50.0 {
                motor.rpm = 0.0;
            }
            // propeller power grows with the cube of speed; catching up takes extra
            let speed = motor.rpm / full_speed.max(1.0);
            let effort = (motor.throttle - speed).max(0.0);
            amps += if self.armed { self.motor_amps * (speed.powi(3) + effort) } else { 0.0 };
        }
        self.amps = amps;
        if (self.amps - self.drawn).abs() > 0.05 {
            self.drawn = self.amps;
            if let Some(supply) = self.supply {
                ctx.load(supply, self.amps);
            }
            if let Some(out) = self.current_out {
                ctx.drive(out, (self.amps * self.amps_scale).min(3.3), 100.0);
            }
        }
    }
}

impl Part for Esc4in1 {
    fn start(&mut self, ctx: &mut Ctx) {
        self.supply = ctx.soldered_pin("VBAT");
        self.current_out = ctx.soldered_pin("CURR");
        for (motor, name) in self.motors.iter_mut().zip(["M1", "M2", "M3", "M4"]) {
            motor.pin = ctx.soldered_pin(name);
        }
        if let (Some(supply), Some(ground)) = (ctx.pin("VBAT"), ctx.pin("GND")) {
            ctx.require_power(supply, ground, self.supply_range.0, self.supply_range.1);
            // it runs from the battery, but its signal inputs are 3.3 V logic that tolerates 5 V
            for motor in self.motors.iter().filter_map(|m| m.pin).chain(self.current_out) {
                ctx.limit_volts(motor, -0.3, 5.5);
            }
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        for motor in &mut self.motors {
            *motor = Motor { pin: motor.pin, ..Motor::default() };
        }
        (self.armed, self.idle_since, self.amps, self.drawn) = (false, None, 0.0, 0.0);
        ctx.cancel(TICK);
        if on {
            ctx.after(TICK_NS, TICK);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        if ctx.powered() {
            self.ticks += 1;
            self.spin(ctx);
            ctx.after(TICK_NS, TICK);
        }
    }
    fn on_wave(&mut self, ctx: &mut Ctx, pin: PinId, wave: &Rc<Wave>) {
        let Some(index) = self.motors.iter().position(|m| m.pin == Some(pin)) else { return };
        let frame = match decode(wave) {
            Ok(frame) => frame,
            Err(error) => {
                let motor = &mut self.motors[index];
                let (code, count, what) = match error {
                    FrameError::Shape => (Kind::Signal, &mut motor.shape_errors, "are no DShot frames"),
                    FrameError::Checksum => (Kind::Signal, &mut motor.checksum_errors, "fail their checksum"),
                };
                *count += 1;
                let name = ctx.reference();
                let label = format!("M{}", index + 1);
                ctx.report(Severity::Error, code, &[&name, &label], || {
                    format!("the pulses {name} receives on {label} {what}; the ESC ignores them")
                });
                return;
            }
        };
        self.accept(index, frame, ctx);
        if frame.bidirectional {
            let value = self.telemetry(index);
            self.motors[index].replies += 1;
            ctx.send_wave(pin, telemetry_wave(value, frame.end + TURNAROUND_NS, frame.kbaud));
        }
    }
    fn describe(&self) -> Value {
        let motors: Vec<Value> = self
            .motors
            .iter()
            .map(|m| {
                json!({
                    "connected": m.pin.is_some(),
                    "signal": m.frame.map(|(f, _)| format!("DShot{}{}", f.kbaud, if f.bidirectional { " bidirectional" } else { "" })),
                    "value": m.frame.map(|(f, _)| f.value),
                    "throttle": (m.throttle * 1e4).round() / 1e4,
                    "rpm": m.rpm.round(),
                    "reversed": m.reversed,
                    "last_command": m.last_command,
                    "frames": m.frames,
                    "replies": m.replies,
                    "checksum_errors": m.checksum_errors,
                    "shape_errors": m.shape_errors,
                })
            })
            .collect();
        json!({ "armed": self.armed, "volts": self.volts, "amps": (self.amps * 100.0).round() / 100.0, "motors": motors })
    }
}

pub const ESC4IN1: Model = Model {
    name: "Esc4in1",
    roles: &["VBAT", "GND", "M1", "M2", "M3", "M4", "CURR"],
    supplies: &[("VBAT", "GND")],
    outputs: &["CURR"],
    ..Model::PLUG
};

board::module! { parts: { &ESC4IN1 => |spec| Some(Box::new(Esc4in1::new(spec))) } }
