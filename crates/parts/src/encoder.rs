//! Rotary encoders: two contacts to a common one, which open and close one after the other while somebody turns the knob.
use crate::switch::{Bounce, CONTACT_OHMS};
use board::{Branch, Ctx, Ns, Part, PartSpec, Setting};
use kit::passive::join_pads;
use serde_json::{Value, json};

/// A quarter of a click. Bourns PEC11R, page 1: at most 60 turns a minute. With the 24 clicks a turn that it has (page 3) a click takes 42 ms.
const QUARTER: Ns = 10_400_000;
const TURN: u32 = 1;
/// Turns of more clicks than this at once are a mistake.
const MOST: i64 = 10_000;

/// `Encoder`: `turn` is how many clicks to the right of where it was at the start it is, or is on its way to.
pub(crate) struct Encoder {
    turn: i64,
    /// In quarters of a click.
    at: i64,
    contacts: [Option<Branch>; 2],
    /// What each contact is to be when it has come to rest.
    closed: [bool; 2],
    moved: usize,
    /// The next quarter is on its way.
    moving: bool,
    bounce: Bounce,
}

/// Contacts A and B in a quarter. PEC11R, page 3, "Quadrature Output Table": clockwise A closes and opens before B. At rest both are open, as in
/// most encoders with a full pulse for each click.
const fn contacts(at: i64) -> [bool; 2] {
    let quarter = at.rem_euclid(4);
    [quarter == 1 || quarter == 2, quarter == 2 || quarter == 3]
}

impl Encoder {
    pub fn new(spec: &PartSpec) -> Self {
        Self { turn: 0, at: 0, contacts: [None; 2], closed: [false; 2], moved: 0, moving: false, bounce: Bounce::new(spec) }
    }
    fn touch(&self, ctx: &mut Ctx, contact: usize, closed: bool) {
        match self.contacts[contact] {
            Some(branch) if closed => ctx.close_branch(branch, CONTACT_OHMS, 0.0),
            Some(branch) => ctx.open_branch(branch),
            None => {}
        }
    }
    /// The next quarter on the way to `turn`: one of the contacts changes.
    fn step(&mut self, ctx: &mut Ctx) {
        self.touch(ctx, self.moved, self.closed[self.moved]);
        self.at += (4 * self.turn - self.at).signum();
        let closed = contacts(self.at);
        self.moved = usize::from(closed[1] != self.closed[1]);
        self.closed = closed;
        self.touch(ctx, self.moved, closed[self.moved]);
        self.bounce.start(ctx);
        ctx.after(QUARTER, TURN);
    }
}

impl Part for Encoder {
    fn start(&mut self, ctx: &mut Ctx) {
        let Some(common) = join_pads(ctx, "C") else { return };
        self.contacts = ["A", "B"].map(|name| join_pads(ctx, name).map(|pin| ctx.branch(common, pin)));
    }
    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token != TURN {
            let settled = self.bounce.step(ctx);
            self.touch(ctx, self.moved, self.closed[self.moved] == settled);
        } else if self.at != 4 * self.turn {
            self.step(ctx);
        } else {
            self.moving = false;
        }
    }
    fn describe(&self) -> Value {
        json!({ "turn": self.turn, "a_closed": self.closed[0], "b_closed": self.closed[1], "bounce": self.bounce.on })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::number("turn", "Turned to the right, in clicks", [-24.0, 24.0], 1.0, ""), Bounce::setting()]
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "turn" => {
                let turn = value.as_f64().filter(|turn| turn.fract() == 0.0 && turn.abs() <= MOST as f64);
                self.turn = turn.ok_or_else(|| format!("turn is a whole number of clicks, up to {MOST} either way"))? as i64;
                if !std::mem::replace(&mut self.moving, true) {
                    ctx.after(0, TURN);
                }
                Ok(())
            }
            "bounce" => self.bounce.set(value),
            _ => Err(format!("no setting named {key}")),
        }
    }
}
