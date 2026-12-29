//! `Sdram`: synchronous dynamic memory with single data rate and 16 bits, four banks. Written from the data sheet of the
//! Winbond W9825G6KH; the numbers that differ between parts come from the library entry.
//!
//! A clock that is announced makes no edges here. Between two changes of its inputs a memory that is not in the middle of a
//! burst does the same at every edge, namely nothing, so edges are only gone through when something has changed.
mod array;

use array::{Array, Command, Fault, Sample, Shape};
use board::{Clock, Ctx, Kind, Level, Model, Ns, Part, PartSpec, PinId, Severity, Story};
use kit::electrical::MS;
use serde_json::{Value, json};

const EDGE_TIMER: u32 = 1;
const OUTPUT_TIMER: u32 = 2;
const REFRESH_TIMER: u32 = 3;
/// "After power up, an initial pause of 200 us is required" (section 7.1).
const PAUSE: Ns = 200_000;
/// Edge times are rounded to nanoseconds.
const ROUNDING: Ns = 1;

/// Inputs as bits of a word: control lines first, then address, banks, masks and data.
const CKE: u32 = 0;
/// So many commands while the clock enable is low are meant for the chip; a single one may come from pins that move one after the other.
const DEAF: u32 = 8;
const CONTROL: [&str; 5] = ["CKE", "CS", "RAS", "CAS", "WE"];
const ADDRESS: u32 = 5;
const BANK: u32 = 18;
const MASK: u32 = 20;
const DATA: u32 = 22;

/// Figures of the library entry; times in ns.
struct Figures {
    shape: Shape,
    supply: [f64; 2],
    /// Shortest period with a latency of 2 and of 3.
    period: [f64; 2],
    /// Clock to output, for both latencies.
    access: [f64; 2],
    activate_to_access: Ns,
    precharge_to_activate: Ns,
    activate_to_precharge: Ns,
    activate_to_activate: Ns,
    /// All rows must be refreshed within this time.
    refresh: Ns,
    refreshes: u32,
}

impl Figures {
    fn of(spec: &PartSpec) -> Self {
        let pair = |key: &str, usual: [f64; 2]| {
            let number = |index: usize| spec.params.get(key)?.get(index)?.as_f64();
            number(0).zip(number(1)).map_or(usual, |(a, b)| [a, b])
        };
        let time = |key: &str, usual: f64| spec.param_f64(key, usual).max(0.0) as Ns;
        let count = |key: &str, usual: f64| (spec.param_f64(key, usual).max(1.0) as u32).next_power_of_two();
        Self {
            shape: Shape { rows: count("rows", 8192.0), columns: count("columns", 512.0).min(4096) },
            supply: pair("supply", [3.0, 3.6]),
            period: pair("clock_ns", [7.5, 6.0]),
            access: pair("access_ns", [6.0, 5.0]),
            activate_to_access: time("trcd_ns", 15.0),
            precharge_to_activate: time("trp_ns", 15.0),
            activate_to_precharge: time("tras_ns", 42.0),
            activate_to_activate: time("trc_ns", 60.0),
            refresh: time("refresh_ms", 64.0) * MS,
            refreshes: spec.param_f64("refreshes", 8192.0) as u32,
        }
    }
}

struct Pins {
    clock: PinId,
    vdd: PinId,
    data: [Option<PinId>; 16],
    /// First pin of the part, and the bit in `inputs` for each pin after it.
    first: u32,
    bit: Vec<Option<u8>>,
}

pub struct Sdram {
    figures: Figures,
    pins: Option<Pins>,
    array: Array,
    clock: Option<Clock>,
    /// Edges of the announced clock that are over.
    past: u64,
    /// Levels of all inputs now, those from before `changed`, and when that was.
    inputs: u64,
    before: u64,
    changed: Ns,
    was_enabled: bool,
    /// Commands in a row while the clock enable was low.
    deaf_to: u32,
    timer: bool,
    /// What the outputs show, and what they will show next.
    shown: Option<(u16, u8)>,
    next: Option<(u16, u8)>,
    powered_at: Ns,
    /// When each bank was last activated and precharged.
    activated: [Option<Ns>; 4],
    precharged: [Option<Ns>; 4],
    /// Refreshes since the last look, and in all.
    refreshes: u32,
    counts: [u64; 3],
    self_refresh: bool,
    has_data: bool,
}

