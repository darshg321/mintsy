//! The design at work: carries levels between pads and circuit, and runs the clocks.
use crate::design::Design;
use crate::io::Pull;
use crate::jtag::UserPort;
use crate::pins::{Drive, Pins, Port};
use board::{Clock, Fabric, Level, Ns, Stream};
use fpga::edges::Beat;
use fpga::streams::Streams;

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
    /// How each pad of the design leaves the chip.
    ways: Vec<Way>,
    /// Pads behind the streams and the followers of the evaluator.
    streams: Vec<u32>,
    followers: Vec<u32>,
    /// The ways have to be chosen anew.
    choose: bool,
}

/// Every edge of a pad costs time, so the fast ones are told in another way when that says the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// As they come. The edge of its clock with which it last moved, and how many it has had in a row without a gap.
    Edges { last: u64, row: u32 },
    /// It does what its clock does.
    Clock,
    /// Its bits go to somebody who takes them in pieces.
    Stream,
}
const EDGES: Way = Way::Edges { last: 0, row: 0 };
/// After so many edges in a row a pad passes its clock on.
const ROW: u32 = 32;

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
        let ways = vec![EDGES; design.pads.len()];
        Self {
            design,
            meanings,
            seen,
            place,
            pad_of,
            moved: Vec::new(),
            ways,
            streams: Vec::new(),
            followers: Vec::new(),
            choose: false,
        }
    }

    /// The pads come alive.
    pub fn start(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) {
        for index in 0..self.design.pads.len() {
            self.show_pad(index, pins, board);
        }
        self.show(now, pins, board);
        self.design.clocks.update(&mut self.design.engine, now);
        self.choose_ways(pins, board);
        let mut arrived = Vec::new();
        for (place, pad) in pins.pads.iter().enumerate() {
            self.hear(place, pad.level);
            arrived.push((place, board.clock(pad.pin), pad.level));
        }
        for (place, clock, level) in arrived {
            self.clock(now, place, clock, level, pins, board);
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
    #[allow(clippy::too_many_arguments)]
    pub fn clock(&mut self, now: Ns, place: usize, clock: Option<Clock>, level: Level, pins: &mut Pins, board: &mut Fabric) {
        let Some(pad) = self.pad_of[place].map(|pad| &self.design.pads[pad as usize]).filter(|pad| pad.is_input) else {
            return;
        };
        let (input, beat) = (pad.input, clock.map(Beat::of));
        if self.design.clocks.beat(input) != beat {
            self.end_streams(pins, board);
            let Design { clocks, engine, .. } = &mut self.design;
            clocks.set_beat(engine, input, beat, now);
            clocks.update(engine, now);
            self.hear(place, level);
            self.choose_ways(pins, board);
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
                self.count(now, index as usize);
            }
            for follower in 0..self.followers.len() {
                self.show_follower(follower, pins, board);
            }
            if flash {
                self.show_flash_clock(pins, board);
            }
            if clocks {
                self.end_streams(pins, board);
                self.design.clocks.update(&mut self.design.engine, now);
                self.choose_ways(pins, board);
            }
            if std::mem::take(&mut self.choose) {
                self.choose_ways(pins, board);
            }
        }
        self.send_streams(pins, board);
    }

    // ---- fast pads -----------------------------------------------------------------------------------------
    /// A pad moved. If it does so with every edge of its clock it will be told as a clock from now on.
    fn count(&mut self, now: Ns, index: usize) {
        let Way::Edges { last, row } = self.ways[index] else { return };
        let Some(beat) = self.design.pads[index].bit_clock.and_then(|clock| self.design.clocks.beat(clock)) else { return };
        let edge = beat.edges_before(now + 1);
        let row = if edge == last + 1 { row + 1 } else { 0 };
        self.ways[index] = Way::Edges { last: edge, row };
        self.choose |= row == ROW;
    }
    /// Decides for all pads how they leave the chip. Call it when a clock changed, and now and then, because a listener may
    /// have come or gone.
    pub fn choose_ways(&mut self, pins: &mut Pins, board: &mut Fabric) {
        let engine = &self.design.engine;
        let beat = |pad: &crate::design::Pad| pad.bit_clock.and_then(|clock| self.design.clocks.beat(clock));
        let wants = |index: usize, pad: &crate::design::Pad| {
            let is_heard = self.place[index].is_some_and(|place| board.takes_stream(pins.pads[place].pin));
            is_heard && engine.watched(pad.enable) && beat(pad).is_some()
        };
        let pads = || self.design.pads.iter().enumerate();
        let hertz = |pad: &crate::design::Pad| beat(pad).map_or(0.0, |beat| beat.rate.hz());
        // all streams have one clock, the fastest that anybody listens to
        let fastest = pads().filter(|(index, pad)| wants(*index, pad)).max_by(|a, b| hertz(a.1).total_cmp(&hertz(b.1)));
        let clock = fastest.and_then(|(_, pad)| pad.bit_clock);
        let ways: Vec<Way> = pads()
            .map(|(index, pad)| match self.ways[index] {
                _ if clock.is_some() && pad.bit_clock == clock && wants(index, pad) => Way::Stream,
                Way::Edges { row, .. } if row >= ROW && beat(pad).is_some() => Way::Clock,
                Way::Clock if beat(pad).is_some() && engine.watched(pad.enable) => Way::Clock,
                way @ Way::Edges { .. } => way,
                _ => EDGES,
            })
            .collect();
        let is_same = |(old, new): (&Way, &Way)| old == new || matches!((old, new), (Way::Edges { .. }, Way::Edges { .. }));
        if self.ways.iter().zip(&ways).all(is_same) {
            // the clock behind them may still be another one
            (0..self.followers.len()).for_each(|follower| self.show_follower(follower, pins, board));
            return;
        }
        self.end_streams(pins, board);
        let before = std::mem::replace(&mut self.ways, ways);
        let of_way = |ways: &[Way], way: Way| -> Vec<u32> {
            ways.iter().enumerate().filter(|(_, own)| **own == way).map(|(index, _)| index as u32).collect()
        };
        (self.streams, self.followers) = (of_way(&self.ways, Way::Stream), of_way(&self.ways, Way::Clock));
        let wire = |pad: &u32| self.design.pads[*pad as usize].output as u32;
        let mut streams = match clock {
            Some(clock) => Streams::new(clock, self.streams.iter().map(wire).collect()),
            None => Streams::default(),
        };
        let clock_of = |pad: &u32| self.design.pads[*pad as usize].bit_clock.unwrap_or(0);
        streams.followers = self.followers.iter().map(|pad| (wire(pad), clock_of(pad))).collect();
        self.design.clocks.stream(&mut self.design.engine, streams);
        for index in 0..before.len() {
            match self.ways[index] {
                Way::Stream => self.place[index].into_iter().for_each(|place| pins.set(board, place, Drive::Stream)),
                Way::Edges { .. } if !matches!(before[index], Way::Edges { .. }) => self.show_pad(index, pins, board),
                _ => {}
            }
        }
        for follower in 0..self.followers.len() {
            self.show_follower(follower, pins, board);
        }
    }
    /// Announces the clock that a pad passes on, or goes back to its edges when it no longer does that.
    fn show_follower(&mut self, follower: usize, pins: &mut Pins, board: &mut Fabric) {
        let index = self.followers[follower] as usize;
        let pad = &self.design.pads[index];
        let beat = pad.bit_clock.and_then(|clock| self.design.clocks.beat(clock));
        let (Some(place), Some(beat)) = (self.place[index], beat) else {
            (self.ways[index], self.choose) = (EDGES, true);
            return;
        };
        let clock = clock_of(beat, self.design.engine.is_opposite(follower));
        let is_new = !matches!(pins.pads[place].now(), Drive::Clock(_));
        if is_new {
            pins.set(board, place, Drive::Clock(clock));
        } else if pins.pads[place].now() != Drive::Clock(clock) || !self.design.engine.watched(pad.enable) {
            // it stopped, or turned around: that shows in its edges, and if it goes on it will be a clock again
            (self.ways[index], self.choose) = (EDGES, true);
        }
    }
    /// Hands over all bits up to now, before the streams or their clock change.
    fn end_streams(&mut self, pins: &Pins, board: &mut Fabric) {
        if !self.streams.is_empty() {
            self.design.clocks.halt(&mut self.design.engine);
            self.send_streams(pins, board);
        }
    }
    /// Hands over the bits that came together.
    fn send_streams(&mut self, pins: &Pins, board: &mut Fabric) {
        if self.streams.is_empty() {
            return;
        }
        let Some(bits) = self.design.engine.take_bits() else { return };
        let Some((input, beat)) = bits.clock.and_then(|input| Some((input, self.design.clocks.beat(input)?))) else { return };
        let edge = beat.edges_before(bits.from);
        // where only the rising edges count a bit lasts a whole period, which is half of one of a clock at half the rate
        let (beat, first) = if self.design.engine.needs_falling(input) {
            (beat, edge)
        } else {
            let start = u64::from(!beat.rising);
            (Beat { start: beat.edge(start), rising: true, rate: beat.rate.times(1, 2) }, edge.saturating_sub(start) / 2)
        };
        let clock = clock_of(beat, false);
        for (pad, words) in self.streams.iter().zip(bits.words) {
            if let Some(place) = self.place[*pad as usize] {
                board.send_stream(pins.pads[place].pin, Stream { clock, first, count: bits.count, words });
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
        if !matches!(self.ways[index], Way::Edges { .. }) {
            // its enable moved
            self.choose = true;
            return;
        }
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

/// A beat of the evaluator as a clock of the board, or its opposite.
fn clock_of(beat: Beat, opposite: bool) -> Clock {
    let (mut hertz, mut divider) = (beat.rate.hertz, beat.rate.divider);
    // both in 32 bits, which any real ratio fits
    while hertz > u64::from(u32::MAX) || divider > u64::from(u32::MAX) {
        (hertz, divider) = (hertz / 2, (divider / 2).max(1));
    }
    Clock { start: beat.start, rising: beat.rising != opposite, hertz: hertz as u32, divider: divider as u32 }
}
