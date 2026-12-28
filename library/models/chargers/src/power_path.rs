//! `PowerPathCharger`: a linear lithium charger that feeds the board from its input first and the cell with the rest, as
//! the `BQ2407x` family does. Sections and symbols are those of the BQ24075 data sheet, SLUS810N.
use super::cycle::{self, Cycle, Phase, Settings};
use board::{Branch, Ctx, Figures, Kind, Ns, Part, PartSpec, PinId, Severity};
use kit::electrical::{Consumer, MS, OpenDrain, PATIENCE, probe, rounded, wired};
use kit::passive::join_pads;
use serde_json::{Value, json};

// Timer tokens; the charge cycle has its own from `CYCLE` on.
const POWER_GOOD: u32 = 0;
const RETRY: u32 = 1;
const FLASH: u32 = 2;
const LOOK: u32 = 3;
const CYCLE: u32 = 8;

/// tDGL(PGOOD).
const POWER_GOOD_NS: Ns = 1_200_000;
/// tREC(SC2), the pause after the battery switch opened because of a short.
const RETRY_NS: Ns = 60 * MS;
/// The status output flashes at about 2 Hz after a fault, 9.3.5.6.
const FLASH_NS: Ns = 250 * MS;
/// Internal pull-downs of CE, EN1, EN2 and TD, and the pull-up of SYSOFF to the battery (table 7-1).
const PULL_DOWN: f64 = 285e3;
const SYSOFF_PULL_UP: f64 = 5e6;
/// Logic levels are 0.4 V and 1.4 V.
const LOGIC_VOLTS: f64 = 0.9;
/// ISC and VSC in 8.5: less than 0.52 V at 1.3 mA is a short at ISET or ILIM.
const SHORT_OHMS: f64 = 400.0;
/// The current out of ISET is this share of the charge current, 9.3.5.1.
const ISET_SHARE: f64 = 1.0 / 400.0;
/// VO(SC2) over the battery switch counts as a short.
const SHORT_VOLTS: f64 = 0.25;
/// INTC, VHOT, VCOLD and their hysteresis.
const TS_AMPS: f64 = 75e-6;
const TS_HOT: [f64; 2] = [0.3, 0.33];
const TS_COLD: [f64; 2] = [2.1, 1.8];

/// More breakdowns than plugging in a cable explains.
const COLLAPSES_MAX: u32 = 5;

/// Figures of the data sheet that differ from chip to chip.
#[derive(Debug, Clone, Copy)]
struct Sheet {
    lockout: f64,
    lockout_hysteresis: f64,
    detect: f64,
    over_volts: f64,
    over_hysteresis: f64,
    input_max: f64,
    /// Regulated output, or how far it follows above the battery and its lowest value.
    out_volts: f64,
    out_above_cell: f64,
    out_min: f64,
    /// Output voltage below which the charge current gives way, or how far below the regulated output that is.
    dppm_volts: f64,
    dppm_below: f64,
    input_dpm: f64,
    drop_ohms: f64,
    switch_ohms: f64,
    usb_amps: [f64; 2],
    /// Input limit times the resistor at `ILIM`, from 500 mA on and below.
    limit_factor: f64,
    limit_factor_low: f64,
    charge_factor: f64,
    precharge_factor: f64,
    done_share: [f64; 2],
    done_amps_per_ohm: [f64; 2],
    supply_amps: f64,
    timer_seconds: [f64; 2],
    timer_factor: f64,
}

impl Sheet {
    fn read(spec: &PartSpec) -> (Self, f64, f64, f64) {
        let figures = Figures::new(&spec.params);
        let number = |key| figures.number(key);
        let sheet = Self {
            lockout: number("vin_min"),
            lockout_hysteresis: number("lockout_hysteresis"),
            detect: number("detect_volts"),
            over_volts: number("vin_max"),
            over_hysteresis: number("over_hysteresis"),
            input_max: number("input_max"),
            out_volts: number("out_volts"),
            out_above_cell: number("out_above_cell"),
            out_min: number("out_min"),
            dppm_volts: number("dppm_volts"),
            dppm_below: number("dppm_below"),
            input_dpm: number("input_dpm_volts"),
            drop_ohms: number("input_ohms").max(1e-3),
            switch_ohms: number("switch_ohms").max(1e-3),
            usb_amps: figures.range("usb_amps"),
            limit_factor: number("limit_factor"),
            limit_factor_low: number("limit_factor_low"),
            charge_factor: number("charge_factor"),
            precharge_factor: number("precharge_factor"),
            done_share: figures.range("done_share"),
            done_amps_per_ohm: figures.range("done_factor"),
            supply_amps: number("supply_amps"),
            timer_seconds: figures.range("timer_seconds"),
            timer_factor: number("timer_factor"),
        };
        (sheet, number("volts"), number("fast_from"), number("recharge_drop"))
    }
}

