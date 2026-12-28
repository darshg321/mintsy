//! What a motor moves along a line: a carriage on a belt or screw between two ends, with a switch at each.
use board::{Branch, Ctx, PartSpec, PinId};
use serde_json::Value;
use std::f64::consts::TAU;

/// A carriage can go a little farther than its switches before it hits something.
const OVERRUN_MM: f64 = 3.0;
const CONTACT_OHMS: f64 = 0.05;

struct Switch {
    contact: Option<Branch>,
    /// Pressed on this side of this place.
    at: f64,
    below: bool,
    pressed: Option<bool>,
}

pub struct Axis {
    pub mm_per_turn: f64,
    pub length: f64,
    /// Place of the carriage while the rotor is at angle 0.
    pub origin: f64,
    /// The other way of mounting it: turning forward goes towards the start.
    sign: f64,
    /// Switches that open when they are pressed.
    opens: bool,
    switches: [Switch; 2],
}

impl Axis {
    /// `None` for a motor that only turns.
    pub fn new(spec: &PartSpec) -> Option<Self> {
        let mm_per_turn = spec.param_f64("mm_per_turn", 0.0);
        let length = spec.param_f64("length_mm", 200.0);
        let flag = |key: &str| spec.params.get(key).and_then(Value::as_bool).unwrap_or(false);
        let switch = |at: f64, below: bool| Switch { contact: None, at, below, pressed: None };
        (mm_per_turn > 0.0).then(|| Self {
            mm_per_turn,
            length,
            origin: spec.param_f64("at_mm", length / 2.0),
            sign: if flag("reversed") { -1.0 } else { 1.0 },
            opens: flag("switch_opens"),
            switches: [switch(0.0, true), switch(length, false)],
        })
    }
    pub fn start(&mut self, ctx: &mut Ctx) {
        for (switch, names) in self.switches.iter_mut().zip([["MIN1", "MIN2"], ["MAX1", "MAX2"]]) {
            let [one, two]: [Option<PinId>; 2] = names.map(|name| ctx.soldered_pin(name));
            switch.contact = one.zip(two).map(|(one, two)| ctx.branch(one, two));
        }
    }
    /// Millimetres from the start at an angle of the field in radians.
    pub fn place(&self, angle: f64, poles: f64) -> f64 {
        self.origin + self.sign * angle / (TAU * poles) * self.mm_per_turn
    }
    /// Speed, or any difference of places.
    pub fn along(&self, angle: f64, poles: f64) -> f64 {
        self.place(angle, poles) - self.origin
    }
    /// Angles between which it can move.
    pub fn range(&self, poles: f64) -> [f64; 2] {
        let angle = |mm: f64| (mm - self.origin) * self.sign / self.mm_per_turn * TAU * poles;
        let ends = [angle(-OVERRUN_MM), angle(self.length + OVERRUN_MM)];
        [ends[0].min(ends[1]), ends[0].max(ends[1])]
    }
    /// Torque at the motor for a force along the axis.
    pub fn torque(&self, newton: f64) -> f64 {
        self.sign * newton * self.mm_per_turn / 1000.0 / TAU
    }
    pub fn press(&mut self, ctx: &mut Ctx, place: f64) {
        for switch in &mut self.switches {
            let pressed = if switch.below { place <= switch.at } else { place >= switch.at };
            if switch.pressed.replace(pressed) == Some(pressed) {
                continue;
            }
            match switch.contact {
                Some(contact) if pressed != self.opens => ctx.close_branch(contact, CONTACT_OHMS, 0.0),
                Some(contact) => ctx.open_branch(contact),
                None => {}
            }
        }
    }
    pub fn pressed(&self) -> [bool; 2] {
        [0, 1].map(|end: usize| self.switches[end].pressed == Some(true))
    }
}
