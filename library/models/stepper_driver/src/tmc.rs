//! The families `TMC220x` and `TMC222x`: steps come in on a pin, currents go out, and registers behind one wire say how large they are.
//! Sections and pages are those of the TMC2209 data sheet, revision 1.09; its figures and those of its sisters stand in their entries.
use crate::output::Short;
use crate::registers::{self as reg, Registers};
use crate::stage::{LATEST, Pace, Stage};
use crate::uart::{self, Answer, Datagram, Heard, Receiver};
use board::{Ctx, Kind, Level, Ns, Part, PartSpec, PinId, Severity};
use kit::electrical::{MS, wired};
use serde_json::{Value, json};

// timers
const FLUSH: u32 = 1;
const SLOW: u32 = 2;
const BYTE: u32 = 3;
const TALK: u32 = 4;
const READY: u32 = 5;
const TURN: u32 = 6;
/// While it turns the motor by itself, see `VACTUAL`.
const OWN_NS: Ns = 100_000;

const SLOW_NS: Ns = 5 * MS;
const COOLING_NS: Ns = 100 * MS;
/// With this voltage behind this resistance the sense resistors are measured at power-on.
const PROBE_VOLTS: f64 = 1.0;
const PROBE_OHMS: f64 = 100.0;
/// More than this at a sense pin is no sense resistor.
const NO_SENSE_OHMS: f64 = 20.0;
/// "standstill indicator: 2^20 clocks after the last step pulse", section 5.5.3.
const STANDSTILL_CLOCKS: f64 = 1_048_576.0;
/// Unit of `TPOWERDOWN` and `IHOLDDELAY`, section 5.2.
const POWER_DOWN_CLOCKS: f64 = 262_144.0;
/// `StallGuard` without load, figure 11.1.
const SG_IDLE: f64 = 480.0;
/// Wrong datagrams until it is said.
const ERRORS: u32 = 3;

struct Figures {
    clock_hz: f64,
    /// Full scale at the sense resistor by `vsense`, and what the chip adds to the resistor.
    full_volts: [f64; 2],
    extra_ohms: f64,
    /// Supply range that it is made for, and what destroys it.
    volts: (f64, f64),
    volts_abs: f64,
    io_volts: [f64; 2],
    version: u32,
    stallguard: bool,
    /// Whether MS1 and MS2 are also an address.
    addressed: bool,
    /// Microsteps by MS2 and MS1.
    microsteps: [f64; 4],
    /// The pins of `IOIN` by bit.
    inputs: Vec<String>,
}

impl Figures {
    fn new(spec: &PartSpec) -> Self {
        let list = |key: &str, at: usize, otherwise: f64| {
            spec.params.get(key).and_then(|list| list.get(at)).and_then(Value::as_f64).unwrap_or(otherwise)
        };
        let names = spec.params.get("ioin").and_then(Value::as_array).into_iter().flatten();
        Self {
            clock_hz: spec.param_f64("clock_hz", 12e6),
            full_volts: [spec.param_f64("sense_volts", 0.325), spec.param_f64("sense_volts_high", 0.18)],
            extra_ohms: spec.param_f64("sense_extra_ohms", 0.02),
            volts: (list("supply_vs", 0, 4.7), list("supply_vs", 1, 29.0)),
            volts_abs: spec.param_f64("motor_volts_abs", 33.0),
            io_volts: [list("supply_vcc_io", 0, 3.0), list("supply_vcc_io", 1, 5.25)],
            version: spec.param_f64("version", 33.0) as u32,
            stallguard: spec.params.get("stallguard").and_then(Value::as_bool).unwrap_or(true),
            addressed: spec.params.get("addressed").and_then(Value::as_bool).unwrap_or(true),
            microsteps: [0, 1, 2, 3].map(|at| list("microsteps", at, 16.0)),
            inputs: names.map(|name| name.as_str().unwrap_or_default().to_owned()).collect(),
        }
    }
}