struct Pins {
    input: PinId,
    out: PinId,
    battery: PinId,
    ground: PinId,
    sense: Option<PinId>,
    set_charge: Option<PinId>,
    set_limit: Option<PinId>,
    set_done: Option<PinId>,
    timer: Option<PinId>,
    disable: Option<PinId>,
    en1: Option<PinId>,
    en2: Option<PinId>,
    system_off: Option<PinId>,
    no_termination: Option<PinId>,
    /// Battery to output.
    switch: Branch,
}

/// State of the input supply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Input {
    /// Missing, too low or too high.
    Bad,
    /// Good, but the deglitch time has not passed.
    Checking,
    Good,
}

/// Who feeds the output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Path {
    /// The input is off: the battery does.
    Battery,
    /// The input holds the output at its voltage.
    Regulated,
    /// The input gives all it may; the output sinks until that is enough.
    Limited,
    /// The output has sunk to VDPPM, and the charge current gives way.
    Sharing,
    /// Not even that is enough: input and battery together.
    Supplement,
    /// Something else on the board holds the output higher. The input switch does not take current back.
    Backfed,
}

/// What the resistors at the pins set, read once the input is good.
#[derive(Debug, Clone, Copy)]
struct Resistors {
    charge: f64,
    limit: f64,
}

pub(crate) struct PowerPathCharger {
    sheet: Sheet,
    cell_volts: f64,
    fast_from: f64,
    recharge_drop: f64,
    pins: Option<Pins>,
    cycle: Option<Cycle>,
    power_good: OpenDrain,
    charging: OpenDrain,
    input: Input,
    path: Path,
    resistors: Resistors,
    /// The input current is held back so that a weak supply does not collapse (VIN-DPM); the current it can give.
    holding_input: Option<f64>,
    /// It cannot even reach the threshold without load.
    starved: bool,
    /// Times the input broke down under the current this chip took.
    collapses: u32,
    /// What the output is driven to while it is held at a voltage.
    held: Option<f64>,
    supply: Consumer,
    switch_closed: bool,
    /// The battery switch opened because of a short, until the next retry.
    tripped: bool,
    too_hot_or_cold: bool,
    /// The current out of TS finds no way to ground, and the pin is as high as the input was then.
    sense_clamped: Option<f64>,
    flash: bool,
    limit: f64,
    input_amps: f64,
    /// What board and cell would take if the input gave all.
    wanted_amps: f64,
    charge_amps: f64,
}

fn high(ctx: &Ctx, pin: Option<PinId>) -> bool {
    pin.and_then(|pin| ctx.volts(pin)).is_some_and(|volts| volts > LOGIC_VOLTS)
}

impl PowerPathCharger {
    pub fn new(spec: &PartSpec) -> Self {
        let (sheet, cell_volts, fast_from, recharge_drop) = Sheet::read(spec);
        Self {
            sheet,
            cell_volts,
            fast_from,
            recharge_drop,
            pins: None,
            cycle: None,
            power_good: OpenDrain::default(),
            charging: OpenDrain::default(),
            input: Input::Bad,
            path: Path::Battery,
            resistors: Resistors { charge: f64::INFINITY, limit: f64::INFINITY },
            holding_input: None,
            starved: false,
            collapses: 0,
            held: None,
            supply: Consumer::default(),
            switch_closed: false,
            tripped: false,
            too_hot_or_cold: false,
            sense_clamped: None,
            flash: false,
            limit: 0.0,
            input_amps: 0.0,
            wanted_amps: 0.0,
            charge_amps: 0.0,
        }
    }

