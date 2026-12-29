//! The design at work: carries levels between pads and circuit, runs the clocks, and stands in for the special cells
//! that are no logic.
use crate::clockwork::{self, Remark, Settings};
use crate::design::Design;
use crate::pins::{Pins, Pull};
use board::{Clock, Fabric, Level, Ns};
use fpga::clockwork::Clockwork;
use fpga::edges::Beat;

/// "Enabling the mixed signal control block takes 100 us to reach a stable reference current value" (FPGA-TN-02026,
/// `SB_RGBA_DRV`).
const LED_START: Ns = 100_000;

/// What a watched wire of the evaluator stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Meaning {
    /// Output or enable of this pad of the design.
    Pad(u32),
    /// Switches an oscillator or a PLL.
    Clock,
    Lamp,
    WarmBoot,
    Nothing,
}

/// The LED driver: its wires, the pads and the amperes of its three outputs.
struct Lamp {
    current: Option<usize>,
    enable: Option<usize>,
    pwm: [Option<usize>; 3],
    pads: [Option<usize>; 3],
    amps: [f64; 3],
    /// Since when the reference current flows.
    since: Option<Ns>,
}

pub struct User {
    pub design: Design,
    pub clocks: Clockwork,
    /// Of the PLLs, in the order of `Clockwork::attempts`, and what there is to tell about them.
    plls: Vec<Settings>,
    remarks: Vec<Remark>,
    meanings: Vec<Meaning>,
    /// The watched wires when last looked at.
    seen: Vec<u64>,
    /// Pad of the package for each pad of the design, and the other way round.
    place: Vec<Option<usize>>,
    pad_of: Vec<Option<u32>>,
    lamp: Option<Lamp>,
    /// BOOT, S0 and S1 of `SB_WARMBOOT`.
    boot: Option<[Option<usize>; 3]>,
    /// The reference current of the LED driver is there at this time.
    wake: Option<Ns>,
    /// Pads whose output moved, kept to avoid allocating.
    moved: Vec<u32>,
}

impl User {
    pub fn new(design: Design, oscillator_hz: [u64; 2], pins: &Pins, warm_boot: bool) -> Self {
        let clocks = clockwork::of(&design, oscillator_hz);
        let plls = design.plls().map(|port| Settings::new(&port.cell)).collect();
        let remarks = clockwork::remarks(&design);
        let words = design.engine.watched_words().len();
        let mut meanings = vec![Meaning::Nothing; words * 64];
        for (index, pad) in design.pads.iter().enumerate().filter(|(_, p)| p.is_output) {
            meanings[pad.output] = Meaning::Pad(index as u32);
            meanings[pad.enable] = Meaning::Pad(index as u32);
        }
        for wire in design.clocks.iter().flat_map(|c| c.on) {
            meanings[wire] = Meaning::Clock;
        }
        let place: Vec<Option<usize>> = design.pads.iter().map(|p| pins.find(p.pio)).collect();
        let mut pad_of = vec![None; pins.pads.len()];
        for (index, place) in place.iter().enumerate() {
            if let Some(place) = place {
                pad_of[*place] = Some(index as u32);
            }
        }
        let mut lamp = None;
        let mut boot = None;
        for port in &design.specials {
            let meaning = match port.cell.kind {
                "PLL" => Meaning::Clock,
                "RGBA_DRV" => {
                    let half = if port.cell.is_set("CURRENT_MODE") { 0.5 } else { 1.0 };
                    let names = ["RGB0", "RGB1", "RGB2"];
                    let cell = design.device.cells.iter().find(|c| c.kind == port.cell.kind);
                    lamp = Some(Lamp {
                        current: port.input("CURREN"),
                        enable: port.input("RGBLEDEN"),
                        pwm: names.map(|name| port.input(&format!("{name}PWM"))),
                        pads: names.map(|name| {
                            let pad = cell?.port(name)?;
                            pins.find(crate::chipdb::Pio { x: pad.x, y: pad.y, z: pad.at.parse().ok()? })
                        }),
                        // every bit of the setting is 4 mA more
                        amps: names
                            .map(|name| f64::from(port.cell.number(&format!("{name}_CURRENT")).count_ones()) * 4e-3 * half),
                        since: None,
                    });
                    Meaning::Lamp
                }
                "WARMBOOT" if warm_boot => {
                    boot = Some(["BOOT", "S0", "S1"].map(|name| port.input(name)));
                    Meaning::WarmBoot
                }
                _ => Meaning::Nothing,
            };
            for (_, wire) in &port.inputs {
                meanings[*wire] = meaning;
            }
        }
        // the other way round, so that the first look finds everything changed
        let seen = design.engine.watched_words().iter().map(|word| !word).collect();
        Self { design, clocks, plls, remarks, meanings, seen, place, pad_of, lamp, boot, wake: None, moved: Vec::new() }
    }

    /// The pads come alive.
    pub fn start(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) {
        for (index, pad) in self.design.pads.iter().enumerate() {
            let pull = pad.pull_up.map_or(Pull::Open, Pull::Up);
            match self.place[index] {
                Some(place) if !pad.is_output => pins.set(board, place, pull),
                Some(_) => {}
                // no pin on this package: nothing but its own pull-up
                None => self.design.engine.set(pad.input, pad.pull_up.is_some()),
            }
        }
        for (place, pad) in self.pad_of.iter().enumerate() {
            if pad.is_none() {
                pins.set(board, place, Pull::Open);
            }
        }
        self.show(now, pins, board);
        self.clocks.update(&mut self.design.engine, now);
        for (place, pad) in pins.pads.iter().enumerate() {
            self.hear(place, pad.level);
            self.clock(now, place, board.clock(pad.pin), pad.level);
        }
        self.show(now, pins, board);
    }

