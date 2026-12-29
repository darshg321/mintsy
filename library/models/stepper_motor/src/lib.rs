//! A stepper motor with two coils on four wires, alone or with the axis that it moves. It knows nothing of the driver: it feels the
//! currents that the circuit pushes through its coils, and works against them with its resistance and with the voltage that its
//! magnet and its inductance make. So a coil that is open, turned round or swapped does here what it does on a bench.
mod axis;
mod rotor;

use axis::Axis;
use board::{Branch, Ctx, Kind, Model, Ns, Part, PartSpec, Setting, Severity};
use kit::electrical::{flag, number, rounded};
use rotor::{Build, Hold, Rotor};
use serde_json::{Value, json};
use std::f64::consts::TAU;

const TICK: u32 = 1;
/// While it turns its currents are looked at 32 times for each circle of the field, within these limits.
const LOOKS: f64 = 32.0;
const SHORTEST: Ns = 100_000;
const LONGEST: Ns = 400_000;
/// A change of current that is worth waking up for, and one of the voltage against it that the circuit should hear of.
const AMPS: f64 = 1e-3;
const VOLTS: f64 = 0.1;
/// "Temperature rise 80 °C max., rated current, 2 phases on" stands in the data sheets of such motors. The time is that of half a
/// kilogram of iron.
const RISE_C: f64 = 80.0;
const HEAT_S: f64 = 1500.0;
/// A turning motor looks at its heat this often.
const HEAT_LOOK_S: f64 = 5e-3;
/// More than this share above the rated current is too much, once it has lasted.
const TOO_MUCH: f64 = 1.25;
const LASTS: Ns = 500_000_000;
/// Steps that are lost without a mistake: a stall is noticed after four, and an axis that has no switch finds its end by it.
const LOST: f64 = 20.0;

struct StepperMotor {
    build: Build,
    rotor: Rotor,
    axis: Option<Axis>,
    coils: [Option<Branch>; 2],
    counter: [f64; 2],
    blocked: bool,
    /// Newton against the axis, or newton metres against the turning.
    load: f64,
    running: bool,
    last: Ns,
    celsius: f64,
    /// Seconds since its temperature was last worked out.
    cooled: f64,
    /// Since when its current has been too high.
    hot_since: Option<Ns>,
}

impl StepperMotor {
    fn new(spec: &PartSpec) -> Self {
        let positive = |key: &str, otherwise: f64| spec.param_f64(key, otherwise).max(1e-9);
        let axis = Axis::new(spec);
        let holding_nm = positive("holding_nm", 0.4);
        // a mass on a belt is as hard to turn as one at the radius of the pulley
        let mass = axis.as_ref().map_or(0.0, |axis| spec.param_f64("load_kg", 0.3) * (axis.mm_per_turn / 1000.0 / TAU).powi(2));
        Self {
            build: Build {
                steps: 360.0 / positive("step_degrees", 1.8),
                ohms: positive("ohms", 2.0),
                henry: spec.param_f64("henry", 3e-3),
                amps: positive("amps", 1.5),
                holding_nm,
                inertia: spec.param_f64("rotor_gcm2", 60.0).max(1.0) * 1e-7 + mass,
                friction_nm: spec.param_f64("friction_nm", holding_nm * if axis.is_some() { 0.05 } else { 0.02 }),
            },
            rotor: Rotor::default(),
            axis,
            coils: [None; 2],
            counter: [0.0; 2],
            blocked: false,
            load: 0.0,
            running: false,
            last: 0,
            celsius: 25.0,
            cooled: 0.0,
            hot_since: None,
        }
    }
    fn hold(&self) -> Hold {
        // a load works against moving away from the start, as a weight on a vertical axis does
        let load_nm = -self.axis.as_ref().map_or(self.load, |axis| axis.torque(self.load));
        Hold { blocked: self.blocked, load_nm, range: self.axis.as_ref().map(|axis| axis.range(self.build.poles())) }
    }
    fn coil_amps(&self, ctx: &Ctx) -> [f64; 2] {
        self.coils.map(|coil| coil.map_or(0.0, |coil| ctx.branch_amps(coil)))
    }
    fn wake(&mut self, ctx: &mut Ctx) {
        if !std::mem::replace(&mut self.running, true) {
            self.last = ctx.now();
            ctx.after(SHORTEST, TICK);
        }
    }
    fn place(&self) -> f64 {
        self.axis.as_ref().map_or(0.0, |axis| axis.place(self.rotor.angle, self.build.poles()))
    }
    fn tick(&mut self, ctx: &mut Ctx) {
        let now = ctx.now();
        let passed = now - std::mem::replace(&mut self.last, now);
        let (seconds, amps, hold) = (passed as f64 * 1e-9, self.coil_amps(ctx), self.hold());
        let moves = self.rotor.turn(&self.build, &hold, amps, seconds);
        let counter = if moves { self.rotor.counter_volts(&self.build) } else { [0.0; 2] };
        let changed = (0..2).any(|coil| (counter[coil] - self.counter[coil]).abs() > VOLTS);
        if changed || !moves && self.counter != counter {
            self.counter = counter;
            self.wire(ctx);
        }
        let place = self.place();
        if let Some(axis) = &mut self.axis {
            axis.press(ctx, place);
        }
        self.cooled += seconds;
        let heat = if moves && self.cooled < HEAT_LOOK_S { false } else { self.warm(ctx, amps) };
        self.running = moves || heat;
        if self.running {
            let turn = TAU / LOOKS / self.rotor.field_speed.abs().max(1.0) * 1e9;
            let wait = if moves { (turn as Ns).clamp(SHORTEST, LONGEST) } else { LASTS };
            ctx.after(wait, TICK);
        }
        if self.rotor.lost_steps().abs() >= LOST {
            let (name, lost) = (ctx.reference(), self.rotor.lost_steps().abs());
            // too much current is another trouble
            ctx.report(Severity::Warning, Kind::Limits, &[&name, "its steps"], || {
                format!("{name} does not follow its driver: it has lost {lost} full steps")
            });
        }
    }
    /// Closes the coils with the voltage that they make themselves.
    fn wire(&self, ctx: &mut Ctx) {
        for (coil, volts) in self.coils.iter().zip(self.counter) {
            if let Some(coil) = coil {
                ctx.close_branch(*coil, self.build.ohms, volts);
            }
        }
    }
    /// True as long as something about its heat has to be watched.
    fn warm(&mut self, ctx: &mut Ctx, amps: [f64; 2]) -> bool {
        let seconds = std::mem::take(&mut self.cooled);
        let share = (amps[0].powi(2) + amps[1].powi(2)) / (2.0 * self.build.amps.powi(2));
        let end = 25.0 + RISE_C * share;
        self.celsius = end + (self.celsius - end) * (-seconds / HEAT_S).exp();
        if share <= TOO_MUCH * TOO_MUCH {
            self.hot_since = None;
            return false;
        }
        let since = *self.hot_since.get_or_insert(ctx.now());
        if ctx.now() < since + LASTS {
            return true;
        }
        let (name, rated) = (ctx.reference(), self.build.amps);
        ctx.report(Severity::Warning, Kind::Limits, &[&name], || {
            format!("{name} gets {:.1} A in each coil and is rated for {rated} A: it becomes too hot", share.sqrt() * rated)
        });
        false
    }
}

