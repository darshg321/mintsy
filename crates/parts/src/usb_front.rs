//! What every USB converter chip has in front of its logic: supply rails, the regulator inside, crystal, current
//! reference, reset pin, and the pull-up that tells the computer it is there.
use board::{Ctx, Level, Part, PartSpec, PinId, Severity};
use library::Figures;
use serde_json::Value;

/// USB 2.0, 7.1.5: pull-up of a full-speed device; a high-speed one starts like that too.
const PULL_UP: f64 = 1.5e3;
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
    reference_ohms: f64,
    /// What signal pins and the VBUS pin survive, 0 when the entry does not say.
    pin_volts_max: [f64; 2],

    regulator_pins: Option<(PinId, PinId)>,
    regulating: bool,
    /// D+, D-
    data: Option<(PinId, PinId)>,
    clock: Option<PinId>,
    current_reference: Option<PinId>,
    reset: Option<PinId>,
    pub io_volts: f64,
    pub powered: bool,
    /// Its pull-up is on the bus.
    pub attached: bool,
}

impl UsbFront {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::of(&spec.model, &spec.params);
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
            reference_ohms: figures.number("reference_ohms"),
            pin_volts_max: ["pin_volts_max", "vbus_volts_max"].map(|key| figures.number(key)),
            regulator_pins: None,
            regulating: false,
            data: None,
            clock: None,
            current_reference: None,
            reset: None,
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

    /// Many of these chips run from 3.3 V but have signal pins that take 5 V.
    pub fn rate_pins(&self, ctx: &mut Ctx, pins: impl IntoIterator<Item = PinId>) {
        for pin in pins.into_iter().filter(|_| self.pin_volts_max[0] > 0.0) {
            ctx.limit_volts(pin, -0.3, self.pin_volts_max[0]);
        }
    }

    pub fn settle(&mut self, ctx: &mut Ctx) {
        let (Some((input, output)), [min, volts]) = (self.regulator_pins, self.regulator) else { return };
        let on = volts > 0.0 && ctx.volts(input).is_some_and(|supply| supply >= min);
        if on != self.regulating {
            self.regulating = on;
            if on { ctx.drive(output, volts, 0.2) } else { ctx.release(output) }
        }
    }

    /// Call `update` once the rest of the chip is set up.
    pub fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.powered = on;
        if !on {
            // the fabric released every pin, also the regulator's
            (self.regulating, self.attached) = (false, false);
            self.settle(ctx);
            return;
        }
        self.io_volts = ctx.pin("VCCIO").or_else(|| ctx.pin("VCC")).and_then(|pin| ctx.volts(pin)).unwrap_or(3.3);
        ctx.set_io(self.io_volts, 0.8, 2.0);
        if let Some(pin) = self.current_reference.filter(|_| self.reference_ohms > 0.0) {
            ctx.drive(pin, REFERENCE_VOLTS, 10.0);
        }
    }

    /// Goes on the bus when supply, clock and reset are right, and leaves it when they are not.
    pub fn update(&mut self, ctx: &mut Ctx) {
        let released = self.reset.is_none_or(|pin| ctx.level(pin) != Level::Low);
        let hz = self.clock.and_then(|pin| ctx.crystal_hz(pin));
        let clocked = self.crystal_hz <= 0.0 || hz.is_some_and(|hz| (hz / self.crystal_hz - 1.0).abs() < 0.0025);
        if !clocked && self.powered {
            let (name, needs) = (&self.reference, self.crystal_hz / 1e6);
            ctx.report(Severity::Error, "usb-no-clock", &[name], || {
                let there = hz.map_or_else(|| "none".to_string(), |hz| format!("one with {:.3} MHz", hz / 1e6));
                format!(
                    "{name} needs a {needs:.0} MHz crystal between OSCI and OSCO and finds {there}: the computer never sees it"
                )
            });
        }
        let attached = self.powered && released && clocked;
        if attached != self.attached {
            self.attached = attached;
            match self.data {
                Some((plus, _)) if attached => ctx.drive(plus, 3.3, PULL_UP),
                Some((plus, _)) => ctx.release(plus),
                None => {}
            }
        }
    }

    /// The computer's end of the cable pulls both data lines down, so with our pull-up D+ is high and D- low.
    pub fn sees_host(&self, ctx: &Ctx) -> bool {
        let Some((plus, minus)) = self.data else { return false };
        self.attached && ctx.level(plus) == Level::High && ctx.level(minus) == Level::Low
    }
    pub fn is_reset(&self, pin: PinId) -> bool {
        self.reset == Some(pin)
    }
    pub fn is_data(&self, pin: PinId) -> bool {
        self.data.is_some_and(|(plus, minus)| pin == plus || pin == minus)
    }
    pub fn regulates(&self) -> bool {
        self.regulating
    }

    pub fn check(&self, ctx: &mut Ctx) {
        let Some(pin) = self.current_reference.filter(|_| self.powered && self.reference_ohms > 0.0) else { return };
        let (ohms, wanted) = (ctx.volts(pin).unwrap_or(0.0) / ctx.amps(pin).max(1e-9), self.reference_ohms);
        if (ohms / wanted - 1.0).abs() > 0.05 {
            let (name, label) = (&self.reference, ctx.pin_label(pin));
            ctx.report(Severity::Error, "usb-reference", &[name], || {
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
