//! Things that people, weather and coils move: thermistors, potentiometers, change-over switches and relays.
use board::{Branch, Ctx, Kind, Part, PartSpec, PinId, Setting, Severity};
use serde_json::{Value, json};

fn number(key: &str, value: &Value) -> Result<f64, String> {
    value.as_f64().filter(|n| n.is_finite()).ok_or_else(|| format!("{key} needs a number"))
}

/// `Thermistor`: R = R25 exp(B (1/T - 1/T25)), the B equation of every NTC datasheet.
pub(crate) struct Thermistor {
    ohms_25: f64,
    beta: f64,
    celsius: f64,
    body: Option<Branch>,
}

impl Thermistor {
    pub fn new(spec: &PartSpec) -> Self {
        Self {
            ohms_25: spec.param_f64("ohms", 10e3).max(1.0),
            beta: spec.param_f64("beta", 3950.0),
            celsius: spec.param_f64("temperature_c", 25.0),
            body: None,
        }
    }
    fn ohms(&self) -> f64 {
        const ZERO: f64 = 273.15;
        self.ohms_25 * (self.beta * (1.0 / (self.celsius + ZERO) - 1.0 / (25.0 + ZERO))).exp()
    }
}

impl Part for Thermistor {
    fn start(&mut self, ctx: &mut Ctx) {
        if let (Some(a), Some(b)) = (ctx.soldered_pin("1"), ctx.soldered_pin("2")) {
            let body = ctx.branch(a, b);
            ctx.close_branch(body, self.ohms(), 0.0);
            self.body = Some(body);
        }
    }
    fn describe(&self) -> Value {
        json!({ "temperature_c": self.celsius, "ohms": self.ohms().round(), "leaves_out": "self-heating, tolerance" })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::number("temperature_c", "Temperature", [-40.0, 125.0], 1.0, "°C")]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        if key != "temperature_c" {
            return Err(format!("no setting named {key}"));
        }
        self.celsius = number(key, value)?.clamp(-55.0, 200.0);
        if let Some(body) = self.body {
            ctx.close_branch(body, self.ohms(), 0.0);
        }
        Ok(())
    }
}

/// `Potentiometer`: linear track, `position` 0 at pad 1 to 1 at pad 3.
pub(crate) struct Potentiometer {
    ohms: f64,
    position: f64,
    halves: [Option<Branch>; 2],
}

impl Potentiometer {
    pub fn new(spec: &PartSpec) -> Self {
        let position = spec.param_f64("position", 0.5).clamp(0.0, 1.0);
        Self { ohms: spec.param_f64("ohms", 10e3).max(1.0), position, halves: [None; 2] }
    }
    fn apply(&self, ctx: &mut Ctx) {
        for (half, share) in self.halves.iter().zip([self.position, 1.0 - self.position]) {
            if let Some(half) = half {
                ctx.close_branch(*half, (self.ohms * share).max(1.0), 0.0);
            }
        }
    }
}

impl Part for Potentiometer {
    fn start(&mut self, ctx: &mut Ctx) {
        let [low, wiper, high] = ["1", "W", "3"].map(|name| ctx.soldered_pin(name).filter(|pin| ctx.is_soldered(*pin)));
        self.halves[0] = low.zip(wiper).map(|(low, wiper)| ctx.branch(low, wiper));
        self.halves[1] = wiper.zip(high).map(|(wiper, high)| ctx.branch(wiper, high));
        self.apply(ctx);
    }
    fn describe(&self) -> Value {
        json!({ "position": self.position, "ohms": self.ohms, "leaves_out": "logarithmic tapers, wiper resistance" })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::number("position", "Position", [0.0, 1.0], 0.01, "")]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        if key != "position" {
            return Err(format!("no setting named {key}"));
        }
        self.position = number(key, value)?.clamp(0.0, 1.0);
        self.apply(ctx);
        Ok(())
    }
}

/// A count that may come as `3` or as `3.0`.
pub(crate) fn whole(value: &Value, most: usize) -> Option<usize> {
    value.as_f64().filter(|n| n.fract() == 0.0 && (0.0..=most as f64).contains(n)).map(|n| n as usize)
}

const CONTACT_OHMS: f64 = 0.05;

/// `Selector`: a common contact and throws `T1`, `T2`...; `position` 0 connects none.
pub(crate) struct Selector {
    position: usize,
    throws: Vec<Option<Branch>>,
}

impl Selector {
    pub fn new(spec: &PartSpec) -> Self {
        Self { position: spec.param_f64("position", 1.0).max(0.0) as usize, throws: Vec::new() }
    }
}