    /// Voltages at IN and BAT against ground.
    fn supplies(ctx: &Ctx, pins: &Pins) -> (f64, f64) {
        let ground = ctx.volts(pins.ground).unwrap_or(0.0);
        let volts = |pin| ctx.volts(pin).map_or(0.0, |volts| volts - ground);
        (volts(pins.input), volts(pins.battery))
    }

    fn watch_input(&mut self, ctx: &mut Ctx, pins: &Pins) {
        let (input, battery) = Self::supplies(ctx, pins);
        let (sheet, on) = (&self.sheet, self.input != Input::Bad);
        let least = if on { sheet.lockout - sheet.lockout_hysteresis } else { sheet.lockout };
        // the hysteresis of the comparator against the battery is 20 mV
        let above = if on { sheet.detect - 0.02 } else { sheet.detect };
        let most = if on { sheet.over_volts } else { sheet.over_volts - sheet.over_hysteresis };
        let good = ctx.is_soldered(pins.ground) && input > least && input > battery + above && input < most;
        // in the USB modes the current gives way before the input collapses, and `hold_input` has not had its turn yet
        let drawing = self.input == Input::Good && self.input_amps > 1e-3;
        let dragged = drawing && !high(ctx, pins.en2) && self.holding_input.is_none() && !self.starved;
        if good == on || (!good && dragged) {
            return;
        }
        if good {
            self.input = Input::Checking;
            for pin in [pins.set_charge, pins.set_limit, pins.set_done, pins.timer] {
                probe::start(ctx, pin);
            }
            if let Some(pin) = pins.sense {
                ctx.inject(pin, TS_AMPS);
            }
            ctx.after(POWER_GOOD_NS, POWER_GOOD);
            return;
        }
        if drawing && input < battery + above {
            self.collapses = self.collapses.saturating_add(1);
        }
        ctx.cancel(POWER_GOOD);
        self.input = Input::Bad;
        (self.holding_input, self.starved) = (None, false);
        for pin in [pins.set_charge, pins.set_limit, pins.set_done, pins.timer, pins.sense].into_iter().flatten() {
            ctx.release(pin);
        }
    }

    /// The resistors around the chip have a voltage now: work out what they mean (9.3.4.1, 9.3.5).
    fn read_resistors(&mut self, ctx: &mut Ctx, pins: &Pins) {
        let read = |pin: Option<PinId>| probe::read(ctx, pin);
        let (charge, limit, done, timer) = (read(pins.set_charge), read(pins.set_limit), read(pins.set_done), read(pins.timer));
        self.resistors = Resistors { charge, limit };
        for pin in [pins.set_charge, pins.set_limit, pins.set_done, pins.timer].into_iter().flatten() {
            ctx.release(pin);
        }
        let sheet = &self.sheet;
        let slow = !high(ctx, pins.en1) && !high(ctx, pins.en2);
        let endless = high(ctx, pins.no_termination);
        let fast_amps = sheet.charge_factor / charge;
        let done_amps = match pins.set_done {
            Some(_) if done.is_finite() => sheet.done_amps_per_ohm[usize::from(!slow)] * done / charge,
            _ => sheet.done_share[usize::from(!slow)] * fast_amps,
        };
        // TMR to ground switches the timers off; 1k is far below the smallest resistor for it
        let [precharge_seconds, charge_seconds] = match timer {
            _ if endless => [f64::INFINITY; 2],
            ohms if ohms < 1e3 => [f64::INFINITY; 2],
            ohms if ohms.is_finite() => [1.0, 10.0].map(|n| n * sheet.timer_factor * ohms / 1e3),
            _ => sheet.timer_seconds,
        };
        if let Some(cycle) = &mut self.cycle {
            cycle.settings = Settings {
                volts: self.cell_volts,
                fast_from: self.fast_from,
                fast_amps,
                precharge_amps: sheet.precharge_factor / charge,
                done_amps: if endless { 0.0 } else { done_amps },
                recharge_drop: self.recharge_drop,
                precharge_seconds,
                charge_seconds,
            };
        }
    }
    fn resistors_fine(&self) -> bool {
        let fine = |ohms: f64| ohms.is_finite() && ohms > SHORT_OHMS;
        fine(self.resistors.charge) && fine(self.resistors.limit)
    }

