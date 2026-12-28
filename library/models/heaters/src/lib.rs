//! Things that get hot on purpose: a heating resistor in a block of metal with a thermistor in it, as in the hot end and the bed of a
//! 3D printer, a hot plate or an iron. The three belong together, because the program of the board closes the loop over them.
mod fan;
mod thermistor;

use board::{Branch, Ctx, Kind, Model, Ns, Part, PartSpec, Setting, Severity};
use fan::{Blower, Fan};
use kit::electrical::{MS, flag, number, rounded};
use serde_json::{Value, json};
use thermistor::Curve;

const TICK: u32 = 1;
const TICK_NS: Ns = 50 * MS;
/// The thermistor's wire hears of a change of its resistance by this share: a hundredth of a degree.
const SHARE: f64 = 5e-4;
/// Closer than this to the air it counts as cold, in kelvin.
const COLD: f64 = 0.02;

struct Block {
    ohms: f64,
    /// Joules for each kelvin, and watts that go into the air for each, still and with the fan at full speed.
    joules: f64,
    loss: f64,
    fan_loss: f64,
    /// Seconds by which the sensor is behind.
    lag: f64,
    most: f64,
    curve: Curve,
    fan: Blower,
    resistor: Option<Branch>,
    sensor: Option<Branch>,
    heater_connected: bool,
    sensor_connected: bool,
    air: f64,
    celsius: f64,
    sensor_celsius: f64,
    sensor_ohms: f64,
    /// Power now, and energy since the last tick.
    watts: f64,
    energy: f64,
    counted: Ns,
    last: Ns,
    running: bool,
}

impl Block {
    fn new(spec: &PartSpec) -> Self {
        let watts = spec.param_f64("watts", 40.0).max(0.1);
        let volts = spec.param_f64("volts", 24.0).max(0.1);
        let air = spec.param_f64("air_c", 25.0);
        Self {
            ohms: spec.param_f64("ohms", volts * volts / watts).max(1e-2),
            joules: spec.param_f64("joules_per_k", 15.0).max(1e-3),
            loss: spec.param_f64("watts_per_k", 0.1).max(1e-6),
            fan_loss: spec.param_f64("fan_watts_per_k", 0.06),
            lag: spec.param_f64("lag_s", 1.5).max(1e-3),
            most: spec.param_f64("celsius_max", 320.0),
            curve: Curve::new(spec),
            fan: Blower::new(spec, "fan_"),
            resistor: None,
            sensor: None,
            heater_connected: true,
            sensor_connected: true,
            air,
            celsius: air,
            sensor_celsius: air,
            sensor_ohms: 0.0,
            watts: 0.0,
            energy: 0.0,
            counted: 0,
            last: 0,
            running: false,
        }
    }
    fn wire(&self, ctx: &mut Ctx) {
        match self.resistor {
            Some(heater) if self.heater_connected => ctx.close_branch(heater, self.ohms, 0.0),
            Some(heater) => ctx.open_branch(heater),
            None => {}
        }
        match self.sensor {
            Some(sensor) if self.sensor_connected => ctx.close_branch(sensor, self.sensor_ohms, 0.0),
            Some(sensor) => ctx.open_branch(sensor),
            None => {}
        }
    }
    /// Energy up to now, with the power that flowed until now.
    fn count(&mut self, ctx: &Ctx) {
        let now = ctx.now();
        self.energy += self.watts * (now - std::mem::replace(&mut self.counted, now)) as f64 * 1e-9;
        let amps = self.resistor.map_or(0.0, |heater| ctx.branch_amps(heater));
        self.watts = amps * amps * self.ohms;
    }
    fn wake(&mut self, ctx: &mut Ctx) {
        if !std::mem::replace(&mut self.running, true) {
            self.last = ctx.now();
            ctx.after(TICK_NS, TICK);
        }
    }
    fn tick(&mut self, ctx: &mut Ctx) {
        self.count(ctx);
        let now = ctx.now();
        let seconds = (now - std::mem::replace(&mut self.last, now)) as f64 * 1e-9;
        let blows = self.fan.turn(ctx, seconds);
        let loss = self.loss + self.fan_loss * self.fan.speed;
        // towards the temperature at which the air takes what comes in
        let end = self.air + std::mem::take(&mut self.energy) / seconds.max(1e-9) / loss;
        self.celsius = end + (self.celsius - end) * (-seconds * loss / self.joules).exp();
        self.sensor_celsius = self.celsius + (self.sensor_celsius - self.celsius) * (-seconds / self.lag).exp();
        let ohms = self.curve.ohms(self.sensor_celsius);
        if (ohms / self.sensor_ohms - 1.0).abs() > SHARE {
            self.sensor_ohms = ohms;
            self.wire(ctx);
        }
        if self.celsius > self.most {
            let (name, limit) = (ctx.reference(), self.most);
            ctx.report(Severity::Error, Kind::Limits, &[&name], || {
                format!("{name} has got hotter than the {limit} °C that it stands")
            });
        }
        let cold = |celsius: f64| (celsius - self.air).abs() < COLD;
        self.running = self.watts > 0.0 || blows || !cold(self.celsius) || !cold(self.sensor_celsius);
        if self.running {
            ctx.after(TICK_NS, TICK);
        }
    }
}

