//! The pads of one channel: eight of the data bus (ADBUS) and up to eight of the control bus (ACBUS), as bits 0-7 and
//! 8-15 of a word. What a pad is for depends on the mode of the channel; here it only has a direction and a level.
use board::{Ctx, Level, PinId};

/// FT2232H datasheet, table 5.3: an input has a pull-up of 75k.
const PULL_UP: f64 = 75e3;
/// Table 5.3: 3.14 V at 2 mA from 3.3 V with the 4 mA drivers a chip without EEPROM uses.
const OUTPUT_OHMS: f64 = 80.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Driven {
    Nothing,
    PulledUp,
    Low,
    High,
}

pub(super) struct Pads {
    pins: [Option<PinId>; 16],
    /// Levels of the outputs, and which pads are outputs.
    pub out: u16,
    pub dir: u16,
    /// Outputs that only pull low.
    pub open: u16,
    driven: [Driven; 16],
    volts: f64,
    /// Levels as last reported by the board, for requests that are answered at once.
    pub seen: u16,
}

impl Pads {
    pub fn new(pins: [Option<PinId>; 16]) -> Self {
        Self { pins, out: 0, dir: 0, open: 0, driven: [Driven::Nothing; 16], volts: 3.3, seen: 0xFFFF }
    }
    pub fn pin(&self, bit: usize) -> Option<PinId> {
        self.pins[bit]
    }
    pub fn find(&self, pin: PinId) -> Option<usize> {
        self.pins.iter().position(|p| *p == Some(pin))
    }
    pub fn is_output(&self, bit: usize) -> bool {
        self.dir >> bit & 1 == 1
    }

    /// Power came or went: the fabric released every pin.
    pub fn reset(&mut self, ctx: &Ctx, volts: f64) {
        (self.out, self.dir, self.open) = (0, 0, 0);
        self.seen = self.read(ctx); // a pin that was low all along does not move now
        (self.driven, self.volts) = ([Driven::Nothing; 16], volts);
    }

    /// Puts `out` and `dir` on the pins, those that changed.
    pub fn apply(&mut self, ctx: &mut Ctx) {
        for bit in 0..16 {
            let Some(pin) = self.pins[bit] else { continue };
            let on = |word: u16| word >> bit & 1 == 1;
            let want = match (on(self.dir), on(self.out), on(self.open)) {
                (true, false, _) => Driven::Low,
                (true, true, false) => Driven::High,
                (true, true, true) => Driven::Nothing,
                (false, ..) => Driven::PulledUp,
            };
            if std::mem::replace(&mut self.driven[bit], want) == want {
                continue;
            }
            match want {
                Driven::Nothing => ctx.release(pin),
                Driven::PulledUp => ctx.drive(pin, self.volts, PULL_UP),
                Driven::Low => ctx.drive(pin, 0.0, OUTPUT_OHMS),
                Driven::High => ctx.drive(pin, self.volts, OUTPUT_OHMS),
            }
        }
    }
    pub fn set(&mut self, bit: usize, high: bool) {
        self.out = self.out & !(1 << bit) | u16::from(high) << bit;
    }
    /// The same for one output, on the pin at once.
    pub fn drive(&mut self, ctx: &mut Ctx, bit: usize, high: bool) {
        self.set(bit, high);
        self.apply(ctx);
    }
    /// Something else, a clock, was on this pin: the next `apply` drives it again.
    pub fn forget(&mut self, bit: usize) {
        self.driven[bit] = Driven::Nothing;
    }

    /// What an input buffer sees. A pad without a wire follows its own driver or pull-up.
    pub fn level(&self, ctx: &Ctx, bit: usize) -> bool {
        match self.pins[bit].map(|pin| ctx.level(pin)) {
            Some(Level::High) => true,
            Some(Level::Low) => false,
            _ => !self.is_output(bit) || self.out >> bit & 1 == 1,
        }
    }
    /// All of them at once.
    pub fn read(&self, ctx: &Ctx) -> u16 {
        (0..16).fold(0, |word, bit| word | u16::from(self.level(ctx, bit)) << bit)
    }
}