impl Sdram {
    pub fn new(spec: &PartSpec) -> Self {
        let figures = Figures::of(spec);
        Self {
            array: Array::new(figures.shape),
            figures,
            pins: None,
            clock: None,
            past: 0,
            inputs: 0,
            before: 0,
            changed: 0,
            was_enabled: false,
            deaf_to: 0,
            timer: false,
            shown: None,
            next: None,
            powered_at: 0,
            activated: [None; 4],
            precharged: [None; 4],
            refreshes: 0,
            counts: [0; 3],
            self_refresh: false,
            has_data: false,
        }
    }

    // ---- the clock -----------------------------------------------------------------------------------------
    /// Goes through the edges up to and including `until`. They take what was there before an input that moved at the same
    /// moment: whoever moves it does so after the edge.
    fn catch_up(&mut self, ctx: &mut Ctx, until: Ns) {
        let Some(clock) = self.clock else { return };
        let edges = clock.edges_until(until);
        while self.past < edges {
            let index = self.past;
            let at = clock.edge(index);
            let inputs = if at <= self.changed { self.before } else { self.inputs };
            // without a command and without a burst every further edge is like this one
            let is_idle = self.is_idle(inputs) && (at > self.changed || self.changed > until);
            self.past = if is_idle { edges } else { index + 1 };
            if !is_idle && index.is_multiple_of(2) == clock.rising {
                self.edge(ctx, at, inputs);
            }
        }
    }
    fn is_idle(&self, inputs: u64) -> bool {
        !self.array.is_busy()
            && self.next.is_none()
            && self.shown.is_none()
            && self.was_enabled == (inputs >> CKE & 1 == 1)
            && Command::of(control(inputs)) == Command::Nothing
    }
    /// While something is under way each edge has a timer.
    fn arm(&mut self, ctx: &mut Ctx) {
        let Some(clock) = self.clock.filter(|_| !self.timer && !self.is_idle(self.inputs)) else { return };
        self.timer = true;
        let at = clock.edge(self.past);
        ctx.after(at.saturating_sub(ctx.now()), EDGE_TIMER);
    }

    /// A rising edge with these inputs.
    fn edge(&mut self, ctx: &mut Ctx, at: Ns, inputs: u64) {
        // "CKEn-1 is the input level one clock cycle before the command"
        let enabled = inputs >> CKE & 1 == 1;
        let was_enabled = std::mem::replace(&mut self.was_enabled, enabled);
        if !was_enabled {
            self.self_refresh &= !enabled;
            if enabled {
                self.deaf_to = 0;
            } else if Command::of(control(inputs)) != Command::Nothing {
                self.deaf_to += 1;
                if self.deaf_to == DEAF {
                    let name = ctx.reference();
                    ctx.report(Severity::Error, Kind::Silent, &[&name], || {
                        format!("{name} is addressed, but it does not listen, because its clock enable is low")
                    });
                }
            }
            return;
        }
        let field = |from: u32, bits: u32| (inputs >> from & ((1 << bits) - 1)) as u32;
        let sample = Sample {
            command: Command::of(control(inputs)),
            bank: field(BANK, 2) as usize,
            address: field(ADDRESS, 13),
            mask: field(MASK, 2) as u8,
            data: (inputs >> DATA) as u16,
        };
        if sample.command != Command::Nothing {
            self.judge(ctx, at, &sample);
        }
        if sample.command == Command::Refresh && !enabled {
            self.self_refresh = true;
        }
        let mut faults = Vec::new();
        let out = self.array.edge(&sample, |fault| faults.push(fault));
        for fault in faults {
            report(ctx, fault);
        }
        if out != self.next || out != self.shown {
            self.next = out;
            let latency = self.array.mode.map_or(3, |mode| mode.latency);
            let access = self.figures.access[usize::from(latency > 2)].round() as Ns;
            ctx.after((at + access).saturating_sub(ctx.now()), OUTPUT_TIMER);
        }
    }

