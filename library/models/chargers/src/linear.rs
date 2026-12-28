//! `LinearCharger`: a small charger for one lithium cell between its supply and the cell, as the TP4056 and MCP73831.
//! One resistor sets the current. Whatever else hangs on the cell takes its share of it.
use super::cycle::{Cycle, Phase, Settings};
use board::{Ctx, Figures, Kind, Level, Part, PartSpec, PinId, Severity};
use kit::electrical::{Consumer, MS, OpenDrain, PATIENCE, probe, rounded, wired};
use kit::passive::join_pads;
use serde_json::{Map, Value, json};

// Timer tokens; the charge cycle has its own from `CYCLE` on.
const READ: u32 = 0;
const LOOK: u32 = 1;
const CYCLE: u32 = 8;

/// A resistor below this is a short: no data sheet allows a tenth of what it would set.
const SHORT_OHMS: f64 = 100.0;

struct Sheet {
    lockout: f64,
    lockout_hysteresis: f64,
    /// The supply must be this far above the cell to start, and this far to go on.
    detect: f64,
    detect_stop: f64,
    input_max: f64,
    volts: f64,
    fast_from: f64,
    /// Charge current times the resistor at `PROG`.
    charge_factor: f64,
    /// A resistor from here on switches it off, as an open pin does. Infinite if the data sheet names none.
    program_off: f64,
    /// Highest current that it is made for.
    amps_max: f64,
    /// Shares of the charge current: into an empty cell, and at which a cell counts as full.
    precharge_share: f64,
    done_share: f64,
    recharge_drop: f64,
    /// The transistor between supply and cell.
    ohms: f64,
    supply_amps: f64,
    /// Share of the supply at `TEMP` between which it charges, `[0, 0]` without such a pin.
    temperature: [f64; 2],
    /// One status output that goes high for a full cell instead of two that only pull down.
    three_state: bool,
}

struct Pins {
    input: PinId,
    battery: PinId,
    ground: PinId,
    program: Option<PinId>,
    enable: Option<PinId>,
    sense: Option<PinId>,
    status: Option<PinId>,
}

pub(super) struct LinearCharger {
    params: Map<String, Value>,
    sheet: Sheet,
    pins: Option<Pins>,
    cycle: Option<Cycle>,
    charging: OpenDrain,
    done: OpenDrain,
    supply: Consumer,
    /// The supply is good. `None` until the resistor has been read, then what it sets.
    good: bool,
    resistor: Option<f64>,
    shown: Option<Option<bool>>,
    amps: f64,
}