    /// `IINmax` for the state of EN1 and EN2, table 7-2. `None` in standby.
    fn input_limit(&self, ctx: &Ctx, pins: &Pins) -> Option<f64> {
        match (high(ctx, pins.en2), high(ctx, pins.en1)) {
            (false, false) => Some(self.sheet.usb_amps[0]),
            (false, true) => Some(self.sheet.usb_amps[1]),
            // an open pin sets no current at all
            (true, false) => {
                let [amps, low] =
                    [self.sheet.limit_factor, self.sheet.limit_factor_low].map(|factor| factor / self.resistors.limit);
                Some(if amps < 0.5 && low > 0.0 { low } else { amps })
            }
            (true, true) => None,
        }
    }

    /// VIN-DPM, 9.3.4.1.1: in the USB modes the chip takes only as much as keeps IN at its threshold. Returns the
    /// current it may take. While that is less than the limit, IN is held at the threshold, and what flows in is what
    /// the supply can give.
    fn hold_input(&mut self, ctx: &mut Ctx, pins: &Pins, limit: f64) -> f64 {
        if high(ctx, pins.en2) {
            if self.holding_input.take().is_some() {
                ctx.release(pins.input);
                self.supply.forget();
            }
            return limit;
        }
        let wanted = self.wanted_amps;
        if self.holding_input.is_some() {
            let amps = -ctx.amps(pins.input);
            if amps > limit || amps > wanted * 1.02 + 0.002 {
                self.holding_input = None;
                ctx.release(pins.input);
                self.supply.forget();
                return limit;
            }
            if amps < 0.0 {
                // the supply does not even get to the threshold by itself: take nothing
                self.holding_input = None;
                self.starved = true;
                ctx.release(pins.input);
                self.supply.forget();
                return 0.0;
            }
            self.holding_input = Some(amps);
            return amps.min(limit);
        }
        let input = ctx.volts(pins.input).unwrap_or(0.0);
        self.starved &= input < self.sheet.input_dpm + 1e-3;
        if self.starved {
            return 0.0;
        }
        if input >= self.sheet.input_dpm - 1e-3 || wanted <= 1e-3 {
            return limit;
        }
        self.supply.set(ctx, 0.0);
        ctx.drive(pins.input, self.sheet.input_dpm, 1e-3);
        self.holding_input = Some(0.0);
        0.0
    }