#[derive(Default)]
struct Pins {
    step: Option<PinId>,
    dir: Option<PinId>,
    enn: Option<PinId>,
    ms: [Option<PinId>; 2],
    uart: Option<PinId>,
    spread: Option<PinId>,
    standby: Option<PinId>,
    vref: Option<PinId>,
    diag: Option<PinId>,
    index: Option<PinId>,
    supply: Option<PinId>,
    io: Option<PinId>,
    sense: [Option<PinId>; 2],
}

pub struct Tmc22xx {
    figures: Figures,
    pins: Pins,
    registers: Registers,
    receiver: Receiver,
    answer: Answer,
    stage: Stage,
    pace: Pace,
    /// Resistance found at the sense pins.
    sense_ohms: [f64; 2],
    ready: bool,
    /// Steps since power-on in entries of the table, and whether there were any.
    count: i32,
    stepped: bool,
    last_step: Ns,
    /// Time between two entries of the table, in clocks.
    step_clocks: f64,
    /// Current scale in force, 0 to 31.
    scale: u8,
    /// Full step in which `StallGuard` was last worked out, its result, and the greatest that the motor has shown per speed.
    full_step: i32,
    stall_guard: f64,
    gradient: f64,
    stalled: bool,
    steps: u64,
    errors: u32,
}