    // ---- timing --------------------------------------------------------------------------------------------
    fn judge(&mut self, ctx: &mut Ctx, at: Ns, sample: &Sample) {
        let bank = sample.bank & 3;
        let figures = &self.figures;
        let mut early = Vec::new();
        let mut check = |since: Option<Ns>, least: Ns, what: &'static str| {
            if let Some(since) = since.filter(|since| at + ROUNDING < since + least) {
                early.push((what, at - since, least));
            }
        };
        match sample.command {
            Command::Activate => {
                check(self.precharged[bank], figures.precharge_to_activate, "tRP, from precharge to activate");
                check(self.activated[bank], figures.activate_to_activate, "tRC, from activate to activate");
                self.activated[bank] = Some(at);
            }
            Command::Read | Command::Write => {
                check(self.activated[bank], figures.activate_to_access, "tRCD, from activate to read or write");
                self.counts[usize::from(sample.command == Command::Write)] += 1;
                self.has_data |= sample.command == Command::Write;
            }
            Command::Precharge => {
                for index in (0..4).filter(|index| sample.address >> 10 & 1 == 1 || *index == bank) {
                    if self.array.open_rows()[index].is_some() {
                        check(self.activated[index], figures.activate_to_precharge, "tRAS, from activate to precharge");
                    }
                    self.precharged[index] = Some(at);
                }
            }
            Command::Refresh => {
                self.refreshes += 1;
                self.counts[2] += 1;
            }
            Command::Mode | Command::Stop | Command::Nothing => {}
        }
        let name = ctx.reference();
        for (what, was, least) in early {
            ctx.report(Severity::Error, Kind::Signal, &[&name, "timing"], || {
                Story::new(format!("{name} gets commands faster than its data sheet allows: the data may be wrong"))
                    .shows(what, format!("{was} ns"))
                    .shows("at least", format!("{least} ns"))
            });
        }
        if at < self.powered_at + PAUSE {
            ctx.report(Severity::Warning, Kind::Signal, &[&name, "power-up"], || {
                Story::new(format!("{name} gets commands before it has started up"))
                    .shows("after power-up", format!("{} us", (at - self.powered_at) / 1_000))
                    .shows("needs", format!("{} us", PAUSE / 1_000))
            });
        }
    }
    fn judge_clock(&self, ctx: &mut Ctx) {
        let Some((clock, mode)) = self.clock.zip(self.array.mode) else { return };
        let (period, least) = (1e9 / clock.hz(), self.figures.period[usize::from(mode.latency > 2)]);
        if period < least * 0.999 {
            let name = ctx.reference();
            ctx.report(Severity::Error, Kind::Limits, &[&name], || {
                Story::new(format!("the clock of {name} is too fast for its CAS latency"))
                    .shows("clock", format!("{:.1} MHz", clock.hz() / 1e6))
                    .shows("at most", format!("{:.1} MHz with a latency of {}", 1e3 / least, mode.latency))
            });
        }
    }

    // ---- outputs -------------------------------------------------------------------------------------------
    fn show(&mut self, ctx: &mut Ctx) {
        let Some(pins) = &self.pins else { return };
        let level = |out: Option<(u16, u8)>, bit: usize| {
            out.filter(|(_, mask)| mask >> (bit / 8) & 1 == 0).map(|(word, _)| word >> bit & 1 == 1)
        };
        for (bit, pin) in pins.data.iter().enumerate() {
            let (old, new) = (level(self.shown, bit), level(self.next, bit));
            let Some(pin) = pin.filter(|_| old != new) else { continue };
            match new {
                Some(high) => ctx.drive_logic(pin, high),
                None => ctx.release(pin),
            }
        }
        self.shown = self.next;
    }
}

