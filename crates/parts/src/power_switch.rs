//! Load switches with a current limit, and voltage supervisors.
use board::{Branch, Ctx, Kind, Ns, Part, PartSpec, PinId, Severity};
use serde_json::{Value, json};

const MS: f64 = 1e6;
/// Time an enable pin may float before it is reported: firmware has to set up its pins first.
const PATIENCE: Ns = 1_000_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    On,
    /// Holds the output current at its limit by dropping voltage itself.
    Limiting,
}

struct Pins {
    input: PinId,
    output: PinId,
    ground: Option<PinId>,
    enable: Option<PinId>,
    fault: Option<PinId>,
    path: Branch,
}

/// `LoadSwitch`: a high-side FET with an enable input, as in USB power switches.
pub(crate) struct LoadSwitch {
    rds_on: f64,
    amps_max: f64,
    /// Supply from which it switches.
    volts_min: f64,
    /// Voltage that destroys its pins.
    volts_abs: f64,
    active_low: bool,
    /// Lowest voltage at the enable pin that counts as high.
    enable_volts: f64,
    discharge: Option<f64>,
    pins: Option<Pins>,
    mode: Mode,
    ohms: f64,
    discharging: bool,
    amps: f64,
    waiting: bool,
}

impl LoadSwitch {
    pub fn new(spec: &PartSpec) -> Self {
        let rds_on = spec.param_f64("rds_on", 0.1).max(0.002);
        Self {
            rds_on,
            amps_max: spec.param_f64("amps_max", f64::INFINITY),
            volts_min: spec.param_f64("volts_min", 2.7),
            volts_abs: spec.param_f64("volts_abs", spec.param_f64("volts_max", 5.5) + 0.5),
            active_low: spec.params.get("active_low").and_then(Value::as_bool).unwrap_or(false),
            enable_volts: spec.param_f64("enable_volts", 1.4),
            discharge: spec.params.get("discharge").and_then(Value::as_f64).filter(|ohms| *ohms > 0.0),
            pins: None,
            mode: Mode::Off,
            ohms: rds_on,
            discharging: false,
            amps: 0.0,
            waiting: false,
        }
    }
}

impl LoadSwitch {
    fn enable_floats(&self, ctx: &Ctx) -> bool {
        let Some(pins) = &self.pins else { return false };
        let supplied = ctx.volts(pins.input).is_some_and(|volts| volts > self.volts_min);
        supplied && pins.enable.is_none_or(|pin| ctx.volts(pin).is_none())
    }
}

impl Part for LoadSwitch {
    fn start(&mut self, ctx: &mut Ctx) {
        let (Some(input), Some(output)) = (ctx.soldered_pin("IN"), ctx.soldered_pin("OUT")) else { return };
        let path = ctx.branch(input, output);
        let [ground, enable, fault] = ["GND", "EN", "FAULT"].map(|name| ctx.soldered_pin(name));
        for pin in [Some(input), Some(output), enable, fault].into_iter().flatten() {
            ctx.limit_volts(pin, -0.3, self.volts_abs);
        }
        self.pins = Some(Pins { input, output, ground, enable, fault, path });
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn held_off_by(&self) -> Option<PinId> {
        self.pins.as_ref().filter(|_| self.mode == Mode::Off).and_then(|pins| pins.enable)
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let Some(pins) = &self.pins else { return };
        let ground = pins.ground.and_then(|pin| ctx.volts(pin));
        let supply = ctx.volts(pins.input).zip(ground).map(|(volts, ground)| volts - ground);
        let supplied = supply.filter(|volts| *volts >= self.volts_min);
        // an enable pin that floats is taken as off, and reported in `check`
        let enabled =
            pins.enable.and_then(|pin| ctx.volts(pin)).is_some_and(|volts| (volts >= self.enable_volts) != self.active_low);
        let amps = ctx.branch_amps(pins.path);
        let mode = match (supplied, self.mode) {
            (Some(_), _) if !enabled => Mode::Off,
            (None, _) => Mode::Off,
            (Some(_), Mode::Off) => Mode::On,
            (Some(_), Mode::On) if amps > self.amps_max => Mode::Limiting,
            (Some(volts), Mode::Limiting) => {
                let load = ctx.volts(pins.output).unwrap_or(0.0).max(0.0) / amps.max(1e-6);
                if volts / (load + self.rds_on) < self.amps_max * 0.95 { Mode::On } else { Mode::Limiting }
            }
            (Some(_), mode) => mode,
        };
        let ohms = match (mode, supply) {
            (Mode::Limiting, Some(volts)) => {
                let load = ctx.volts(pins.output).unwrap_or(0.0).max(0.0) / amps.max(1e-6);
                (volts / self.amps_max - load).max(self.rds_on)
            }
            _ => self.rds_on,
        };
        if mode != self.mode || (ohms - self.ohms).abs() > self.ohms * 0.01 {
            if mode == Mode::Off {
                ctx.open_branch(pins.path);
            } else {
                ctx.close_branch(pins.path, ohms, 0.0);
            }
            if let Some(fault) = pins.fault {
                match mode {
                    Mode::Limiting => ctx.drive(fault, 0.0, 50.0), // open drain
                    _ => ctx.release(fault),
                }
            }
        }
        (self.mode, self.ohms) = (mode, ohms);
        let discharging = mode == Mode::Off && supplied.is_some() && self.discharge.is_some();
        if discharging != self.discharging {
            self.discharging = discharging;
            match self.discharge {
                Some(ohms) if discharging => ctx.drive(pins.output, 0.0, ohms),
                _ => ctx.release(pins.output),
            }
        }
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some(pins) = &self.pins else { return };
        self.amps = ctx.branch_amps(pins.path);
        let (name, net) = (ctx.reference(), ctx.net_name(pins.output));
        if self.mode == Mode::Limiting {
            let (limit, volts) = (self.amps_max, ctx.volts(pins.output).unwrap_or(0.0));
            let cause = ctx.where_current_goes(pins.output);
            ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
                format!("{net} is shorted or overloaded: {name} is in current limit ({limit:.2} A) and only reaches {volts:.2} V{cause}")
            });
        }
        if self.enable_floats(ctx) && !std::mem::replace(&mut self.waiting, true) {
            ctx.after(PATIENCE, 0);
        }
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        self.waiting = false;
        if self.enable_floats(ctx) {
            let name = ctx.reference();
            ctx.report(Severity::Warning, Kind::Level, &[&name], || {
                format!("the enable pin of {name} floats, so nothing decides whether it is on. It is taken as off here")
            });
        }
    }
    fn describe(&self) -> Value {
        json!({
            "mode": format!("{:?}", self.mode).to_lowercase(), "amps": (self.amps * 1e4).round() / 1e4,
            "leaves_out": "soft start, delay of the fault output, thermal shutdown, reverse current blocking",
        })
    }
}