impl Tmc22xx {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::new(spec);
        Self {
            stage: Stage::new(spec, figures.volts.1),
            pace: Pace::default(),
            figures,
            pins: Pins::default(),
            registers: Registers::default(),
            receiver: Receiver::default(),
            answer: Answer::default(),
            sense_ohms: [f64::INFINITY; 2],
            ready: false,
            count: 0,
            stepped: false,
            last_step: 0,
            step_clocks: f64::INFINITY,
            scale: 31,
            full_step: 0,
            stall_guard: 0.0,
            gradient: 0.0,
            stalled: false,
            steps: 0,
            errors: 0,
        }
    }

    fn high(ctx: &Ctx, pin: Option<PinId>) -> bool {
        pin.is_some_and(|pin| ctx.level(pin) == Level::High)
    }
    fn spreads(&self, ctx: &Ctx) -> bool {
        self.registers.spreads() != Self::high(ctx, self.pins.spread)
    }
    /// "`StealthChop` PWM mode is enabled, if configured": `TPWMTHRS`, section 5.2.
    fn is_stealthy(&self, ctx: &Ctx) -> bool {
        let threshold = f64::from(self.registers.pwm_threshold);
        !self.spreads(ctx) && (threshold == 0.0 || self.step_clocks >= threshold)
    }
    fn step_width(&self, ctx: &Ctx) -> i32 {
        self.registers.step().unwrap_or_else(|| {
            let pins = usize::from(Self::high(ctx, self.pins.ms[0])) | usize::from(Self::high(ctx, self.pins.ms[1])) << 1;
            (256.0 / self.figures.microsteps[pins].max(1.0)) as i32
        })
    }
    /// Place in the table: with coarser steps in the middle of the entries that a step covers, section 13.2.
    fn place(&self, width: i32) -> i32 {
        if self.stepped { self.count.div_euclid(width) * width + width / 2 } else { self.count }
    }
    fn is_enabled(&self, ctx: &Ctx) -> bool {
        self.ready
            && !self.stage.too_hot
            && self.stage.fault.is_none()
            && !self.registers.chopper_is_off()
            && !Self::high(ctx, self.pins.enn)
            && !Self::high(ctx, self.pins.standby)
    }

    /// Peak of the coil current by phase at the full scale of 32/32: section 9.
    fn full_amps(&self, ctx: &Ctx) -> [f64; 2] {
        let vref = self.pins.vref;
        if self.registers.senses_inside() {
            // "3300 times" what flows into VREF, section 20.2
            let amps = vref.map_or(0.0, |pin| -ctx.amps(pin)).max(0.0) * 3300.0;
            return [amps; 2];
        }
        let volts = self.figures.full_volts[usize::from(self.registers.high_sensitivity())];
        let share = if self.registers.scales_by_pin() {
            vref.and_then(|pin| ctx.volts(pin)).map_or(0.73, |volts| (volts / 2.5).clamp(0.0, 1.0))
        } else {
            1.0
        };
        self.sense_ohms.map(|ohms| if ohms < NO_SENSE_OHMS { share * volts / (ohms + self.figures.extra_ohms) } else { 0.0 })
    }

    /// Brings the coils up to date with the counter and the current scale.
    fn apply(&mut self, ctx: &mut Ctx) {
        let width = self.step_width(ctx);
        let place = self.place(width);
        self.pace.done(ctx.now());
        let full = self.full_amps(ctx);
        let share = f64::from(self.scale + 1) / 32.0;
        // MSCURACT: B is the sine and A the cosine
        let (sine, cosine) = (f64::from(place) * std::f64::consts::TAU / 1024.0).sin_cos();
        self.stage.output.set(ctx, [full[0] * share * cosine, full[1] * share * sine]);
        let full_step = place.div_euclid(256);
        if full_step != self.full_step {
            let steps = (full_step - self.full_step).unsigned_abs();
            self.full_step = full_step;
            self.digest(ctx, steps);
        }
        if self.pins.index.is_some() {
            let first = place.rem_euclid(1024) < width;
            self.show_index(ctx, first);
        }
    }
    fn show_index(&self, ctx: &mut Ctx, first: bool) {
        let warns = self.registers.gconf >> 4 & 1 == 1;
        let high = if warns { self.stage.heat.celsius(ctx.now()) > self.registers.limits_celsius()[1] } else { first };
        if let Some(pin) = self.pins.index.filter(|pin| (ctx.level(*pin) == Level::High) != high) {
            ctx.drive_logic(pin, high);
        }
    }

    /// What the bridges did since the last time, and after a full step the load of the motor.
    fn digest(&mut self, ctx: &mut Ctx, full_steps: u32) {
        let Some(work) = self.stage.digest(ctx) else { return };
        if full_steps == 0 {
            return;
        }
        // radians of the field per second
        let speed = self.figures.clock_hz / self.step_clocks * std::f64::consts::TAU / 1024.0;
        if self.is_stealthy(ctx) && speed > 0.0 && work.amps_squared > 0.0025 {
            // The voltage ahead of the current comes from the turning magnet and the inductance. Both grow with the speed, and the
            // magnet's share falls when the load pushes the rotor behind.
            let now = (work.ahead / speed).max(0.0);
            self.gradient = self.gradient.max(now);
            let share = if self.gradient > 0.0 { now / self.gradient } else { 1.0 };
            self.stall_guard = SG_IDLE * share * share;
            let (fast, slow) = (f64::from(self.registers.pwm_threshold), f64::from(self.registers.cool_threshold));
            let watched = slow >= self.step_clocks && self.step_clocks > fast;
            self.stalled = watched && self.stall_guard < f64::from(self.registers.stall_threshold * 2);
        } else {
            self.stalled = false;
        }
        self.show_diag(ctx);
    }
    fn show_diag(&self, ctx: &mut Ctx) {
        let high = self.stage.fault.is_some() || self.stage.too_hot || self.stalled;
        if let Some(pin) = self.pins.diag.filter(|pin| (ctx.level(*pin) == Level::High) != high) {
            ctx.drive_logic(pin, high);
        }
    }

    /// The bridges go on or off, whichever the pins and registers ask for now.
    fn switch(&mut self, ctx: &mut Ctx) {
        // "Reset error condition by ENN=high", section 2.2, or by TOFF = 0
        if Self::high(ctx, self.pins.enn) || self.registers.chopper_is_off() {
            self.stage.fault = None;
        }
        let on = self.is_enabled(ctx);
        let was = self.stage.is_on();
        if on && !was {
            // the full current flows until the standstill has been noticed again
            (self.scale, self.last_step, self.gradient) = (self.registers.run, ctx.now(), 0.0);
            self.apply(ctx);
            ctx.cancel(SLOW);
            ctx.after(SLOW_NS, SLOW);
        } else if !on && was {
            self.digest(ctx, 0);
            self.stage.off(ctx);
            self.stalled = false;
        } else if on {
            self.apply(ctx);
        }
        self.show_diag(ctx);
    }

    fn step(&mut self, ctx: &mut Ctx) {
        let forward = Self::high(ctx, self.pins.dir) == self.registers.turns_back();
        let width = self.step_width(ctx);
        self.advance(ctx, if forward { width } else { -width });
        let now = ctx.at();
        let clocks = (now.saturating_sub(self.last_step)) as f64 * 1e-9 * self.figures.clock_hz;
        self.step_clocks = if clocks > STANDSTILL_CLOCKS { f64::INFINITY } else { clocks / f64::from(width) };
        self.last_step = now;
    }
    fn advance(&mut self, ctx: &mut Ctx, entries: i32) {
        self.count = self.count.wrapping_add(entries);
        self.stepped = true;
        self.steps += 1;
        if !self.stage.is_on() {
            return;
        }
        if self.scale != self.registers.run {
            self.scale = self.registers.run;
            self.apply(ctx);
            return;
        }
        if self.pace.step(ctx, entries, FLUSH) {
            self.apply(ctx);
        }
    }

    /// Every few milliseconds while the bridges are on: hold current, heat, and what is wrong.
    fn look_around(&mut self, ctx: &mut Ctx) {
        self.digest(ctx, 0);
        let (now, clock) = (ctx.now(), self.figures.clock_hz);
        let rested = now.saturating_sub(self.last_step) as f64 * 1e-9 * clock - STANDSTILL_CLOCKS;
        let turning = self.registers.velocity != 0;
        let powers_down =
            self.registers.ignores_power_down_pin() || !uart::is_idle(ctx, self.pins.uart) || self.pins.uart.is_none();
        let resting = rested - f64::from(self.registers.power_down) * POWER_DOWN_CLOCKS;
        if rested > 0.0 {
            (self.step_clocks, self.stalled) = (f64::INFINITY, false);
        }
        if !turning && powers_down && resting > 0.0 && self.scale != self.registers.hold {
            // one step of the current scale for each delay
            let steps = match self.registers.hold_delay {
                0 => 31.0,
                delay => resting / (f64::from(delay) * POWER_DOWN_CLOCKS),
            };
            let (run, hold) = (self.registers.run, self.registers.hold);
            self.scale = run.saturating_sub(steps.min(31.0) as u8).max(hold);
            self.apply(ctx);
        }
        if self.stage.look(ctx, self.registers.limits_celsius()) {
            self.registers.gstat |= reg::DRV_ERR;
        }
        self.switch(ctx);
        ctx.cancel(SLOW);
        if self.stage.is_on() {
            ctx.after(SLOW_NS, SLOW);
        } else {
            self.stage.heat.take(now, 0.0);
            if self.stage.heat.last() > 26.0 {
                ctx.after(COOLING_NS, SLOW);
            }
        }
    }

    // ---- the wire ------------------------------------------------------------------------------------------------
    fn address(&self, ctx: &Ctx) -> u8 {
        let bit = |at: usize| u8::from(self.figures.addressed && Self::high(ctx, self.pins.ms[at]));
        bit(0) | bit(1) << 1
    }
    fn hear(&mut self, ctx: &mut Ctx, heard: Heard) {
        match heard {
            Heard::Whole(Datagram::Write { address, register, value }) if address == self.address(ctx) => {
                let before = (self.registers.velocity, self.registers.senses_inside());
                if self.registers.write(register, value, self.figures.stallguard) {
                    if register == reg::IHOLD_IRUN {
                        // a motor that stands goes to its new hold current from the new run current
                        self.scale = self.registers.run;
                    }
                    if self.registers.senses_inside() != before.1 {
                        self.hold_reference(ctx);
                    }
                    if self.registers.velocity != 0 && before.0 == 0 {
                        ctx.after(LATEST, TURN);
                    }
                    self.switch(ctx);
                }
            }
            Heard::Whole(Datagram::Read { address, register }) if address == self.address(ctx) => {
                let value = self.registers.read(register).unwrap_or_else(|| self.look_up(ctx, register));
                let wait = self.answer.start(register, value, self.receiver.bit, self.registers.send_delay);
                // it was heard half a bit before the end of the stop bit
                ctx.after(wait + self.receiver.bit / 2, TALK);
            }
            Heard::Whole(_) => {}
            Heard::WrongChecksum | Heard::NotUnderstood => {
                self.errors += 1;
                if self.errors == ERRORS && heard == Heard::WrongChecksum {
                    let name = ctx.reference();
                    ctx.report(Severity::Warning, Kind::Signal, &[&name], || {
                        format!("datagrams reach {name} with a wrong checksum, and it ignores them")
                    });
                }
            }
        }
    }
    /// Registers that show what the chip does.
    fn look_up(&self, ctx: &Ctx, register: u8) -> u32 {
        let width = self.step_width(ctx);
        let place = self.place(width).rem_euclid(1024);
        let (sine, cosine) = (f64::from(place) * std::f64::consts::TAU / 1024.0).sin_cos();
        let nine_bits = |share: f64| (share * 248.0).round() as i32 as u32 & 0x1FF;
        match register {
            reg::IOIN => {
                let pin = |name: &String| ctx.pin(name).is_some_and(|pin| ctx.level(pin) == Level::High);
                let bits = self.figures.inputs.iter().enumerate();
                bits.map(|(at, name)| u32::from(name == "1" || pin(name)) << at).sum::<u32>() | self.figures.version << 24
            }
            reg::TSTEP => self.step_clocks.min(1_048_575.0) as u32,
            reg::SG_RESULT if self.figures.stallguard => self.stall_guard as u32 & 0x1FE,
            reg::MSCNT => place as u32,
            reg::MSCURACT => nine_bits(cosine) << 16 | nine_bits(sine),
            reg::DRV_STATUS => self.status(ctx),
            reg::PWM_AUTO => 0x000E_0024, // where the regulation begins: PWM_GRAD 14 and PWM_OFS 36
            _ => 0,
        }
    }
    fn status(&self, ctx: &Ctx) -> u32 {
        let now = ctx.now();
        let celsius = self.stage.heat.celsius(now);
        let above = |limit: f64| celsius > limit;
        let shares = if self.stage.is_on() { self.stage.output.shares() } else { [1.0; 2] };
        let short = |phase: usize, ground: bool| {
            self.stage.fault.is_some_and(|(at, short)| at == phase && (short == Short::Ground) == ground)
        };
        let bits = [
            (0, above(self.registers.limits_celsius()[1])),
            (1, self.stage.too_hot),
            (2, short(0, true)),
            (3, short(1, true)),
            (4, short(0, false)),
            (5, short(1, false)),
            (6, shares[0] < 0.7),
            (7, shares[1] < 0.7),
            (8, above(120.0)),
            (9, above(143.0)),
            (10, above(150.0)),
            (11, above(157.0)),
            (30, self.is_stealthy(ctx)),
            (31, now.saturating_sub(self.last_step) as f64 * 1e-9 * self.figures.clock_hz > STANDSTILL_CLOCKS),
        ];
        bits.iter().map(|(at, on)| u32::from(*on) << at).sum::<u32>() | u32::from(self.scale) << 16
    }
    /// The input VREF: 1.8 V behind 240 kOhm, or 410 Ohm to ground when the chip measures with its transistors. Section 20.2.
    fn hold_reference(&self, ctx: &mut Ctx) {
        if let Some(pin) = self.pins.vref {
            if self.registers.senses_inside() { ctx.drive(pin, 0.0, 410.0) } else { ctx.drive(pin, 1.8, 240e3) }
        }
    }
    /// The sense resistors are known now.
    fn begin(&mut self, ctx: &mut Ctx) {
        for (ohms, pin) in self.sense_ohms.iter_mut().zip(self.pins.sense) {
            let Some(pin) = pin else { continue };
            let volts = ctx.volts(pin).unwrap_or(PROBE_VOLTS);
            *ohms = PROBE_OHMS * volts / (PROBE_VOLTS - volts).max(1e-9);
            ctx.release(pin);
        }
        if self.sense_ohms.iter().any(|ohms| *ohms >= NO_SENSE_OHMS) {
            let name = ctx.reference();
            ctx.report(Severity::Error, Kind::Silent, &[&name], || {
                format!("{name} cannot drive a motor: from one of its sense pins no way of a few ohms or less leads to ground")
            });
        }
        self.stage.output.sense_ohms = self.sense_ohms.iter().copied().fold(0.0, f64::max).min(NO_SENSE_OHMS);
        self.ready = true;
        self.switch(ctx);
    }
}