/// CS, RAS, CAS and WE.
fn control(inputs: u64) -> [bool; 4] {
    std::array::from_fn(|i| inputs >> (CKE + 1 + i as u32) & 1 == 1)
}

fn report(ctx: &mut Ctx, fault: Fault) {
    let name = ctx.reference();
    // with a word each, so that one does not hide the others
    let (about, what) = match fault {
        Fault::Closed => ("closed row", "reads or writes a bank that has no open row".to_string()),
        Fault::Open => ("open row", "opens a row in a bank that still has one open".to_string()),
        Fault::Busy => ("busy", "refreshes it or sets its mode while a row is open".to_string()),
        Fault::NoMode => ("mode", "reads or writes before its mode register has been set".to_string()),
        Fault::BadMode(value) => ("mode", format!("reads or writes in a mode that it does not have, {value:03X}")),
    };
    ctx.report(Severity::Error, Kind::Signal, &[&name, about], || format!("the controller of {name} {what}"));
}

impl Part for Sdram {
    fn start(&mut self, ctx: &mut Ctx) {
        let (Some(clock), Some(vdd), Some(vss)) = (ctx.pin("CLK"), ctx.pin("VDD"), ctx.pin("VSS")) else {
            let name = ctx.reference();
            ctx.report(Severity::Error, Kind::Library, &[&name], || format!("{name}: supply or clock pins are not identified"));
            return;
        };
        ctx.require_power(vdd, vss, self.figures.supply[0], self.figures.supply[1]);
        let mut wires: Vec<(PinId, u32)> = Vec::new();
        let mut add = |name: &str, bit: u32| {
            let pin = ctx.pin(name);
            wires.extend(pin.map(|pin| (pin, bit)));
            pin
        };
        for (index, name) in CONTROL.iter().enumerate() {
            add(name, CKE + index as u32);
        }
        for index in 0..13 {
            add(&format!("A{index}"), ADDRESS + index);
        }
        add("BA0", BANK);
        add("BA1", BANK + 1);
        add("LDQM", MASK);
        add("UDQM", MASK + 1);
        let data = std::array::from_fn(|index| add(&format!("DQ{index}"), DATA + index as u32));
        let first = wires.iter().map(|wire| wire.0.0).chain([clock.0]).min().unwrap_or(0);
        let last = wires.iter().map(|wire| wire.0.0).chain([clock.0]).max().unwrap_or(0);
        let mut bit = vec![None; (last - first + 1) as usize];
        for (pin, place) in &wires {
            bit[(pin.0 - first) as usize] = Some(*place as u8);
        }
        // section 9.2: 0.8 V and 2.0 V
        for (pin, _) in wires.iter().chain([&(clock, 0)]) {
            ctx.set_thresholds(*pin, 0.8, 2.0);
        }
        self.pins = Some(Pins { clock, vdd, data, first, bit });
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        let Some(pins) = &self.pins else { return };
        // nothing survives without power
        self.array = Array::new(self.figures.shape);
        (self.shown, self.next, self.clock, self.timer) = (None, None, None, false);
        (self.activated, self.precharged, self.has_data) = ([None; 4], [None; 4], false);
        ctx.cancel(EDGE_TIMER);
        ctx.cancel(OUTPUT_TIMER);
        ctx.cancel(REFRESH_TIMER);
        for pin in pins.data.into_iter().flatten() {
            ctx.release(pin);
        }
        if on {
            self.powered_at = ctx.now();
            let io = ctx.volts(pins.vdd).unwrap_or(3.3);
            ctx.set_io(io, 0.8, 2.0);
            self.inputs = 0;
            for (index, bit) in pins.bit.iter().enumerate() {
                if let Some(bit) = bit {
                    self.inputs |= u64::from(ctx.level(PinId(pins.first + index as u32)) == Level::High) << bit;
                }
            }
            (self.before, self.changed) = (self.inputs, ctx.now());
            self.refreshes = 0;
            ctx.after(self.figures.refresh, REFRESH_TIMER);
        }
    }

