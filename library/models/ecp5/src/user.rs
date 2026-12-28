//! The design at work: carries levels between pads and circuit, and runs the clocks.
use crate::design::Design;
use crate::io::Pull;
use crate::jtag::UserPort;
use crate::pins::{Drive, Pins, Port};
use board::{Clock, Fabric, Level, Ns};
use fpga::edges::Beat;

/// What a watched wire of the evaluator stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meaning {
    /// Output or enable of this pad of the design.
    Pad(u32),
    /// The clock pin of the flash.
    FlashClock,
    /// Switches a PLL, or is its reference.
    Clock,
}

pub struct User {
    pub design: Design,
    meanings: Vec<Meaning>,
    /// The watched wires when last looked at.
    seen: Vec<u64>,
    /// Pad of the package for each pad of the design, and the other way round.
    place: Vec<Option<usize>>,
    pad_of: Vec<Option<u32>>,
    /// Pads whose output moved, kept to avoid allocating.
    moved: Vec<u32>,
}

impl User {
    pub fn new(design: Design, pins: &Pins) -> Self {
        let words = design.engine.watched_words().len();
        let mut meanings = vec![Meaning::Clock; words * 64];
        for (index, pad) in design.pads.iter().enumerate() {
            meanings[pad.output] = Meaning::Pad(index as u32);
            meanings[pad.enable] = Meaning::Pad(index as u32);
        }
        for wire in design.flash_clock.into_iter().flatten() {
            meanings[wire] = Meaning::FlashClock;
        }
        let place: Vec<Option<usize>> = design.pads.iter().map(|pad| pins.find(pad.pio)).collect();
        let mut pad_of = vec![None; pins.pads.len()];
        for (index, place) in place.iter().enumerate() {
            if let Some(place) = place {
                pad_of[*place] = Some(index as u32);
            }
        }
        // the other way round, so that the first look finds everything changed
        let seen = design.engine.watched_words().iter().map(|word| !word).collect();
        Self { design, meanings, seen, place, pad_of, moved: Vec::new() }
    }

    /// The pads come alive.
    pub fn start(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) {
        for index in 0..self.design.pads.len() {
            self.show_pad(index, pins, board);
        }
        self.show(now, pins, board);
        self.design.clocks.update(&mut self.design.engine, now);
        for (place, pad) in pins.pads.iter().enumerate() {
            self.hear(place, pad.level);
            self.clock(now, place, board.clock(pad.pin), pad.level);
        }
        self.show(now, pins, board);
    }

    /// The board moved a pad of the package.
    pub fn hear(&mut self, place: usize, level: Level) {
        let Some(pad) = self.pad_of[place].map(|pad| &self.design.pads[pad as usize]).filter(|pad| pad.is_input) else {
            return;
        };
        // a clock comes as such; if somebody else asked for its edges they arrive here too
        if self.design.clocks.beat(pad.input).is_some() {
            return;
        }
        let input = pad.input;
        match level {
            Level::High => self.design.engine.set(input, true),
            Level::Low => self.design.engine.set(input, false),
            // the input keeps what it had, which is as good as any guess
            Level::Floating => {}
        }
    }
    /// A clock that runs by itself arrives at a pad, changes, or ends. `level` is that of the pad when it has ended.
    pub fn clock(&mut self, now: Ns, place: usize, clock: Option<Clock>, level: Level) {
        let Some(pad) = self.pad_of[place].map(|pad| &self.design.pads[pad as usize]).filter(|pad| pad.is_input) else {
            return;
        };
        let (input, beat) = (pad.input, clock.map(Beat::of));
        let Design { clocks, engine, .. } = &mut self.design;
        if clocks.beat(input) != beat {
            clocks.set_beat(engine, input, beat, now);
            clocks.update(engine, now);
            self.hear(place, level);
        }
    }
    /// The JTAG port moved: the inputs that a design with `JTAGG` has from there.
    pub fn jtag(&mut self, port: UserPort, tck: bool, tdi: bool) {
        for (name, input) in &self.design.jtag {
            let level = match *name {
                "JTCK" => tck,
                "JTDI" => tdi,
                "JSHIFT" => port.shift,
                "JUPDATE" => port.update,
                "JRSTN" => port.reset_n,
                "JCE1" => port.chosen[0],
                "JCE2" => port.chosen[1],
                "JRTI1" => port.idle[0],
                _ => port.idle[1],
            };
            // the clock moves last, after what it samples
            if *name != "JTCK" {
                self.design.engine.set(*input, level);
            }
        }
        if let Some((_, input)) = self.design.jtag.iter().find(|(name, _)| *name == "JTCK") {
            self.design.engine.set(*input, tck);
        }
    }
    pub fn jtag_out(&self) -> [bool; 2] {
        self.design.jtag_out.map(|wire| self.design.engine.watched(wire))
    }

    /// Lets the clocks run until `until` or the first change that somebody outside sees. Returns that time.
    #[inline]
    pub fn run(&mut self, until: Ns) -> Ns {
        self.design.clocks.run(&mut self.design.engine, until)
    }

    /// Brings what changed inside to the pads.
    pub fn show(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) {
        while self.design.engine.take_changed() {
            let (mut clocks, mut flash) = (false, false);
            for (index, word) in self.design.engine.watched_words().iter().enumerate() {
                let mut changed = std::mem::replace(&mut self.seen[index], *word) ^ word;
                while changed != 0 {
                    let wire = index << 6 | changed.trailing_zeros() as usize;
                    changed &= changed - 1;
                    match self.meanings[wire] {
                        Meaning::Pad(pad) if self.moved.last() != Some(&pad) => self.moved.push(pad),
                        Meaning::Pad(_) => {}
                        Meaning::Clock => clocks = true,
                        Meaning::FlashClock => flash = true,
                    }
                }
            }
            while let Some(index) = self.moved.pop() {
                self.show_pad(index as usize, pins, board);
            }
            if flash {
                self.show_flash_clock(pins, board);
            }
            if clocks {
                self.design.clocks.update(&mut self.design.engine, now);
            }
        }
    }
    fn show_flash_clock(&mut self, pins: &mut Pins, board: &mut Fabric) {
        let Some([output, off]) = self.design.flash_clock.map(|wires| wires.map(|wire| self.design.engine.watched(wire))) else {
            return;
        };
        pins.set_port(board, Port::Clock, if off { Drive::UP } else { Drive::output(output, None) });
    }
    fn show_pad(&mut self, index: usize, pins: &mut Pins, board: &mut Fabric) {
        let pad = &self.design.pads[index];
        let level = |wire: usize| self.design.engine.watched(wire);
        let (enabled, output) = (level(pad.enable), level(pad.output));
        let Some(place) = self.place[index] else {
            // without a pin the pad still hears itself
            if enabled && pad.is_input {
                let input = pad.input;
                self.design.engine.set(input, output);
            }
            return;
        };
        let drive = if enabled && !(output && pad.open_drain) {
            Drive::output(output, pad.drive)
        } else {
            match pad.pull {
                Pull::None => Drive::Open,
                Pull::Up => Drive::UP,
                Pull::Down => Drive::DOWN,
            }
        };
        pins.set(board, place, drive);
    }

    /// Pads of the package that the design uses.
    pub fn used(&self) -> impl Iterator<Item = (usize, &crate::design::Pad)> {
        let used = self.place.iter().zip(&self.design.pads).filter(|(_, pad)| pad.is_input || pad.is_output);
        used.filter_map(|(place, pad)| Some(((*place)?, pad)))
    }
}