impl Part for Selector {
    fn start(&mut self, ctx: &mut Ctx) {
        let Some(common) = ctx.soldered_pin("COM") else { return };
        for index in 1..=4 {
            let throw = ctx.soldered_pin(&format!("T{index}")).filter(|pin| ctx.is_soldered(*pin));
            self.throws.push(throw.map(|throw| ctx.branch(common, throw)));
        }
        if let Some(Some(first)) = self.position.checked_sub(1).and_then(|index| self.throws.get(index)) {
            ctx.close_branch(*first, CONTACT_OHMS, 0.0);
        }
    }
    fn describe(&self) -> Value {
        json!({ "position": self.position, "leaves_out": "contact bounce" })
    }
    fn settings(&self) -> Vec<Setting> {
        let last = self.throws.iter().rposition(Option::is_some);
        last.map(|last| Setting::number("position", "Position", [0.0, last as f64 + 1.0], 1.0, "")).into_iter().collect()
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        if key != "position" {
            return Err(format!("no setting named {key}"));
        }
        let most = self.throws.len();
        self.position = whole(value, most).ok_or_else(|| format!("position is 0 to {most}"))?;
        for (index, throw) in self.throws.iter().enumerate() {
            match throw {
                Some(throw) if index + 1 == self.position => ctx.close_branch(*throw, CONTACT_OHMS, 0.0),
                Some(throw) => ctx.open_branch(*throw),
                None => {}
            }
        }
        Ok(())
    }
}

/// `Relay`: a coil that pulls one change-over contact.
pub(crate) struct Relay {
    volts: f64,
    coil_ohms: f64,
    /// Shares of the rated voltage at which it surely pulls in and lets go.
    pull_in: f64,
    drop_out: f64,
    coil: Option<(PinId, PinId, Branch)>,
    normally_open: Option<Branch>,
    normally_closed: Option<Branch>,
    pulled: bool,
    coil_volts: f64,
    switched: u32,
}

impl Relay {
    pub fn new(spec: &PartSpec) -> Self {
        let volts = spec.param_f64("coil", 5.0);
        Self {
            volts,
            coil_ohms: spec.param_f64("coil_ohms", volts * volts / spec.param_f64("watts", 0.36)).max(1.0),
            pull_in: spec.param_f64("pull_in", 0.75),
            drop_out: spec.param_f64("drop_out", 0.1),
            coil: None,
            normally_open: None,
            normally_closed: None,
            pulled: false,
            coil_volts: 0.0,
            switched: 0,
        }
    }
    fn apply(&self, ctx: &mut Ctx) {
        for (contact, closed) in [(self.normally_open, self.pulled), (self.normally_closed, !self.pulled)] {
            match contact {
                Some(contact) if closed => ctx.close_branch(contact, CONTACT_OHMS, 0.0),
                Some(contact) => ctx.open_branch(contact),
                None => {}
            }
        }
    }
}

impl Part for Relay {
    fn start(&mut self, ctx: &mut Ctx) {
        let [a, b, common, open, closed] =
            ["COIL1", "COIL2", "COM", "NO", "NC"].map(|name| ctx.soldered_pin(name).filter(|pin| ctx.is_soldered(*pin)));
        if let Some((a, b)) = a.zip(b) {
            let coil = ctx.branch(a, b);
            ctx.close_branch(coil, self.coil_ohms, 0.0);
            self.coil = Some((a, b, coil));
        }
        self.normally_open = common.zip(open).map(|(common, open)| ctx.branch(common, open));
        self.normally_closed = common.zip(closed).map(|(common, closed)| ctx.branch(common, closed));
        self.apply(ctx);
    }
    fn is_electrical(&self) -> bool {
        true
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        let Some((.., coil)) = self.coil else { return };
        self.coil_volts = ctx.branch_amps(coil).abs() * self.coil_ohms;
        let threshold = self.volts * if self.pulled { self.drop_out } else { self.pull_in };
        if (self.coil_volts >= threshold) != self.pulled {
            self.pulled = !self.pulled;
            self.switched = self.switched.saturating_add(1);
            self.apply(ctx);
        }
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let (volts, rated, needed) = (self.coil_volts, self.volts, self.volts * self.pull_in);
        let name = ctx.reference();
        if volts > rated * 1.3 {
            ctx.report(Severity::Error, Kind::Limits, &[&name], || {
                format!("the coil of {name} gets {volts:.1} V but is rated for {rated:.0} V: it overheats")
            });
        } else if !self.pulled && volts > rated * 0.3 {
            ctx.report(Severity::Warning, Kind::Limits, &[&name], || {
                format!("the coil of {name} only gets {volts:.1} V and needs {needed:.1} V to pull in: the relay stays off")
            });
        }
    }
    fn describe(&self) -> Value {
        json!({
            "pulled": self.pulled, "coil_volts": (self.coil_volts * 1e3).round() / 1e3, "switched": self.switched,
            "leaves_out": "switching time, contact bounce and the voltage spike of the coil: check for a flyback diode yourself",
        })
    }
}
