//! General-purpose pins of port expanders: outputs, inputs and switchable pull-ups on real nets.
use super::shell::Io;
use board::{Branch, Level, PinId};

/// What the chip does with a pin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Drive {
    Input,
    /// Input with the resistor to the supply.
    PulledUp,
    Low,
    High,
}

struct Pad {
    pin: PinId,
    /// Way to the supply, through the upper transistor or the pull-up.
    up: Option<Branch>,
    drive: Drive,
}

/// Up to 16 pins, bit 0 first. Pins without a pad read low.
#[derive(Default)]
pub(super) struct Port {
    pads: Vec<Option<Pad>>,
    low_ohms: f64,
    high_ohms: f64,
    pull_ohms: f64,
    /// Last level of each pin. An open input keeps it.
    levels: u16,
}

impl Port {
    /// Only in `attach`.
    pub fn find(io: &mut Io, names: &[&str], [low_ohms, high_ohms]: [f64; 2], pull_ohms: f64) -> Self {
        let pads = names.iter().map(|name| {
            let pin = io.pin(name)?;
            Some(Pad { pin, up: io.output(pin), drive: Drive::Input })
        });
        Self { pads: pads.collect(), low_ohms, high_ohms, pull_ohms, levels: 0 }
    }

    /// All pins let go, as after power-up.
    pub fn reset(&mut self, io: &mut Io) {
        for bit in 0..self.pads.len() {
            self.force(io, bit, Drive::Input);
        }
    }
    pub fn set(&mut self, io: &mut Io, bit: usize, drive: Drive) {
        if self.pads.get(bit).and_then(Option::as_ref).is_some_and(|pad| pad.drive != drive) {
            self.force(io, bit, drive);
        }
    }
    fn force(&mut self, io: &mut Io, bit: usize, drive: Drive) {
        let Some(Some(pad)) = self.pads.get_mut(bit) else { return };
        pad.drive = drive;
        match drive {
            Drive::Low => io.drive(pad.pin, 0.0, self.low_ohms),
            _ => io.release(pad.pin),
        }
        let Some(up) = pad.up else { return };
        match drive {
            Drive::High => io.close_branch(up, self.high_ohms, 0.0),
            Drive::PulledUp => io.close_branch(up, self.pull_ohms, 0.0),
            Drive::Input | Drive::Low => io.open_branch(up),
        }
    }

    /// Levels on the wires now, one bit per pin.
    pub fn read(&mut self, io: &Io) -> u16 {
        for (bit, pad) in self.pads.iter().enumerate() {
            match pad.as_ref().map_or(Level::Low, |pad| io.level(pad.pin)) {
                Level::High => self.levels |= 1 << bit,
                Level::Low => self.levels &= !(1 << bit),
                Level::Floating => {}
            }
        }
        self.levels
    }
}