/// `Supervisor`: holds RESET until the supply has been good for a while.
pub(crate) struct Supervisor {
    /// Falling threshold and what is added to it for a rising supply.
    volts: f64,
    hysteresis: f64,
    delay: Ns,
    active_high: bool,
    open_drain: bool,
    /// Voltage that destroys its supply pin.
    volts_abs: f64,
    pins: Option<[PinId; 3]>,
    manual: Option<PinId>,
    /// The supply is good and the delay is running.
    counting: bool,
    asserted: bool,
    /// What the output drives.
    driven: Option<f64>,
    supply: Option<f64>,
}

const RELEASE: u32 = 0;
/// Below this the output says nothing. MAX809 and APX803S datasheets: valid down to 1 V; TPS3840, VPOR: 0.95 V.
const VALID_FROM: f64 = 1.0;

impl Supervisor {
    pub fn new(spec: &PartSpec) -> Self {
        let flag = |key: &str| spec.params.get(key).and_then(Value::as_bool).unwrap_or(false);
        let volts = spec.param_f64("volts", 2.93);
        Self {
            volts,
            hysteresis: spec.param_f64("hysteresis", volts * 0.005),
            delay: (spec.param_f64("delay_ms", 200.0).max(0.0) * MS) as Ns,
            active_high: flag("active_high"),
            open_drain: flag("open_drain"),
            volts_abs: spec.param_f64("volts_abs", spec.param_f64("volts_max", 5.5) + 0.5),
            pins: None,
            manual: None,
            counting: false,
            asserted: true,
            driven: None,
            supply: None,
        }
    }
    fn output(&mut self, ctx: &mut Ctx) {
        let Some([.., reset]) = self.pins else { return };
        let supply = self.supply.unwrap_or(0.0);
        let wanted = match self.asserted == self.active_high {
            _ if supply < VALID_FROM => None,
            true if self.open_drain => None,
            true => Some(supply),
            false => Some(0.0),
        };
        let moved = match (wanted, self.driven) {
            (Some(new), Some(old)) => (new - old).abs() > 0.01,
            (new, old) => new.is_some() != old.is_some(),
        };
        if moved {
            self.driven = wanted;
            match wanted {
                Some(volts) => ctx.drive(reset, volts, 100.0),
                None => ctx.release(reset),
            }
        }
    }
}

impl Part for Supervisor {
    fn start(&mut self, ctx: &mut Ctx) {
        let (Some(supply), Some(ground), Some(reset)) =
            (ctx.soldered_pin("VDD"), ctx.soldered_pin("GND"), ctx.soldered_pin("RESET"))
        else {
            return;
        };
        ctx.limit_volts(supply, -0.3, self.volts_abs);
        self.pins = Some([supply, ground, reset]);
        self.manual = ctx.soldered_pin("MR");
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let Some([supply, ground, _]) = self.pins else { return };
        self.supply = ctx.volts(supply).zip(ctx.volts(ground)).map(|(volts, ground)| volts - ground);
        let good_from = if self.asserted && !self.counting { self.volts + self.hysteresis } else { self.volts };
        // the manual reset has a pull-up inside, and is low up to 600 mV (TPS3840 datasheet 6.5)
        let pressed = self.manual.and_then(|pin| ctx.volts(pin)).is_some_and(|volts| volts < 0.6);
        let good = !pressed && self.supply.is_some_and(|volts| volts >= good_from);
        if !good {
            if self.counting {
                ctx.cancel(RELEASE);
            }
            (self.counting, self.asserted) = (false, true);
        } else if self.asserted && !self.counting {
            self.counting = true;
            ctx.after(self.delay, RELEASE);
        }
        self.output(ctx);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        if self.counting {
            (self.counting, self.asserted) = (false, false);
            self.output(ctx);
        }
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some([supply, _, reset]) = self.pins else { return };
        let Some(volts) = self.supply.filter(|volts| *volts > VALID_FROM && *volts < self.volts + self.hysteresis) else {
            return;
        };
        if self.asserted && !self.counting {
            let (name, limit) = (ctx.reference(), self.volts + self.hysteresis);
            let (supply, reset) = (ctx.net_name(supply), ctx.net_name(reset));
            ctx.report(Severity::Warning, Kind::Silent, &[&name, &supply], || {
                format!("{name} holds {reset} in reset: {supply} is at {volts:.2} V and it waits for {limit:.2} V")
            });
        }
    }
    fn describe(&self) -> Value {
        json!({
            "reset": self.asserted, "supply": self.supply, "threshold": self.volts,
            "leaves_out": "tolerance of threshold and delay, reaction to short glitches",
        })
    }
}