impl Part for Block {
    fn start(&mut self, ctx: &mut Ctx) {
        let between = |ctx: &mut Ctx, names: [&str; 2]| {
            let [one, two] = names.map(|name| ctx.soldered_pin(name));
            one.zip(two).map(|(one, two)| ctx.branch(one, two))
        };
        self.resistor = between(ctx, ["HEAT1", "HEAT2"]);
        self.sensor = between(ctx, ["SENSE1", "SENSE2"]);
        self.fan.start(ctx, ["FAN+", "FAN-"]);
        self.sensor_ohms = self.curve.ohms(self.sensor_celsius);
        self.wire(ctx);
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.count(ctx);
        self.fan.count(ctx);
        if self.watts > 0.0 || self.fan.drive(ctx) > 0.0 {
            self.wake(ctx);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.tick(ctx);
    }
    fn describe(&self) -> Value {
        json!({
            "temperature_c": rounded(self.celsius),
            "sensor_c": rounded(self.sensor_celsius),
            "sensor_ohms": self.sensor_ohms.round(),
            "heater_watts": rounded(self.watts),
            "fan_rpm": self.fan.rpm(),
            "heater_connected": self.heater_connected,
            "sensor_connected": self.sensor_connected,
            "air_c": self.air,
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![
            Setting::number("temperature_c", "Temperature", [0.0, 300.0], 1.0, "°C"),
            Setting::number("air_c", "Air around it", [-20.0, 80.0], 1.0, "°C"),
            Setting::switch("heater_connected", "Heater connected"),
            Setting::switch("sensor_connected", "Sensor connected"),
        ]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "temperature_c" => self.celsius = number(key, value)?.clamp(-50.0, 1000.0),
            "air_c" => self.air = number(key, value)?.clamp(-50.0, 300.0),
            "heater_connected" => self.heater_connected = flag(key, value)?,
            "sensor_connected" => self.sensor_connected = flag(key, value)?,
            _ => return Err(format!("no setting named {key}")),
        }
        self.wire(ctx);
        self.wake(ctx);
        Ok(())
    }
}

/// The two differ in their figures only.
pub const HOT_END: Model =
    Model { name: "HotEnd", roles: &["HEAT1", "HEAT2", "SENSE1", "SENSE2", "FAN+", "FAN-"], ..Model::PLUG };
pub const HEATED_BED: Model = Model { name: "HeatedBed", roles: &["HEAT1", "HEAT2", "SENSE1", "SENSE2"], ..Model::PLUG };
pub const FAN: Model = Model { name: "Fan", roles: &["PLUS", "MINUS", "TACHO"], ..Model::PLUG };

board::module! { parts: {
    &HOT_END => |spec| Some(Box::new(Block::new(spec))),
    &HEATED_BED => |spec| Some(Box::new(Block::new(spec))),
    &FAN => |spec| Some(Box::new(Fan::new(spec))),
} }