impl Part for StepperMotor {
    fn start(&mut self, ctx: &mut Ctx) {
        self.coils = [["A1", "A2"], ["B1", "B2"]].map(|names| {
            let [one, two] = names.map(|name| ctx.soldered_pin(name));
            one.zip(two).map(|(one, two)| ctx.branch(one, two))
        });
        self.wire(ctx);
        let place = self.place();
        if let Some(axis) = &mut self.axis {
            axis.start(ctx);
            axis.press(ctx, place);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.tick(ctx);
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        if self.running {
            return;
        }
        let (amps, before) = (self.coil_amps(ctx), self.rotor.amps());
        if (0..2).any(|coil| (amps[coil] - before[coil]).abs() > AMPS) {
            self.wake(ctx);
        }
    }
    fn describe(&self) -> Value {
        let (poles, rotor) = (self.build.poles(), &self.rotor);
        let amps = rotor.amps();
        let watts = (amps[0].powi(2) + amps[1].powi(2)) * self.build.ohms;
        let mut state = json!({
            "full_steps": rounded(rotor.angle / TAU * 4.0),
            "turns": rounded(rotor.angle / TAU / poles),
            "rpm": rounded(rotor.speed / TAU / poles * 60.0),
            "coil_amps": [rounded(amps[0]), rounded(amps[1])],
            "lost_steps": rotor.lost_steps(),
            "watts": rounded(watts),
            "temperature_c": rounded(self.celsius),
            "blocked": self.blocked,
        });
        match &self.axis {
            Some(axis) => {
                state["position_mm"] = json!(rounded(self.place()));
                state["speed_mm_s"] = json!(rounded(axis.along(rotor.speed, poles)));
                state["at_ends"] = json!(axis.pressed());
                state["load_n"] = json!(self.load);
            }
            None => state["load_nm"] = json!(self.load),
        }
        state
    }
    fn settings(&self) -> Vec<Setting> {
        let mut all = vec![Setting::switch("blocked", "Blocked")];
        match &self.axis {
            Some(axis) => {
                all.push(Setting::number("load_n", "Force against it", [-100.0, 100.0], 1.0, "N"));
                all.push(Setting::number("position_mm", "Position", [0.0, axis.length], 0.1, "mm"));
            }
            None => all.push(Setting::number("load_nm", "Torque against it", [-1.0, 1.0], 0.01, "N m")),
        }
        all
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match (key, &self.axis) {
            ("blocked", _) => self.blocked = flag(key, value)?,
            ("load_n", Some(_)) | ("load_nm", None) => self.load = number(key, value)?,
            ("position_mm", Some(axis)) => {
                // a hand moves it; a motor with current then holds it at the nearest place
                let mm = number(key, value)?.clamp(0.0, axis.length);
                let [low, high] = axis.range(self.build.poles());
                let share = (mm - axis.place(low, self.build.poles())) / axis.along(high - low, self.build.poles());
                let angle = low + share * (high - low);
                self.rotor.move_to(angle);
            }
            _ => return Err(format!("no setting named {key}")),
        }
        self.wake(ctx);
        Ok(())
    }
}

/// `MIN1` and `MIN2` are the contacts of the switch at the start of the axis, `MAX1` and `MAX2` those at its end.
pub const STEPPER_MOTOR: Model =
    Model { name: "StepperMotor", roles: &["A1", "A2", "B1", "B2", "MIN1", "MIN2", "MAX1", "MAX2"], ..Model::PLUG };

board::module! { parts: { &STEPPER_MOTOR => |spec| Some(Box::new(StepperMotor::new(spec))) } }
