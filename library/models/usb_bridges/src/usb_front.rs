//! What every USB converter chip has in front of its logic: supply rails, the regulator inside, crystal, current
//! reference, reset pin, and the pull-up that tells the computer it is there.
use board::{Branch, Ctx, Figures, Kind, Level, Ns, Part, PartSpec, PinId, Severity};
use serde_json::Value;

/// Clock modules start within 10 ms or so.
const CLOCK_TIME: Ns = 100_000_000;
const CLOCK_IS_DUE: u32 = u32::MAX;

/// USB 2.0, 7.1.5: pull-up of a full-speed device; a high-speed one starts like that too.
const PULL_UP: f64 = 1.5e3;
/// Pull-up of a signal pin that is an input, for entries that do not say. FT2232H datasheet, table 5.3: 40k to 190k,
/// typically 75k.
const PIN_PULL_UP: f64 = 75e3;
/// Voltage of the current reference at REF. Only the resistor on it is of interest.
const REFERENCE_VOLTS: f64 = 1.2;

pub(crate) struct UsbFront {
    pub reference: String,
    /// Supply pins and their ranges.
    rails: Vec<(String, [f64; 2])>,
    /// Lowest input and the output voltage of the regulator inside, 0 without one.
    regulator: [f64; 2],
    regulator_max: f64,
    /// 0 for chips that make their own clock.
    crystal_hz: f64,
    /// A clock that was not there at power-on has had its time to start.
    clock_is_due: bool,
    reference_ohms: f64,
    pin_pull_up: f64,
    /// What signal pins and the VBUS pin survive, 0 when the entry does not say.
    pin_volts_max: [f64; 2],
    /// Voltage at its VBUS pin from which it takes itself for plugged in, 0 when it does not look.
    vbus_volts: f64,

    regulator_pins: Option<(PinId, PinId)>,
    /// What it puts out, `None` when off.
    regulating: Option<f64>,
    /// Of the signal pins.
    supply: Option<PinId>,
    /// To D+, from the supply that the USB side runs from; that is not always the I/O supply.
    pull_up: Option<(PinId, Branch)>,
    /// D+, D-
    data: Option<(PinId, PinId)>,
    clock: Option<PinId>,
    current_reference: Option<PinId>,
    reset: Option<PinId>,
    /// `None` in it: there is such a pin, and nothing is connected to it.
    vbus: Option<Option<PinId>>,
    pub io_volts: f64,
    pub powered: bool,
    /// Its pull-up is on the bus.
    pub attached: bool,
}