    /// The board moved a pad of the package.
    pub fn hear(&mut self, place: usize, level: Level) {
        let Some(pad) = self.pad_of[place] else { return };
        let input = self.design.pads[pad as usize].input;
        // a clock comes as such; if somebody else asked for its edges they arrive here too
        if self.clocks.beat(input).is_some() {
            return;
        }
        match level {
            Level::High => self.design.engine.set(input, true),
            Level::Low => self.design.engine.set(input, false),
            // the input keeps what it had, which is as good as any guess
            Level::Floating => {}
        }
    }
    /// A clock that runs by itself arrives at a pad, changes, or ends.
    /// `level` is that of the pad when it has ended.
    pub fn clock(&mut self, now: Ns, place: usize, clock: Option<Clock>, level: Level) {
        let Some(pad) = self.pad_of[place] else { return };
        let input = self.design.pads[pad as usize].input;
        let beat = clock.map(Beat::of);
        if self.clocks.beat(input) != beat {
            self.clocks.set_beat(&mut self.design.engine, input, beat, now);
            self.clocks.update(&mut self.design.engine, now);
            self.hear(place, level);
        }
    }

    /// Lets the clocks run until `until` or the first change that somebody outside sees. Returns that time.
    #[inline]
    pub fn run(&mut self, until: Ns) -> Ns {
        self.clocks.run(&mut self.design.engine, until)
    }

    fn watched(&self, wire: Option<usize>) -> bool {
        wire.is_some_and(|wire| self.design.engine.watched(wire))
    }

    /// Brings what changed inside to the pads. Returns the image that the design wants to boot.
    pub fn show(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) -> Option<u8> {
        let mut select = None;
        while self.design.engine.take_changed() {
            select = select.or(self.show_once(now, pins, board));
        }
        select
    }
    fn show_once(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) -> Option<u8> {
        let (mut clocks, mut lamp, mut boot) = (false, false, false);
        for (index, word) in self.design.engine.watched_words().iter().enumerate() {
            let mut changed = std::mem::replace(&mut self.seen[index], *word) ^ word;
            while changed != 0 {
                let wire = index << 6 | changed.trailing_zeros() as usize;
                changed &= changed - 1;
                match self.meanings[wire] {
                    Meaning::Pad(pad) if self.moved.last() != Some(&pad) => self.moved.push(pad),
                    Meaning::Clock => clocks = true,
                    Meaning::Lamp => lamp = true,
                    Meaning::WarmBoot => boot = true,
                    Meaning::Pad(_) | Meaning::Nothing => {}
                }
            }
        }
        // the bits of a colour or of an address move at the same moment
        board.together(|board| {
            while let Some(index) = self.moved.pop() {
                let pad = &self.design.pads[index as usize];
                let Some(place) = self.place[index as usize] else {
                    // without a pin the pad still hears itself
                    if self.design.engine.watched(pad.enable) {
                        let (input, level) = (pad.input, self.design.engine.watched(pad.output));
                        self.design.engine.set(input, level);
                    }
                    continue;
                };
                let pull = match (self.design.engine.watched(pad.enable), self.design.engine.watched(pad.output)) {
                    (false, _) => pad.pull_up.map_or(Pull::Open, Pull::Up),
                    (true, true) => Pull::High,
                    (true, false) => Pull::Low,
                };
                pins.set(board, place, pull);
            }
        });
        if clocks {
            self.clocks.update(&mut self.design.engine, now);
        }
        if lamp {
            self.light(now, pins, board);
        }
        let [go, low, high] = self.boot.filter(|_| boot)?;
        self.watched(go).then(|| u8::from(self.watched(low)) | u8::from(self.watched(high)) << 1)
    }

    fn light(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) {
        let on = |wire: Option<usize>| wire.is_some_and(|wire| self.design.engine.watched(wire));
        let Some(lamp) = &mut self.lamp else { return };
        if on(lamp.current) != lamp.since.is_some() {
            lamp.since = on(lamp.current).then_some(now);
            self.wake = lamp.since.map(|since| since + LED_START);
        }
        let ready = lamp.since.is_some_and(|since| now >= since + LED_START) && on(lamp.enable);
        for index in 0..3 {
            // without a current the pad belongs to its IO block
            let Some(pad) = lamp.pads[index].filter(|_| lamp.amps[index] > 0.0) else { continue };
            let pull = if ready && on(lamp.pwm[index]) { Pull::Sink(lamp.amps[index]) } else { Pull::Open };
            pins.set(board, pad, pull);
        }
    }

    /// When something happens by itself other than a clock edge.
    pub fn due(&self) -> Option<Ns> {
        self.wake
    }
    pub fn step(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) {
        if self.wake.is_some_and(|at| at <= now) {
            self.wake = None;
            self.light(now, pins, board);
        }
    }

    /// What there is to tell about the clocks since the last time.
    pub fn take_remarks(&mut self) -> Vec<Remark> {
        let attempts = std::mem::take(&mut self.clocks.attempts);
        let outside = attempts.into_iter().filter_map(|(index, hertz)| self.plls.get(index)?.judge(hertz));
        self.remarks.extend(outside);
        std::mem::take(&mut self.remarks)
    }

    /// Pads of the package that the design uses.
    pub fn used(&self) -> impl Iterator<Item = (usize, &crate::design::Pad)> {
        self.place.iter().zip(&self.design.pads).filter_map(|(place, pad)| Some(((*place)?, pad)))
    }
}