    fn on_clock(&mut self, ctx: &mut Ctx, pin: PinId, clock: Option<&Clock>) {
        if self.pins.as_ref().is_none_or(|pins| pins.clock != pin) {
            return;
        }
        let at = ctx.at();
        self.catch_up(ctx, at);
        self.clock = clock.copied();
        self.past = clock.map_or(0, |clock| clock.edges_until(at.saturating_sub(1)));
        ctx.cancel(EDGE_TIMER);
        self.timer = false;
        self.judge_clock(ctx);
        self.arm(ctx);
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        let at = ctx.at();
        let Some(pins) = &self.pins else { return };
        if pin == pins.clock {
            // a clock that comes edge by edge
            if level == Level::High && self.clock.is_none() {
                let inputs = if at <= self.changed { self.before } else { self.inputs };
                self.edge(ctx, at, inputs);
            }
            return;
        }
        let Some(bit) = pin.0.checked_sub(pins.first).and_then(|index| pins.bit.get(index as usize)).copied().flatten() else {
            return;
        };
        if level == Level::Floating {
            return;
        }
        self.catch_up(ctx, at);
        if at != self.changed {
            (self.before, self.changed) = (self.inputs, at);
        }
        self.inputs = self.inputs & !(1 << bit) | u64::from(level == Level::High) << bit;
        self.arm(ctx);
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        match token {
            EDGE_TIMER => {
                self.timer = false;
                // inputs that move at this very moment may still come, and count for the next edge
                let now = ctx.at();
                self.catch_up(ctx, now);
                self.arm(ctx);
            }
            OUTPUT_TIMER => self.show(ctx),
            _ => {
                ctx.after(self.figures.refresh, REFRESH_TIMER);
                let count = std::mem::take(&mut self.refreshes);
                let needed = self.figures.refreshes;
                // a controller may start late and count a little differently
                if self.has_data && !self.self_refresh && count < needed / 10 * 9 {
                    let name = ctx.reference();
                    let milliseconds = self.figures.refresh / MS;
                    ctx.report(Severity::Error, Kind::Signal, &[&name, "refresh"], || {
                        Story::new(format!("{name} is refreshed too seldom: a real one would lose its contents"))
                            .shows("refreshes", format!("{count} in {milliseconds} ms"))
                            .shows("needs", format!("{needed} in {milliseconds} ms"))
                    });
                }
                self.judge_clock(ctx);
            }
        }
    }

    fn describe(&self) -> Value {
        let mode = self.array.mode.map(|mode| {
            json!({
                "burst": mode.length, "cas_latency": mode.latency, "interleaved": mode.interleaved,
                "single_writes": mode.single_writes,
            })
        });
        json!({
            "clock_mhz": self.clock.map(|clock| (clock.hz() / 1e4).round() / 100.0),
            "mode": mode,
            "open_rows": self.array.open_rows(),
            "reads": self.counts[0], "writes": self.counts[1], "refreshes": self.counts[2],
            "rows_used": self.array.rows_used(),
            "self_refresh": self.self_refresh,
            "leaves_out": "loss of contents without refresh, supply current, setup and hold times",
        })
    }
}

pub const SDRAM: Model = Model {
    name: "Sdram",
    roles: &[
        "CLK", "CKE", "CS", "RAS", "CAS", "WE", "BA0", "BA1", "A0", "A1", "A2", "A3", "A4", "A5", "A6", "A7", "A8", "A9", "A10",
        "A11", "A12", "DQ0", "DQ1", "DQ2", "DQ3", "DQ4", "DQ5", "DQ6", "DQ7", "DQ8", "DQ9", "DQ10", "DQ11", "DQ12", "DQ13",
        "DQ14", "DQ15", "LDQM", "UDQM", "VDD", "VDDQ", "VSS", "VSSQ", "NC",
    ],
    required: &["CLK", "CS", "RAS", "CAS", "WE", "VDD", "VSS"],
    supplies: &[("VDD", "VSS"), ("VDDQ", "VSSQ")],
    ..Model::CHIP
};

board::module! { parts: { &SDRAM => |spec| Some(Box::new(Sdram::new(spec))) } }