    /// Finds out who feeds the output, and returns what is left for the cell.
    fn feed(&mut self, ctx: &mut Ctx, pins: &Pins, limit: Option<f64>) -> f64 {
        let system_off = high(ctx, pins.system_off);
        let Some(limit) = limit.filter(|_| self.input == Input::Good) else {
            if self.path != Path::Battery {
                self.path = Path::Battery;
                self.held = None;
                ctx.release(pins.out);
            }
            (self.input_amps, self.wanted_amps) = (0.0, 0.0);
            self.use_battery(ctx, pins, !system_off);
            return 0.0;
        };
        let (input, battery) = Self::supplies(ctx, pins);
        let sheet = &self.sheet;
        let regulated =
            if sheet.out_above_cell > 0.0 { (battery + sheet.out_above_cell).max(sheet.out_min) } else { sheet.out_volts };
        let sharing = if sheet.dppm_below > 0.0 { regulated - sheet.dppm_below } else { sheet.dppm_volts };
        // a current into a net without any load: there is no telling how far it would rise
        let unloaded = if matches!(self.path, Path::Limited | Path::Supplement) { f64::INFINITY } else { 0.0 };
        let out = ctx.volts(pins.out).unwrap_or(unloaded);
        // what the output pin pushes into the board
        let pushed = if matches!(self.path, Path::Battery | Path::Backfed) { 0.0 } else { ctx.amps(pins.out) };
        let board = pushed.max(0.0);
        let demand = self.cycle.as_ref().map_or(0.0, |cycle| cycle.demand(ctx));
        let charge = self.cycle.as_ref().map_or(0.0, |cycle| cycle.amps(ctx));
        let helped = if self.switch_closed { ctx.branch_amps(pins.switch) } else { 0.0 };
        self.path = match self.path {
            Path::Battery => Path::Regulated,
            Path::Regulated | Path::Sharing if pushed < -1e-3 => Path::Backfed,
            Path::Backfed if out < self.held_at(regulated, input, charge) => Path::Regulated,
            Path::Regulated if board + demand > limit * 1.001 => Path::Limited,
            // the cell alone could take it all
            Path::Limited if demand >= limit || out < self.held_at(sharing, input, limit) => Path::Sharing,
            Path::Limited if out >= self.held_at(regulated, input, limit) => Path::Regulated,
            Path::Sharing if board > limit * 1.001 => Path::Supplement,
            Path::Sharing if board + demand < limit * 0.995 => Path::Limited,
            // the load got smaller: the cell would be charged through the switch, or the output is back up without one
            Path::Supplement if helped < -1e-4 || out >= self.held_at(sharing, input, limit) => Path::Sharing,
            path => path,
        };
        let through = match self.path {
            Path::Regulated | Path::Backfed => board + charge,
            _ => limit,
        };
        self.input_amps = through;
        // in every other state board and cell would take more than there is
        self.wanted_amps = if self.path == Path::Regulated { board + demand } else { f64::INFINITY };
        self.use_battery(ctx, pins, self.path == Path::Supplement && !system_off && battery > 1.0);
        if !matches!(self.path, Path::Regulated | Path::Sharing) {
            self.held = None;
        }
        match self.path {
            Path::Battery | Path::Regulated => {
                self.hold_output(ctx, pins, self.held_at(regulated, input, through));
                (limit - board).max(0.0)
            }
            Path::Backfed => {
                ctx.release(pins.out);
                limit
            }
            Path::Limited => {
                ctx.inject(pins.out, limit - demand);
                demand
            }
            Path::Sharing => {
                self.hold_output(ctx, pins, self.held_at(sharing, input, limit));
                (limit - board).max(0.0)
            }
            Path::Supplement => {
                ctx.inject(pins.out, limit);
                0.0
            }
        }
    }
    /// Follows the input only in steps that matter: the output pulls on the input in turn, and the two would go on
    /// correcting each other's last digits.
    fn hold_output(&mut self, ctx: &mut Ctx, pins: &Pins, volts: f64) {
        if self.held.is_none_or(|held| (held - volts).abs() > 2e-5) {
            self.held = Some(volts);
            ctx.drive(pins.out, volts, 0.001);
        }
    }
    /// The output voltage that the input switch can hold at this current.
    fn held_at(&self, wanted: f64, input: f64, amps: f64) -> f64 {
        wanted.min(input - amps * self.sheet.drop_ohms).max(0.0)
    }

    fn use_battery(&mut self, ctx: &mut Ctx, pins: &Pins, on: bool) {
        let amps = ctx.branch_amps(pins.switch);
        if self.switch_closed && amps * self.sheet.switch_ohms > SHORT_VOLTS {
            self.tripped = true;
            ctx.after(RETRY_NS, RETRY);
            let (name, net, cause) = (ctx.reference(), ctx.net_name(pins.out), ctx.where_current_goes(pins.out));
            ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
                format!(
                    "{net} is shorted or overloaded: {name} disconnects the battery from it, tries again and fails again{cause}"
                )
            });
        }
        let on = on && !self.tripped;
        if on != self.switch_closed {
            self.switch_closed = on;
            if on {
                ctx.close_branch(pins.switch, self.sheet.switch_ohms, 0.0);
            } else {
                ctx.open_branch(pins.switch);
            }
        }
    }

    /// The current out of TS. It cannot lift the pin above the input.
    fn bias_thermistor(&mut self, ctx: &mut Ctx, pins: &Pins) {
        let Some(pin) = pins.sense.filter(|_| self.input != Input::Bad) else { return };
        let top = ctx.volts(pins.input).unwrap_or(0.0);
        let clamped = match self.sense_clamped {
            Some(_) => ctx.amps(pin) < TS_AMPS,
            None => ctx.volts(pin).is_some_and(|volts| volts > top),
        };
        if !clamped {
            self.sense_clamped = None;
            ctx.inject(pin, TS_AMPS);
        } else if self.sense_clamped.is_none_or(|volts| (volts - top).abs() > 0.01) {
            self.sense_clamped = Some(top);
            ctx.drive(pin, top, 1e3);
        }
    }

    /// The thermistor at TS, 9.3.6. True while the cell is too hot or too cold.
    fn watch_temperature(&mut self, ctx: &mut Ctx, pins: &Pins) -> bool {
        self.bias_thermistor(ctx, pins);
        // without termination, TS left open switches the check off
        let volts = pins.sense.and_then(|pin| ctx.volts(pin)).unwrap_or(f64::INFINITY);
        if volts == f64::INFINITY && high(ctx, pins.no_termination) {
            return false;
        }
        let which = usize::from(self.too_hot_or_cold);
        self.too_hot_or_cold = volts < TS_HOT[which] || volts > TS_COLD[which];
        self.too_hot_or_cold
    }

    fn show(&mut self, ctx: &mut Ctx) {
        let phase = self.cycle.as_ref().map_or(Phase::Off, |cycle| cycle.phase);
        let first = self.cycle.as_ref().is_some_and(|cycle| cycle.first);
        let low = match phase {
            Phase::Precharge | Phase::Charging => first,
            Phase::Fault => self.flash,
            _ => false,
        };
        self.charging.set(ctx, low);
        self.power_good.set(ctx, self.input == Input::Good);
    }
}