impl LinearCharger {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::new(&spec.params);
        let number = |key| figures.number(key);
        let sheet = Sheet {
            lockout: number("vin_min"),
            lockout_hysteresis: number("lockout_hysteresis"),
            detect: number("detect_volts"),
            detect_stop: number("detect_stop"),
            input_max: number("input_max"),
            volts: number("volts"),
            fast_from: number("fast_from"),
            charge_factor: number("charge_factor"),
            program_off: figures.value("program_off").and_then(Value::as_f64).unwrap_or(f64::INFINITY),
            amps_max: number("amps_max"),
            precharge_share: number("precharge_share"),
            done_share: number("done_share"),
            recharge_drop: number("recharge_drop"),
            ohms: number("switch_ohms").max(1e-3),
            supply_amps: number("supply_amps"),
            temperature: figures.range("temperature_share"),
            three_state: figures.value("three_state").and_then(Value::as_bool) == Some(true),
        };
        Self {
            params: spec.params.clone(),
            sheet,
            pins: None,
            cycle: None,
            charging: OpenDrain::default(),
            done: OpenDrain::default(),
            supply: Consumer::default(),
            good: false,
            resistor: None,
            shown: None,
            amps: 0.0,
        }
    }

    fn volts(ctx: &Ctx, pins: &Pins) -> [f64; 2] {
        let ground = ctx.volts(pins.ground).unwrap_or(0.0);
        [pins.input, pins.battery].map(|pin| ctx.volts(pin).map_or(0.0, |volts| volts - ground))
    }

    fn watch_input(&mut self, ctx: &mut Ctx, pins: &Pins) {
        let [input, battery] = Self::volts(ctx, pins);
        let sheet = &self.sheet;
        let good = if self.good {
            input > sheet.lockout - sheet.lockout_hysteresis && input > battery + sheet.detect_stop
        } else {
            input > sheet.lockout && input > battery + sheet.detect
        };
        if good == self.good {
            return;
        }
        self.good = good;
        self.resistor = None;
        ctx.cancel(READ);
        if good {
            probe::start(ctx, pins.program);
            ctx.after(MS, READ);
        } else if let Some(pin) = pins.program {
            ctx.release(pin);
        }
    }

    fn is_allowed(&self, ctx: &Ctx, pins: &Pins) -> bool {
        let enabled = pins.enable.is_none_or(|pin| ctx.level(pin) == Level::High);
        self.good && enabled && self.resistor.is_some_and(|ohms| ohms < self.sheet.program_off && ohms > SHORT_OHMS)
    }
    /// The cell is too hot or too cold. A sense pin at ground switches the question off.
    fn is_paused(&self, ctx: &Ctx, pins: &Pins) -> bool {
        let [low, high] = self.sheet.temperature;
        let Some(sense) = pins.sense.filter(|_| high > 0.0) else { return false };
        let [input, _] = Self::volts(ctx, pins);
        let share = ctx.volts(sense).unwrap_or(input) / input.max(0.1);
        share > 0.02 && !(low..=high).contains(&share)
    }

    fn show(&mut self, ctx: &mut Ctx, pins: &Pins, runs: bool) {
        let phase = self.cycle.as_ref().map_or(Phase::Off, |cycle| cycle.phase);
        let charging = runs && matches!(phase, Phase::Precharge | Phase::Charging);
        let done = runs && matches!(phase, Phase::Done | Phase::Absent);
        if !self.sheet.three_state {
            self.charging.set(ctx, charging);
            self.done.set(ctx, done);
            return;
        }
        // table 5-1 of the MCP73831: low while it charges, high when the cell is full, open without a cell or a supply
        let wanted = if charging { Some(false) } else { (runs && phase == Phase::Done).then_some(true) };
        if let Some(pin) = pins.status.filter(|_| self.shown != Some(wanted)) {
            self.shown = Some(wanted);
            let [input, _] = Self::volts(ctx, pins);
            match wanted {
                Some(true) => ctx.drive(pin, input, 50.0),
                Some(false) => ctx.drive(pin, 0.0, 50.0),
                None => ctx.release(pin),
            }
        }
    }
}