impl Part for Tmc22xx {
    fn start(&mut self, ctx: &mut Ctx) {
        let pin = |ctx: &Ctx, name: &str| wired(ctx, name);
        self.pins = Pins {
            step: pin(ctx, "STEP"),
            dir: pin(ctx, "DIR"),
            enn: pin(ctx, "ENN"),
            ms: [pin(ctx, "MS1"), pin(ctx, "MS2")],
            uart: pin(ctx, "PDN_UART"),
            spread: pin(ctx, "SPREAD"),
            standby: pin(ctx, "STDBY"),
            vref: pin(ctx, "VREF"),
            diag: pin(ctx, "DIAG"),
            index: pin(ctx, "INDEX"),
            supply: pin(ctx, "VS"),
            io: pin(ctx, "VCC_IO"),
            sense: [pin(ctx, "BRA"), pin(ctx, "BRB")],
        };
        self.stage.start(ctx, self.pins.supply, [["OA1", "OA2"], ["OB1", "OB2"]], self.figures.volts_abs);
        if let (Some(supply), Some(io), Some(ground)) = (self.pins.supply, self.pins.io, ctx.soldered_pin("GND")) {
            ctx.require_power(supply, ground, self.figures.volts.0, self.figures.volts_abs);
            ctx.limit_volts(supply, -0.5, self.figures.volts_abs);
            ctx.require_power(io, ground, self.figures.io_volts[0], self.figures.io_volts[1]);
            ctx.limit_volts(io, -0.5, 5.5);
            // the bridges are sources of their own: what they take is worked out in `digest`
            for pin in [self.pins.diag, self.pins.index, self.pins.uart].into_iter().flatten() {
                ctx.feed(pin, io);
            }
            // "Pullup / pull-down resistors 166 kOhm", at STANDBY 100 kOhm: section 20.2
            for pin in [self.pins.dir, self.pins.enn, self.pins.ms[0], self.pins.ms[1], self.pins.spread].into_iter().flatten() {
                ctx.pull(pin, ground, 166e3);
            }
            if let Some(pin) = self.pins.standby {
                ctx.pull(pin, ground, 100e3);
            }
        }
        if let Some(pin) = self.pins.uart {
            ctx.want_edges(pin, true);
        }
        let Pins { step, dir, enn, ms, uart, spread, standby, diag, index, .. } = self.pins;
        for pin in [step, dir, enn, ms[0], ms[1], uart, spread, standby, diag, index].into_iter().flatten() {
            ctx.logic_only(pin);
        }
    }
    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        for token in [FLUSH, SLOW, BYTE, TALK, READY, TURN] {
            ctx.cancel(token);
        }
        self.registers = Registers::default();
        (self.receiver, self.answer) = (Receiver::default(), Answer::default());
        self.stage.power(ctx, on);
        self.pace = Pace::default();
        (self.count, self.stepped, self.full_step) = (0, false, 0);
        (self.ready, self.stalled) = (false, false);
        (self.step_clocks, self.last_step) = (f64::INFINITY, ctx.now());
        if !on {
            return;
        }
        let io = self.pins.io.and_then(|pin| ctx.volts(pin)).unwrap_or(3.3);
        ctx.set_io(io, 0.3 * io, 0.7 * io);
        for pin in [self.pins.step, self.pins.dir].into_iter().flatten() {
            // "0.56 VCC_IO" and "0.44 VCC_IO": figure 13.1
            ctx.set_thresholds(pin, 0.44 * io, 0.56 * io);
        }
        let supply = self.pins.supply.and_then(|pin| ctx.volts(pin)).unwrap_or(0.0);
        if let Some(pin) = wired(ctx, "5VOUT").filter(|pin| self.pins.supply.is_none_or(|supply| !ctx.joined(*pin, supply))) {
            ctx.drive(pin, supply.min(5.0), 1.5);
        }
        if let Some(pin) = wired(ctx, "VCP") {
            ctx.drive(pin, supply + 4.8, 1e3);
        }
        self.hold_reference(ctx);
        for pin in self.pins.sense.into_iter().flatten() {
            ctx.drive(pin, PROBE_VOLTS, PROBE_OHMS);
        }
        for pin in [self.pins.diag, self.pins.index].into_iter().flatten() {
            ctx.drive_logic(pin, false);
        }
        ctx.after(MS / 10, READY);
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        let pin = Some(pin);
        if pin == self.pins.step {
            if level == Level::High || level == Level::Low && self.registers.both_edges() {
                self.step(ctx);
            }
        } else if pin == self.pins.uart {
            if !self.answer.is_sending()
                && let Some(wait) = self.receiver.edge(ctx, level)
            {
                ctx.after(wait, BYTE);
            }
        } else if pin == self.pins.enn || pin == self.pins.standby {
            self.switch(ctx);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if !ctx.powered() {
            return;
        }
        match token {
            FLUSH => {
                if self.pace.due() && self.is_enabled(ctx) {
                    self.apply(ctx);
                }
            }
            SLOW => self.look_around(ctx),
            BYTE => {
                if let Some(heard) = self.receiver.byte(ctx.now()) {
                    self.hear(ctx, heard);
                }
            }
            TALK => {
                let Some(pin) = self.pins.uart else { return };
                match self.answer.next() {
                    Some((high, time)) => {
                        ctx.drive_logic(pin, high);
                        ctx.after(time, TALK);
                    }
                    None => ctx.release(pin),
                }
            }
            READY => self.begin(ctx),
            TURN if self.registers.velocity != 0 => {
                // its own steps, section 14: microsteps per second are VACTUAL * clock / 2^24
                let width = self.step_width(ctx);
                let hz = f64::from(self.registers.velocity) * self.figures.clock_hz / 16_777_216.0;
                let steps = (hz.abs() * OWN_NS as f64 * 1e-9).ceil().max(1.0);
                let forward = (hz > 0.0) != self.registers.turns_back();
                (self.step_clocks, self.last_step) = (self.figures.clock_hz / hz.abs() / f64::from(width), ctx.now());
                self.advance(ctx, if forward { width } else { -width } * steps as i32);
                ctx.after((steps * 1e9 / hz.abs()) as Ns, TURN);
            }
            _ => {}
        }
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.stage.output.settle(ctx);
    }
    fn describe(&self) -> Value {
        let mut state = self.stage.describe();
        state["current_scale"] = json!(format!("{}/32", self.scale + 1));
        state["microstep"] = json!(self.count.rem_euclid(1024));
        state["steps"] = json!(self.steps);
        state["stallguard"] = json!(self.figures.stallguard.then(|| self.stall_guard.round()));
        state["settings_received"] = json!(self.registers.writes);
        state["wrong_datagrams"] = json!(self.errors);
        state
    }
}