impl UsbFront {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::new(&spec.params);
        let rails = figures.value("rails").and_then(Value::as_object).into_iter().flatten().filter_map(|(name, range)| {
            let range: Vec<f64> = range.as_array()?.iter().filter_map(Value::as_f64).collect();
            Some((name.clone(), <[f64; 2]>::try_from(range).ok()?))
        });
        Self {
            reference: spec.reference.clone(),
            rails: rails.collect(),
            regulator: [figures.range("regulator_input")[0], figures.number("regulator_volts")],
            regulator_max: figures.range("regulator_input")[1],
            crystal_hz: figures.number("crystal_hz"),
            clock_is_due: false,
            reference_ohms: figures.number("reference_ohms"),
            pin_pull_up: figures.value("pull_up_ohms").and_then(Value::as_f64).unwrap_or(PIN_PULL_UP),
            pin_volts_max: ["pin_volts_max", "vbus_volts_max"].map(|key| figures.number(key)),
            vbus_volts: figures.number("vbus_volts"),
            regulator_pins: None,
            regulating: None,
            supply: None,
            pull_up: None,
            data: None,
            clock: None,
            current_reference: None,
            reset: None,
            vbus: None,
            io_volts: 3.3,
            powered: false,
            attached: false,
        }
    }

    pub fn start(&mut self, ctx: &mut Ctx) {
        self.data = wired(ctx, "DP").zip(wired(ctx, "DM"));
        self.regulator_pins = wired(ctx, "VREGIN").zip(wired(ctx, "VREGOUT"));
        [self.clock, self.current_reference, self.reset] = ["OSCI", "REF", "RESET"].map(|name| wired(ctx, name));
        if let Some(pin) = wired(ctx, "VBUS").filter(|_| self.pin_volts_max[1] > 0.0) {
            ctx.limit_volts(pin, -0.3, self.pin_volts_max[1]);
        }
        if self.vbus_volts > 0.0 {
            self.vbus = ctx.pin("VBUS").map(|_| wired(ctx, "VBUS"));
        }
        self.supply = ["VCCIO", "VCC", "VREGOUT"].into_iter().find_map(|name| wired(ctx, name));
        let usb_supply = ["VPHY", "VCC", "VREGOUT", "VCCIO"].into_iter().find_map(|name| wired(ctx, name));
        self.pull_up = usb_supply.zip(self.data).map(|(supply, (plus, _))| (supply, ctx.branch(supply, plus)));
        if let Some(supply) = self.supply {
            ctx.feed_rest(supply);
        }
        let Some(ground) = wired(ctx, "GND") else { return };
        for (rail, [min, max]) in &self.rails {
            // a rail has several pads, and each must be connected
            for pin in ctx.pins_named(rail) {
                ctx.require_power(pin, ground, *min, *max);
            }
        }
        if let Some((input, output)) = self.regulator_pins {
            // the usual ten percent more than it is specified for, as for every supply pin
            ctx.limit_volts(input, -0.3, self.regulator_max * 1.1);
            ctx.limit_amps(output, 1.0);
        }
    }

    /// Signal pins, in `start`: each has a pull-up to the I/O supply, and many take 5 V although the chip runs from 3.3 V.
    pub fn start_pins(&self, ctx: &mut Ctx, pins: impl IntoIterator<Item = PinId>) {
        for pin in pins {
            if let Some(supply) = self.supply {
                ctx.pull(pin, supply, self.pin_pull_up);
            }
            if self.pin_volts_max[0] > 0.0 {
                ctx.limit_volts(pin, -0.3, self.pin_volts_max[0]);
            }
        }
    }

    pub fn settle(&mut self, ctx: &mut Ctx) {
        let (Some((input, output)), [min, volts]) = (self.regulator_pins, self.regulator) else { return };
        // near the lower end of its input it can only pass on what it gets
        let output_volts = ctx.volts(input).filter(|supply| volts > 0.0 && *supply >= min).map(|supply| volts.min(supply));
        let moved = |old: f64, new: f64| (old - new).abs() > 0.001;
        match (self.regulating, output_volts) {
            (None, None) => return,
            (Some(old), Some(new)) if !moved(old, new) => return,
            (_, Some(new)) => ctx.drive(output, new, 0.2),
            (_, None) => ctx.release(output),
        }
        self.regulating = output_volts;
    }

    /// Call `update` once the rest of the chip is set up.
    pub fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.powered = on;
        if !on {
            // the fabric released every pin, also the regulator's
            (self.regulating, self.attached, self.clock_is_due) = (None, false, false);
            ctx.cancel(CLOCK_IS_DUE);
            if let Some((_, branch)) = self.pull_up {
                ctx.open_branch(branch);
            }
            self.settle(ctx);
            return;
        }
        self.io_volts = ctx.pin("VCCIO").or_else(|| ctx.pin("VCC")).and_then(|pin| ctx.volts(pin)).unwrap_or(3.3);
        ctx.set_io(self.io_volts, 0.8, 2.0);
        if let Some(Some(pin)) = self.vbus {
            ctx.set_thresholds(pin, self.vbus_volts * 0.99, self.vbus_volts);
        }
        if let Some(pin) = self.current_reference.filter(|_| self.reference_ohms > 0.0) {
            ctx.drive(pin, REFERENCE_VOLTS, 10.0);
        }
    }

    /// Goes on the bus when supply, clock and reset are right, and leaves it when they are not.
    pub fn update(&mut self, ctx: &mut Ctx) {
        let released = self.reset.is_none_or(|pin| ctx.level(pin) != Level::Low);
        let hz = self.clock.and_then(|pin| ctx.crystal_hz(pin));
        let clocked = self.crystal_hz <= 0.0 || hz.is_some_and(|hz| (hz / self.crystal_hz - 1.0).abs() < 0.0025);
        // a clock module needs some milliseconds to start
        let may_come = hz.is_none() && !self.clock_is_due && self.clock.is_some_and(|pin| ctx.pins_connected(pin) > 0);
        if !clocked && self.powered && may_come {
            ctx.after(CLOCK_TIME, CLOCK_IS_DUE);
        } else if !clocked && self.powered {
            let (name, needs) = (&self.reference, self.crystal_hz / 1e6);
            ctx.report(Severity::Error, Kind::Silent, &[name], || {
                let there = hz.map_or_else(|| "none".to_string(), |hz| format!("one with {:.3} MHz", hz / 1e6));
                format!(
                    "{name} needs a {needs:.0} MHz crystal between OSCI and OSCO, or such a clock at OSCI, and finds {there}: the computer never sees it"
                )
            });
        }
        let plugged = self.vbus.is_none_or(|pin| pin.is_some_and(|pin| ctx.level(pin) == Level::High));
        if self.vbus == Some(None) && self.powered {
            let name = &self.reference;
            ctx.report(Severity::Error, Kind::Silent, &[name], || {
                format!("{name} looks at its VBUS pin to know that it is plugged in, and nothing is connected to it: the computer may never see it")
            });
        }
        let attached = self.powered && released && clocked && plugged;
        if attached != self.attached {
            self.attached = attached;
            match self.pull_up {
                Some((supply, branch)) if attached => {
                    // whatever makes 3.3 V of the supply keeps the rest
                    let above = ctx.volts(supply).map_or(0.0, |volts| (volts - 3.3).max(0.0));
                    ctx.close_branch(branch, PULL_UP, above);
                }
                Some((_, branch)) => ctx.open_branch(branch),
                None => {}
            }
        }
    }

    /// The computer's end of the cable pulls both data lines down, so with our pull-up D+ is high and D- low.
    pub fn sees_host(&self, ctx: &Ctx) -> bool {
        let Some((plus, minus)) = self.data else { return false };
        self.attached && ctx.level(plus) == Level::High && ctx.level(minus) == Level::Low
    }
    /// The timer of this half of the chip. The models do not use this number.
    pub fn on_timer(&mut self, ctx: &mut Ctx, token: u32) -> bool {
        if token != CLOCK_IS_DUE {
            return false;
        }
        self.clock_is_due = true;
        self.update(ctx);
        true
    }
    pub fn is_clock(&self, pin: PinId) -> bool {
        self.clock == Some(pin)
    }
    /// A pin that takes it off the bus and puts it back.
    pub fn is_switch(&self, pin: PinId) -> bool {
        self.reset == Some(pin) || self.vbus == Some(Some(pin))
    }
    pub fn is_data(&self, pin: PinId) -> bool {
        self.data.is_some_and(|(plus, minus)| pin == plus || pin == minus)
    }
    pub fn regulates(&self) -> bool {
        self.regulating.is_some()
    }

    pub fn check(&self, ctx: &mut Ctx) {
        let Some(pin) = self.current_reference.filter(|_| self.powered && self.reference_ohms > 0.0) else { return };
        let (ohms, wanted) = (ctx.volts(pin).unwrap_or(0.0) / ctx.amps(pin).max(1e-9), self.reference_ohms);
        if (ohms / wanted - 1.0).abs() > 0.05 {
            let (name, label) = (&self.reference, ctx.pin_label(pin));
            ctx.report(Severity::Error, Kind::Signal, &[name], || {
                let there = if ohms > 1e6 { "nothing".to_string() } else { format!("{:.1}k", ohms / 1e3) };
                format!("{label} needs {:.0}k (1 percent) to ground and has {there}: the USB levels are wrong", wanted / 1e3)
            });
        }
    }
}

/// The pin with this role, if it is soldered to something.
pub(crate) fn wired(ctx: &Ctx, name: &str) -> Option<PinId> {
    ctx.soldered_pin(name).filter(|pin| ctx.is_soldered(*pin))
}

/// The model of a USB chip that a part name stands for.
pub(crate) fn new(spec: &PartSpec) -> Box<dyn Part> {
    match spec.model.as_str() {
        "Ftdi" => Box::new(crate::ftdi::Ftdi::new(spec)),
        _ => Box::new(crate::usb_serial::UsbSerial::new(spec)),
    }
}
