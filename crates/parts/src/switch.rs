//! What fingers move: push buttons, slide and toggle switches, jumpers, change-over switches. Their contacts bounce.

use board::{Branch, Ctx, Ns, Part, PartSpec, Setting};
use kit::passive::join_pads;
use kit::values::whole;
use serde_json::{Value, json};

pub(crate) const CONTACT_OHMS: f64 = 0.05;

/// A mechanical contact makes and breaks several times before it rests. J. Ganssle, "A Guide to Debouncing", measured 18
/// kinds of switches: 1.6 ms on average, 6.2 ms at worst. Here that is 1 to 6 extra makes, 0.02 to 0.42 ms apart.
pub(crate) struct Bounce {
    pub on: bool,
    /// Changes yet to come.
    left: u32,
    /// State of a xorshift generator, from the reference: every run is the same, every switch is different.
    random: u64,
}

impl Bounce {
    const REST: u32 = 0;

    pub fn new(spec: &PartSpec) -> Self {
        let seed = spec
            .reference
            .bytes()
            .fold(0xCBF2_9CE4_8422_2325, |hash: u64, byte| (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3));
        let on = spec.params.get("bounce").and_then(Value::as_bool).unwrap_or(true);
        Self { on, left: 0, random: seed | 1 }
    }
    fn next(&mut self, below: u64) -> u64 {
        self.random ^= self.random << 13;
        self.random ^= self.random >> 7;
        self.random ^= self.random << 17;
        self.random % below
    }
    fn wait(&mut self, ctx: &mut Ctx) {
        let pause: Ns = 20_000 + self.next(400_000);
        ctx.after(pause, Self::REST);
    }
    /// The contact has just been moved.
    pub fn start(&mut self, ctx: &mut Ctx) {
        ctx.cancel(Self::REST);
        self.left = 0;
        if self.on {
            self.left = 2 * (1 + self.next(6) as u32);
            self.wait(ctx);
        }
    }
    /// The pause is over. True when the contact is where it was moved to, false when it has sprung back once more.
    pub fn step(&mut self, ctx: &mut Ctx) -> bool {
        self.left = self.left.saturating_sub(1);
        if self.left > 0 {
            self.wait(ctx);
        }
        self.left.is_multiple_of(2)
    }
    pub fn set(&mut self, value: &Value) -> Result<(), String> {
        self.on = value.as_bool().ok_or("bounce must be true or false")?;
        Ok(())
    }
    pub const fn setting() -> Setting {
        Setting::switch("bounce", "Contacts bounce")
    }
}

/// A contact that is open or closed. Pads of one pole share a name and are always connected.
pub(crate) struct Switch {
    closed: bool,
    /// Stays where it is put, unlike a push button.
    latching: bool,
    contact: Option<Branch>,
    bounce: Bounce,
}

impl Switch {
    pub fn new(spec: &PartSpec) -> Self {
        let flag = |key: &str| spec.params.get(key).and_then(Value::as_bool).unwrap_or(false);
        Self { closed: flag("closed"), latching: flag("latching"), contact: None, bounce: Bounce::new(spec) }
    }
    fn touch(&self, ctx: &mut Ctx, closed: bool) {
        match self.contact {
            Some(contact) if closed => ctx.close_branch(contact, CONTACT_OHMS, 0.0),
            Some(contact) => ctx.open_branch(contact),
            None => {}
        }
    }
}

impl Part for Switch {
    fn start(&mut self, ctx: &mut Ctx) {
        if let (Some(a), Some(b)) = (join_pads(ctx, "1"), join_pads(ctx, "2")) {
            self.contact = Some(ctx.branch(a, b));
        }
        self.touch(ctx, self.closed);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        let settled = self.bounce.step(ctx);
        self.touch(ctx, self.closed == settled);
    }
    fn describe(&self) -> Value {
        json!({ "closed": self.closed, "latching": self.latching, "bounce": self.bounce.on })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::switch("closed", if self.latching { "Closed" } else { "Pressed" }), Bounce::setting()]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "closed" => {
                let closed = value.as_bool().ok_or("closed must be true or false")?;
                if std::mem::replace(&mut self.closed, closed) != closed {
                    self.touch(ctx, closed);
                    self.bounce.start(ctx);
                }
                Ok(())
            }
            "bounce" => self.bounce.set(value),
            _ => Err(format!("no setting named {key}")),
        }
    }
}

/// As many as the roles of the model.
const THROWS: usize = 12;

/// `Selector`: a common contact and throws `T1`, `T2`...; `position` 0 connects none.
pub(crate) struct Selector {
    position: usize,
    throws: Vec<Option<Branch>>,
    bounce: Bounce,
}

impl Selector {
    pub fn new(spec: &PartSpec) -> Self {
        Self { position: spec.param_f64("position", 1.0).max(0.0) as usize, throws: Vec::new(), bounce: Bounce::new(spec) }
    }
    /// The wiper leaves one throw before it meets the next.
    fn touch(&self, ctx: &mut Ctx, on: bool) {
        for (index, throw) in self.throws.iter().enumerate() {
            match throw {
                Some(throw) if on && index + 1 == self.position => ctx.close_branch(*throw, CONTACT_OHMS, 0.0),
                Some(throw) => ctx.open_branch(*throw),
                None => {}
            }
        }
    }
}

impl Part for Selector {
    fn start(&mut self, ctx: &mut Ctx) {
        let Some(common) = ctx.soldered_pin("COM") else { return };
        for index in 1..=THROWS {
            let throw = ctx.soldered_pin(&format!("T{index}")).filter(|pin| ctx.is_soldered(*pin));
            self.throws.push(throw.map(|throw| ctx.branch(common, throw)));
        }
        self.touch(ctx, true);
    }
    fn on_timer(&mut self, ctx: &mut Ctx, _token: u32) {
        let settled = self.bounce.step(ctx);
        self.touch(ctx, settled);
    }
    fn describe(&self) -> Value {
        json!({ "position": self.position, "bounce": self.bounce.on })
    }
    fn settings(&self) -> Vec<Setting> {
        let last = self.throws.iter().rposition(Option::is_some);
        let position = last.map(|last| Setting::number("position", "Position", [0.0, last as f64 + 1.0], 1.0, ""));
        position.into_iter().chain([Bounce::setting()]).collect()
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "position" => {
                let most = self.throws.iter().rposition(Option::is_some).map_or(0, |last| last + 1);
                let position = whole(value, most).ok_or_else(|| format!("position is 0 to {most}"))?;
                if std::mem::replace(&mut self.position, position) != position {
                    self.touch(ctx, true);
                    self.bounce.start(ctx);
                }
                Ok(())
            }
            "bounce" => self.bounce.set(value),
            _ => Err(format!("no setting named {key}")),
        }
    }
}