impl Part for PowerPathCharger {
    fn start(&mut self, ctx: &mut Ctx) {
        let ends = ["IN", "OUT", "BAT", "GND"].map(|name| join_pads(ctx, name));
        let [Some(input), Some(out), Some(battery), Some(ground)] = ends else { return };
        let find = |name: &str| wired(ctx, name);
        let [sense, set_charge, set_limit, set_done, timer] = ["TS", "ISET", "ILIM", "ITERM", "TMR"].map(find);
        let [disable, en1, en2, system_off, no_termination] = ["CE", "EN1", "EN2", "SYSOFF", "TD"].map(find);
        self.power_good = OpenDrain::new(ctx, "PGOOD");
        self.charging = OpenDrain::new(ctx, "CHG");
        // 8.1, absolute maximum ratings
        ctx.limit_volts(input, -0.3, self.sheet.input_max);
        ctx.limit_volts(battery, -0.3, 5.0);
        let others = [Some(out), sense, set_charge, set_limit, set_done, timer, disable, en1, en2, system_off, no_termination];
        for pin in others.into_iter().flatten() {
            ctx.limit_volts(pin, -0.3, 7.0);
        }
        ctx.limit_amps(out, f64::INFINITY); // the input limit is its own
        ctx.limit_amps(input, f64::INFINITY);
        for pin in [disable, en1, en2, no_termination].into_iter().flatten() {
            ctx.drive(pin, 0.0, PULL_DOWN);
        }
        self.supply = Consumer::new(Some(input));
        let settings = Settings {
            volts: self.cell_volts,
            fast_from: self.fast_from,
            fast_amps: 0.0,
            precharge_amps: 0.0,
            done_amps: 0.0,
            recharge_drop: self.recharge_drop,
            precharge_seconds: f64::INFINITY,
            charge_seconds: f64::INFINITY,
        };
        self.cycle = Some(Cycle::new(ctx, battery, settings, CYCLE));
        let switch = ctx.branch(battery, out);
        self.pins = Some(Pins {
            input,
            out,
            battery,
            ground,
            sense,
            set_charge,
            set_limit,
            set_done,
            timer,
            disable,
            en1,
            en2,
            system_off,
            no_termination,
            switch,
        });
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let Some(pins) = self.pins.take() else { return };
        self.watch_input(ctx, &pins);
        if let Some(pin) = pins.system_off {
            let (_, battery) = Self::supplies(ctx, &pins);
            ctx.drive(pin, battery, SYSOFF_PULL_UP);
        }
        let limit = self.input_limit(ctx, &pins).filter(|_| self.input == Input::Good);
        let allowed = limit.map(|limit| self.hold_input(ctx, &pins, limit));
        self.limit = allowed.unwrap_or(0.0);
        let left = self.feed(ctx, &pins, allowed);
        let paused = self.watch_temperature(ctx, &pins);
        let run = allowed.is_some() && self.resistors_fine() && !high(ctx, pins.disable) && !high(ctx, pins.system_off);
        if let Some(cycle) = &mut self.cycle {
            cycle.settle(ctx, run, paused, left);
            self.charge_amps = cycle.amps(ctx);
            if let Some(pin) = pins.set_charge.filter(|_| self.input == Input::Good) {
                ctx.inject(pin, self.charge_amps * ISET_SHARE);
            }
        }
        if self.holding_input.is_none() {
            let own = if limit.is_some() { self.sheet.supply_amps } else { 0.0 };
            self.supply.set(ctx, self.input_amps + own);
        }
        self.show(ctx);
        self.pins = Some(pins);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        let Some(pins) = self.pins.take() else { return };
        match token {
            POWER_GOOD => {
                self.read_resistors(ctx, &pins);
                self.input = Input::Good;
                ctx.after(PATIENCE, LOOK);
            }
            RETRY => self.tripped = false,
            FLASH => self.flash = !self.flash,
            LOOK if self.input == Input::Good => {
                self.power_good.check(ctx);
                self.charging.check(ctx);
            }
            _ => {
                if let Some(cycle) = &mut self.cycle {
                    cycle.on_timer(ctx, token);
                }
            }
        }
        if self.cycle.as_ref().is_some_and(|cycle| cycle.phase == Phase::Fault) && token != POWER_GOOD {
            ctx.cancel(FLASH);
            ctx.after(FLASH_NS, FLASH);
        }
        self.pins = Some(pins);
        self.settle(ctx);
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let Some(pins) = &self.pins else { return };
        if self.collapses > COLLAPSES_MAX {
            let (name, net) = (ctx.reference(), ctx.net_name(pins.input));
            ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
                format!("{net} breaks down as soon as {name} takes its set input current, over and over")
            });
        }
        if self.input != Input::Good {
            return;
        }
        let name = ctx.reference();
        for (pin, role, ohms, range) in [
            (pins.set_charge, "ISET", self.resistors.charge, "590 ohm to 8.9k"),
            (pins.set_limit, "ILIM", self.resistors.limit, "1.1k to 8k"),
        ] {
            let fault = match ohms {
                ohms if ohms == f64::INFINITY => "has no resistor to ground",
                ohms if ohms < SHORT_OHMS => "is shorted to ground",
                _ => continue,
            };
            let label = pin.map_or_else(|| format!("{name} pin {role}"), |pin| ctx.pin_label(pin));
            ctx.report(Severity::Error, Kind::Power, &[&name, role], || {
                format!("{label} {fault}, but {name} needs {range} there: it never charges the battery")
            });
        }
        if self.too_hot_or_cold {
            let volts = pins.sense.and_then(|pin| ctx.volts(pin));
            let why = match volts {
                None => "nothing is connected to its TS pin; it needs a 10k thermistor or resistor to ground".to_owned(),
                Some(volts) if volts < TS_HOT[1] => format!("its TS pin is at {volts:.2} V, which means a hot battery"),
                Some(volts) => format!("its TS pin is at {volts:.2} V, which means a freezing battery"),
            };
            ctx.report(Severity::Warning, Kind::Power, &[&name], || format!("{name} does not charge: {why}"));
        }
        if self.path != Path::Battery && !self.switch_closed && ctx.volts(pins.out).unwrap_or(0.0) < 0.9 {
            let (net, limit, cause) = (ctx.net_name(pins.out), self.limit, ctx.where_current_goes(pins.out));
            ctx.report(Severity::Error, Kind::Power, &[&name, &net], || {
                format!("{net} is shorted or overloaded: {name} may only take {limit:.2} A from its input{cause}")
            });
        }
    }
    fn describe(&self) -> Value {
        let phase = self.cycle.as_ref().map_or(Phase::Off, |cycle| cycle.phase);
        let settings = self.cycle.as_ref().map(|cycle| cycle.settings);
        let set = |amps: Option<f64>| amps.filter(|amps| amps.is_finite()).map(rounded);
        json!({
            "input": format!("{:?}", self.input).to_lowercase(), "path": format!("{:?}", self.path).to_lowercase(),
            "phase": format!("{phase:?}").to_lowercase(), "input_amps": rounded(self.input_amps), "input_limit": rounded(self.limit),
            "charge_amps": rounded(self.charge_amps), "charge_set": set(settings.map(|s| s.fast_amps)),
            "weak_input": self.holding_input.is_some() || self.starved, "temperature_stop": self.too_hot_or_cold,
            "leaves_out": "die temperature and the thermal loop, start-up at 100 mA, tolerances",
        })
    }
}

/// The two number spaces must not meet.
const _: () = assert!(LOOK < CYCLE && CYCLE + cycle::TOKENS < 100);