impl Part for LinearCharger {
    fn start(&mut self, ctx: &mut Ctx) {
        let ends = ["VCC", "BAT", "GND"].map(|name| join_pads(ctx, name));
        let [Some(input), Some(battery), Some(ground)] = ends else { return };
        let [program, enable, sense, status] = ["PROG", "CE", "TEMP", "CHRG"].map(|name| wired(ctx, name));
        if !self.sheet.three_state {
            self.charging = OpenDrain::new(ctx, "CHRG");
            self.done = OpenDrain::new(ctx, "STDBY");
        }
        ctx.limit_volts(input, -0.3, self.sheet.input_max);
        ctx.limit_volts(battery, -0.3, Figures::new(&self.params).number("battery_max"));
        ctx.limit_amps(input, f64::INFINITY);
        if let Some(pin) = enable {
            ctx.set_thresholds(pin, 0.8, 2.0); // "can be driven by TTL or CMOS logic level"
        }
        self.supply = Consumer::new(Some(input));
        let settings = Settings {
            volts: self.sheet.volts,
            fast_from: self.sheet.fast_from,
            fast_amps: 0.0,
            precharge_amps: 0.0,
            done_amps: 0.0,
            recharge_drop: self.sheet.recharge_drop,
            precharge_seconds: f64::INFINITY,
            charge_seconds: f64::INFINITY,
        };
        self.cycle = Some(Cycle::new(ctx, battery, settings, CYCLE));
        self.pins = Some(Pins { input, battery, ground, program, enable, sense, status });
        ctx.after(PATIENCE, LOOK);
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let Some(pins) = self.pins.take() else { return };
        self.watch_input(ctx, &pins);
        let runs = self.is_allowed(ctx, &pins);
        let paused = self.is_paused(ctx, &pins);
        let [input, battery] = Self::volts(ctx, &pins);
        // what gets through the transistor when the supply is hardly higher than the cell
        let allowed = ((input - battery) / self.sheet.ohms).max(0.0);
        if let Some(cycle) = &mut self.cycle {
            cycle.settle(ctx, runs, paused, allowed);
            self.amps = cycle.amps(ctx).max(0.0);
        }
        self.supply.set(ctx, if self.good { self.amps + self.sheet.supply_amps } else { 0.0 });
        self.show(ctx, &pins, runs);
        self.pins = Some(pins);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        match token {
            READ => {
                let Some(pins) = &self.pins else { return };
                let ohms = probe::read(ctx, pins.program);
                if let Some(pin) = pins.program {
                    ctx.release(pin);
                }
                let amps = (self.sheet.charge_factor / ohms).min(self.sheet.amps_max * 1.2);
                self.resistor = Some(ohms);
                if let Some(cycle) = &mut self.cycle {
                    cycle.settings.fast_amps = amps;
                    cycle.settings.precharge_amps = amps * self.sheet.precharge_share;
                    cycle.settings.done_amps = amps * self.sheet.done_share;
                }
            }
            LOOK => self.explain(ctx),
            token => {
                if let Some(cycle) = &mut self.cycle {
                    cycle.on_timer(ctx, token);
                }
            }
        }
        self.settle(ctx);
    }
    fn describe(&self) -> Value {
        let phase = match self.cycle.as_ref().map(|cycle| cycle.phase) {
            _ if !self.good => "no supply",
            Some(Phase::Precharge) => "precharge",
            Some(Phase::Charging) => "charging",
            Some(Phase::Done) => "full",
            Some(Phase::Absent) => "no cell",
            Some(Phase::Fault) => "fault",
            Some(Phase::Off) | None => "off",
        };
        let set = self.cycle.as_ref().map_or(0.0, |cycle| cycle.settings.fast_amps);
        json!({ "state": phase, "charge_amps": rounded(self.amps), "set_amps": rounded(set) })
    }
}

impl LinearCharger {
    /// Once the board has settled: why it does not charge, and status outputs that show nothing.
    fn explain(&self, ctx: &mut Ctx) {
        let Some(pins) = self.pins.as_ref().filter(|_| self.good) else {
            ctx.after(PATIENCE, LOOK);
            return;
        };
        let name = ctx.reference();
        let ohms = self.resistor.unwrap_or(f64::INFINITY);
        let label = pins.program.map_or_else(|| format!("{name} pin PROG"), |pin| ctx.pin_label(pin));
        let amps = self.sheet.charge_factor / ohms.max(1.0);
        if ohms >= self.sheet.program_off || ohms < SHORT_OHMS {
            let fault = match ohms {
                ohms if ohms < SHORT_OHMS => "is shorted to ground",
                f64::INFINITY => "has no resistor to ground",
                _ => "has so much resistance to ground that it counts as open",
            };
            ctx.report(Severity::Error, Kind::Power, &[&name, "PROG"], || {
                format!("{label} {fault}: {name} never charges the battery")
            });
        } else if amps > self.sheet.amps_max * 1.05 {
            let most = self.sheet.amps_max;
            ctx.report(Severity::Warning, Kind::Power, &[&name, "PROG"], || {
                format!("{label} has {ohms:.0} Ohm, which asks for {amps:.2} A, but {name} is made for {most} A at most")
            });
        }
        if let Some(pin) = pins.enable.filter(|pin| ctx.level(*pin) == Level::Floating) {
            let label = ctx.pin_label(pin);
            ctx.report(Severity::Warning, Kind::Level, &[&name], || {
                format!("{label} floats: {name} may or may not charge. Tie it to the supply")
            });
        }
        if self.is_paused(ctx, pins) {
            ctx.report(Severity::Warning, Kind::Power, &[&name], || {
                format!("{name} does not charge: its TEMP pin says that the battery is too hot or too cold. GND there switches that off")
            });
        }
        self.charging.check(ctx);
        self.done.check(ctx);
    }
}
