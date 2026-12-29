//! Logic chips: gates, buffers, decoders, multiplexers, latches, flip-flops, shift registers and counters.
//!
//! There is one model for all of them. What a chip does is written in its entry in `library/logic/` the way its
//! datasheet writes it, as function tables; what its pins need and deliver comes from the entry of its family.
use crate::passive::Junction;
use board::{Clock, Ctx, Kind, Level, Ns, Part, PartSpec, PinId, SerialByte, Severity, Story, Wave};
use library::logic::{Out, Row};
use library::{Cell as CellText, Library};
use serde_json::{Map, Value, json};
use std::rc::Rc;

/// Time a floating or half-way input gets before it is reported: firmware has to set up its pins first.
const PATIENCE: Ns = 1_000_000_000;
/// SN74HC14 datasheet: 1.6 V and 2.5 V typical at 4.5 V, as shares of the supply.
const SCHMITT: [f64; 2] = [0.36, 0.56];
/// The diode between an input and the supply in a family without `input_max`: SN74HC08 datasheet, absolute maximum
/// ratings: it starts to conduct 0.5 V above the supply and takes 20 mA. On the way to them it rises by about half a volt.
const CLAMP_VOLTS: f64 = 0.5;
const CLAMP_OHMS: f64 = 25.0;
/// So much current for so long is no accident of switching on.
const CLAMP_AMPS: f64 = 10e-6;
const CLAMP_TIME: Ns = 10_000_000;
/// Steps until everything inside a chip has followed an input. A 12-stage ripple counter needs 12.
const STEPS_MAX: usize = 64;

/// What a family needs and delivers, from its entry in `library/logic/families/`.
#[derive(Debug, Clone)]
struct Family {
    /// Recommended supply range.
    supply: [f64; 2],
    levels: Vec<Levels>,
    /// Typical thresholds of its Schmitt trigger inputs, where they do not follow the supply.
    schmitt: Option<[f64; 2]>,
    /// Output resistance: how far the output gives way per ampere.
    ohms: f64,
    /// A TTL output stays this far below the supply when high.
    high_drop: f64,
    /// Inputs take this many volts whatever the supply is. Without it they take the supply plus 0.5 V.
    input_max: Option<f64>,
    open_input: OpenInput,
}

/// Input thresholds for supplies of `from` volts and more: highest low and lowest high.
#[derive(Debug, Clone)]
struct Levels {
    from: f64,
    range: [f64; 2],
    /// The range is a share of the supply, not volts.
    share: bool,
}

/// What an input does that nothing drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenInput {
    Undefined,
    /// TTL
    High,
    /// Bus hold
    Hold,
}

impl Family {
    fn read(params: &Map<String, Value>) -> Self {
        let number = |key: &str| params.get(key).and_then(Value::as_f64);
        let pair = |value: Option<&Value>| {
            let list: Vec<f64> = value?.as_array()?.iter().filter_map(Value::as_f64).collect();
            <[f64; 2]>::try_from(list).ok()
        };
        let level = |entry: &Value| {
            let share = pair(entry.get("share"));
            let range = share.or_else(|| pair(entry.get("volts")))?;
            Some(Levels { from: entry.get("from").and_then(Value::as_f64).unwrap_or(0.0), range, share: share.is_some() })
        };
        Self {
            supply: pair(params.get("supply")).unwrap_or([2.0, 5.5]),
            levels: params.get("levels").and_then(Value::as_array).into_iter().flatten().filter_map(level).collect(),
            schmitt: pair(params.get("schmitt_volts")),
            ohms: number("ohms").unwrap_or(40.0).max(1.0),
            high_drop: number("high_drop").unwrap_or(0.0),
            input_max: number("input_max"),
            open_input: match params.get("open_input").and_then(Value::as_str) {
                Some("high") => OpenInput::High,
                Some("hold") => OpenInput::Hold,
                _ => OpenInput::Undefined,
            },
        }
    }
}

// ---- cells, compiled --------------------------------------------------------------------------------------------

/// The rows of a function table, and which of them applies.
#[derive(Debug)]
struct Table {
    rows: Vec<Row>,
    inputs: usize,
    /// Number of the row by the levels now and before, side by side. Empty for a cell with many inputs, where the rows are searched.
    by_levels: Vec<u8>,
}

impl Table {
    /// Up to so many inputs the list is worth its place.
    const FEW: usize = 5;
    const NONE: usize = u8::MAX as usize;

    fn new(rows: Vec<Row>, inputs: usize) -> Self {
        let levels = if inputs <= Self::FEW && rows.len() < Self::NONE { 1 << (2 * inputs) } else { 0 };
        let row = |levels: u32| {
            let (now, before) = (levels >> inputs, levels & ((1 << inputs) - 1));
            rows.iter().position(|row| row.fits(now, before)).unwrap_or(Self::NONE) as u8
        };
        let by_levels = (0..levels).map(row).collect();
        Self { rows, inputs, by_levels }
    }
    fn row(&self, now: u32, before: u32) -> Option<&Row> {
        if self.by_levels.is_empty() {
            return self.rows.iter().find(|row| row.fits(now, before));
        }
        self.rows.get(usize::from(self.by_levels[(now << self.inputs | before) as usize]))
    }
}

#[derive(Debug)]
struct Cell {
    inputs: Vec<usize>,
    outputs: Vec<usize>,
    table: Rc<Table>,
    /// Inputs that act on an edge in some row.
    clocks: u32,
}

impl Cell {
    /// What an output does while the inputs rest: low, high, open, or `Keep` when it depends on the past.
    fn at_rest(&self, inputs: u32, output: usize) -> Out {
        let Some(row) = self.table.row(inputs, inputs) else { return Out::Keep };
        let level = |high| if high { Out::High } else { Out::Low };
        match row.outputs[output] {
            Out::Copy => level(inputs & row.data != 0),
            Out::Inverse => level(inputs & row.data == 0),
            Out::Toggle => Out::Keep,
            fixed => fixed,
        }
    }
}

struct Node {
    /// Starts with a dot inside the chip.
    name: String,
    /// `None` inside the chip, or when the symbol has no such pin.
    pin: Option<PinId>,
    /// Which of the two supplies it runs from.
    side: usize,
    is_input: bool,
    is_output: bool,
    /// Feeds a flip-flop, which needs every edge. The others pass clocks, characters and bursts on in one piece.
    by_edge: bool,
}

pub(crate) struct Logic {
    title: String,
    family: Family,
    text: Vec<CellText>,
    schmitt: bool,
    /// Pins called B... run from VCCB and all others from VCCA.
    two_supplies: bool,
    nodes: Vec<Node>,
    cells: Vec<Cell>,
    /// Pin id minus `first_pin` -> node
    first_pin: u32,
    node_of: Vec<Option<usize>>,
    supplies: Vec<(PinId, PinId)>,
    volts: [f64; 2],
    /// Diodes from the pins to the supply, in families that have them.
    clamps: Vec<Junction>,
    suspicious: bool,

    now: Vec<bool>,
    before: Vec<bool>,
    /// What each output drives; `None` is high impedance.
    driven: Vec<Option<bool>>,
    next: Vec<(usize, Option<bool>)>,
    /// Clocks that run by themselves at inputs, and what is passed on of them at outputs.
    clocks_in: Vec<(usize, Clock)>,
    clocks_out: Vec<(usize, Clock)>,
    /// Which cells look at a node, one bit for each. Only as long as there are no more than 64.
    users: Vec<u64>,
    /// Nodes that have moved within a step, and what the outputs drove before a byte.
    moved: Vec<usize>,
    was_driven: Vec<Option<bool>>,
    /// The pins that this clock moves.
    moves_with: Option<(usize, Vec<PinId>)>,
    fresh: bool,
    on: bool,
    waiting: bool,
}

/// A supply that has moved by this share is another one: thresholds are given in steps of a tenth of it.
const MOVED: f64 = 0.02;

const INSPECT: u32 = 0;
const CLAMPED: u32 = 1;

/// `None` when there is no function table for it.
pub(crate) fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    // a part from a schematic brings everything along; a test only says "HC" and "595"
    let from_library = || {
        let (family, function) = (spec.param_str("family", ""), spec.param_str("function", ""));
        let part = if family == "4000" { format!("CD{function}") } else { format!("74{family}{function}") };
        Library::built_in().ok()?.logic(&part)
    };
    let params = if spec.params.contains_key("cells") { spec.params.clone() } else { from_library()? };
    let flag = |key: &str| params.get(key).and_then(Value::as_bool).unwrap_or(false);
    Some(Box::new(Logic {
        title: params.get("chip").and_then(Value::as_str).unwrap_or(&spec.value).to_string(),
        family: Family::read(&params),
        text: serde_json::from_value(params.get("cells")?.clone()).ok()?,
        schmitt: flag("schmitt"),
        two_supplies: flag("two_supplies") || ["VCCA", "VCCB"].iter().all(|name| spec.pins.iter().any(|pin| pin.name == *name)),
        nodes: Vec::new(),
        cells: Vec::new(),
        first_pin: 0,
        node_of: Vec::new(),
        supplies: Vec::new(),
        volts: [0.0; 2],
        clamps: Vec::new(),
        suspicious: false,
        now: Vec::new(),
        before: Vec::new(),
        driven: Vec::new(),
        next: Vec::new(),
        clocks_in: Vec::new(),
        clocks_out: Vec::new(),
        users: Vec::new(),
        moved: Vec::new(),
        was_driven: Vec::new(),
        moves_with: None,
        fresh: true,
        on: false,
        waiting: false,
    }))
}

/// Puts the unit and bit letters into a pin name.
fn place(pattern: &str, unit: Option<char>, unit_before: char, bit: Option<char>) -> String {
    let mut name = String::with_capacity(pattern.len());
    for c in pattern.chars() {
        match c {
            '#' => name.extend(unit),
            '<' => name.push(unit_before),
            '*' => name.extend(bit),
            c => name.push(c),
        }
    }
    name
}

impl Logic {
    fn node(&mut self, ctx: &Ctx, name: String) -> usize {
        if let Some(index) = self.nodes.iter().position(|node| node.name == name) {
            return index;
        }
        let pin = if name.starts_with('.') { None } else { ctx.soldered_pin(&name) };
        let side = usize::from(self.two_supplies && name.trim_start_matches(|c: char| c.is_ascii_digit()).starts_with('B'));
        self.nodes.push(Node { name, pin, side, is_input: false, is_output: false, by_edge: false });
        self.nodes.len() - 1
    }

    fn build(&mut self, ctx: &Ctx) -> Result<(), String> {
        for text in &std::mem::take(&mut self.text) {
            let rows: Result<Vec<Row>, String> =
                text.rows.iter().map(|row| Row::parse(row, text.inputs.len(), text.outputs.len())).collect();
            let table = Rc::new(Table::new(rows?, text.inputs.len()));
            let clocks = table.rows.iter().fold(0, |all, row| all | row.rising | row.falling);
            let letters = |letters: &str| if letters.is_empty() { vec![None] } else { letters.chars().map(Some).collect() };
            let mut before = '0';
            for unit in letters(&text.units) {
                for bit in letters(&text.bits) {
                    let names =
                        |patterns: &[String]| -> Vec<String> { patterns.iter().map(|p| place(p, unit, before, bit)).collect() };
                    let (inputs, outputs) = (names(&text.inputs), names(&text.outputs));
                    // a chip with fewer gates, or a gate that was left out of the schematic
                    if !outputs.iter().any(|name| name.starts_with('.') || ctx.pin(name).is_some()) {
                        continue;
                    }
                    let inputs: Vec<usize> = inputs.into_iter().map(|name| self.node(ctx, name)).collect();
                    let outputs: Vec<usize> = outputs.into_iter().map(|name| self.node(ctx, name)).collect();
                    for node in &inputs {
                        self.nodes[*node].is_input = true;
                        self.nodes[*node].by_edge |= clocks != 0;
                    }
                    for node in &outputs {
                        self.nodes[*node].is_output = true;
                    }
                    self.cells.push(Cell { inputs, outputs, table: table.clone(), clocks });
                }
                before = unit.unwrap_or(before);
            }
        }
        let pins = self.nodes.iter().filter_map(|node| node.pin).map(|pin| pin.0);
        self.first_pin = pins.clone().min().unwrap_or(0);
        self.node_of = vec![None; pins.max().map_or(0, |last| (last - self.first_pin) as usize + 1)];
        for (index, node) in self.nodes.iter().enumerate() {
            if let Some(pin) = node.pin {
                self.node_of[(pin.0 - self.first_pin) as usize] = Some(index);
            }
        }
        let count = self.nodes.len();
        (self.now, self.before, self.driven) = (vec![false; count], vec![false; count], vec![None; count]);
        if self.cells.len() <= 64 {
            self.users = vec![0; count];
            for (at, cell) in self.cells.iter().enumerate() {
                cell.inputs.iter().for_each(|node| self.users[*node] |= 1 << at);
            }
        }
        Ok(())
    }

    fn node_at(&self, pin: PinId) -> Option<usize> {
        self.node_of.get(pin.0.checked_sub(self.first_pin)? as usize).copied().flatten()
    }

    /// Highest low and lowest high at an input on this side.
    fn thresholds(&self, side: usize) -> [f64; 2] {
        let supply = self.volts[side];
        let levels = self.family.levels.iter().rev().find(|levels| supply >= levels.from).or(self.family.levels.first());
        match levels {
            _ if self.schmitt => self.family.schmitt.unwrap_or(SCHMITT.map(|share| share * supply)),
            Some(levels) if levels.share => levels.range.map(|share| share * supply),
            Some(levels) => levels.range,
            None => [0.3 * supply, 0.7 * supply],
        }
    }

    /// Takes over the level at an input. An undefined one keeps the last good level, which for a Schmitt trigger is
    /// its hysteresis, and is looked at again later.
    fn read(&mut self, ctx: &mut Ctx, index: usize) {
        let Some(pin) = self.nodes[index].pin else { return };
        match ctx.level(pin) {
            Level::Low => self.now[index] = false,
            Level::High => self.now[index] = true,
            Level::Floating => {
                if self.family.open_input == OpenInput::High && ctx.volts(pin).is_none() {
                    self.now[index] = true;
                }
                if !std::mem::replace(&mut self.waiting, true) {
                    ctx.after(PATIENCE, INSPECT);
                }
            }
        }
    }

    fn bits(levels: &[bool], inputs: &[usize]) -> u32 {
        inputs.iter().enumerate().fold(0, |bits, (at, node)| bits | u32::from(levels[*node]) << at)
    }

    fn run(&mut self, ctx: &mut Ctx) {
        for _ in 0..STEPS_MAX {
            // every cell sees the levels from before this step, like flip-flops that share a clock
            for cell in &self.cells {
                let (now, before) = (Self::bits(&self.now, &cell.inputs), Self::bits(&self.before, &cell.inputs));
                if now == before && !self.fresh {
                    continue;
                }
                let Some(row) = cell.table.row(now, before) else { continue };
                for (out, node) in row.outputs.iter().zip(&cell.outputs) {
                    let level = Self::level(*out, self.driven[*node], now & row.data != 0);
                    self.next.push((*node, level));
                }
            }
            self.fresh = false;
            self.before.copy_from_slice(&self.now);
            let mut changed = false;
            let mut next = std::mem::take(&mut self.next);
            for (index, level) in next.drain(..) {
                if std::mem::replace(&mut self.driven[index], level) == level {
                    continue;
                }
                self.clocks_out.retain(|(output, _)| *output != index); // driving a pin ends its clock
                let node = &self.nodes[index];
                match node.pin {
                    Some(pin) => self.drive(ctx, pin, node.side, level),
                    None if node.name.starts_with('.') => (self.now[index], changed) = (level == Some(true), true),
                    None => {}
                }
            }
            self.next = next;
            if !changed {
                return;
            }
        }
    }

    /// The same for a change of one input within a byte: only the cells that it reaches, and the pins stay as they are until the end.
    /// `false` when it does not come to rest.
    fn step(&mut self, input: usize, level: bool) -> bool {
        if self.now[input] == level {
            return true;
        }
        self.now[input] = level;
        self.moved.clear();
        self.moved.push(input);
        for _ in 0..STEPS_MAX {
            let mut look = self.moved.iter().fold(0, |all, node| all | self.users[*node]);
            while look != 0 {
                let cell = &self.cells[look.trailing_zeros() as usize];
                look &= look - 1;
                let (now, before) = (Self::bits(&self.now, &cell.inputs), Self::bits(&self.before, &cell.inputs));
                let Some(row) = cell.table.row(now, before) else { continue };
                for (out, node) in row.outputs.iter().zip(&cell.outputs) {
                    let level = Self::level(*out, self.driven[*node], now & row.data != 0);
                    if level != self.driven[*node] {
                        self.next.push((*node, level));
                    }
                }
            }
            for node in self.moved.drain(..) {
                self.before[node] = self.now[node];
            }
            for (node, level) in self.next.drain(..) {
                self.driven[node] = level;
                if self.nodes[node].pin.is_none() && self.now[node] != (level == Some(true)) {
                    self.now[node] = level == Some(true);
                    self.moved.push(node);
                }
            }
            if self.moved.is_empty() {
                return true;
            }
        }
        false
    }

    /// Outputs that a clock can change: through flip-flops that it clocks itself and through everything without a clock.
    fn moved_by(&self, clock: usize) -> Vec<PinId> {
        let mut reached = vec![clock];
        let mut at = 0;
        while let Some(node) = reached.get(at).copied() {
            at += 1;
            for cell in &self.cells {
                let Some(place) = cell.inputs.iter().position(|input| *input == node) else { continue };
                if cell.clocks == 0 || cell.clocks & (1 << place) != 0 {
                    let new = cell.outputs.iter().filter(|output| !reached.contains(output));
                    let new: Vec<usize> = new.copied().collect();
                    reached.extend(new);
                }
            }
        }
        reached[1..].iter().filter_map(|node| self.nodes[*node].pin).collect()
    }

    /// What a row makes of an output that drives this now.
    fn level(out: Out, is: Option<bool>, data: bool) -> Option<bool> {
        let is = is.unwrap_or(false); // flip-flops start low
        match out {
            Out::Low => Some(false),
            Out::High => Some(true),
            Out::Open => None,
            Out::Keep => Some(is),
            Out::Toggle => Some(!is),
            Out::Copy => Some(data),
            Out::Inverse => Some(!data),
        }
    }

    /// Some row of the function table drives this output high.
    fn goes_high(&self, node: usize) -> bool {
        self.cells.iter().any(|cell| {
            let outputs = cell.outputs.iter().enumerate().filter(|(_, output)| **output == node);
            outputs.into_iter().any(|(at, _)| cell.table.rows.iter().any(|row| !matches!(row.outputs[at], Out::Low | Out::Open)))
        })
    }

    fn supply(&self, ctx: &Ctx, side: usize) -> f64 {
        let (supply, ground) = self.supplies[side];
        ctx.volts(supply).unwrap_or(0.0) - ctx.volts(ground).unwrap_or(0.0)
    }
    /// Thresholds and ratings as this supply is now.
    fn adapt(&mut self, ctx: &mut Ctx, side: usize) {
        self.volts[side] = self.supply(ctx, side);
        let [low, high] = self.thresholds(side);
        // with diodes the voltage may go up to where they carry the 20 mA that they are rated for
        let clamped = self.volts[side] + CLAMP_VOLTS + CLAMP_OHMS * 0.020;
        for pin in self.nodes.iter().filter(|node| node.side == side).filter_map(|node| node.pin) {
            ctx.set_thresholds(pin, low, high);
            ctx.limit_volts(pin, -0.5, self.family.input_max.unwrap_or(clamped));
        }
    }

    fn drive(&self, ctx: &mut Ctx, pin: PinId, side: usize, level: Option<bool>) {
        match level {
            Some(true) => ctx.drive(pin, self.volts[side] - self.family.high_drop, self.family.ohms),
            Some(false) => ctx.drive(pin, 0.0, self.family.ohms),
            None => ctx.release(pin),
        }
    }

    /// Brings the clocks at the outputs in line with those at the inputs and with what the other inputs let through.
    fn pass_clocks(&mut self, ctx: &mut Ctx) {
        // where two clocks meet the output is no clock any more: then every edge counts
        for cell in &self.cells {
            let clocked = |node: &&usize| self.clocks_in.iter().any(|(input, _)| input == *node);
            if cell.inputs.iter().filter(clocked).count() < 2 {
                continue;
            }
            for node in cell.inputs.iter().filter(clocked) {
                self.nodes[*node].by_edge = true;
                if let Some(pin) = self.nodes[*node].pin {
                    ctx.want_edges(pin, true);
                }
            }
        }
        self.clocks_in.retain(|(input, _)| !self.nodes[*input].by_edge);
        let pass = |(input, clock): &(usize, Clock)| {
            let clock = *clock;
            let followers = self.followers(*input).into_iter();
            followers.map(move |(output, opposite)| (output, Clock { rising: clock.rising != opposite, ..clock }))
        };
        let wanted: Vec<(usize, Clock)> = self.clocks_in.iter().flat_map(pass).collect();
        for (output, _) in self.clocks_out.iter().filter(|(output, _)| !wanted.iter().any(|(other, _)| other == output)) {
            if let Some(pin) = self.nodes[*output].pin {
                self.drive(ctx, pin, self.nodes[*output].side, self.driven[*output]);
            }
        }
        for (output, clock) in wanted.iter().filter(|clock| !self.clocks_out.contains(clock)) {
            if let Some(pin) = self.nodes[*output].pin {
                ctx.send_clock(pin, *clock);
            }
        }
        self.clocks_out = wanted;
    }

    /// Outputs that follow an input right now, for something that travels in one piece.
    fn followers_of(&self, pin: PinId) -> Vec<(PinId, bool)> {
        let Some(index) = self.node_at(pin).filter(|index| !self.nodes[*index].by_edge) else { return Vec::new() };
        self.followers(index).into_iter().filter_map(|(node, opposite)| self.nodes[node].pin.map(|pin| (pin, opposite))).collect()
    }
    /// Outputs that follow an input right now, and whether they are its opposite.
    fn followers(&self, index: usize) -> Vec<(usize, bool)> {
        let mut found = Vec::new();
        for cell in &self.cells {
            let Some(at) = cell.inputs.iter().position(|node| *node == index) else { continue };
            let inputs = Self::bits(&self.now, &cell.inputs) & !(1 << at);
            for (output, node) in cell.outputs.iter().enumerate() {
                let opposite = match (cell.at_rest(inputs, output), cell.at_rest(inputs | 1 << at, output)) {
                    // an open drain output counts as high: the pull-up does it
                    (Out::Low, Out::High | Out::Open) => false,
                    (Out::High | Out::Open, Out::Low) => true,
                    _ => continue,
                };
                found.push((*node, opposite));
            }
        }
        found
    }

    /// True if the level at this input makes a difference to an output that is connected.
    fn matters(&self, ctx: &Ctx, index: usize) -> bool {
        self.cells.iter().any(|cell| {
            let Some(at) = cell.inputs.iter().position(|node| *node == index) else { return false };
            let used =
                |node: &usize| self.nodes[*node].pin.map_or(self.nodes[*node].name.starts_with('.'), |pin| ctx.is_soldered(pin));
            if !cell.outputs.iter().any(used) {
                return false;
            }
            let inputs = Self::bits(&self.now, &cell.inputs);
            let differs = |output| cell.at_rest(inputs, output) != cell.at_rest(inputs ^ 1 << at, output);
            cell.clocks >> at & 1 == 1 || (0..cell.outputs.len()).any(differs)
        })
    }

    /// The supply of this side and the pins that feed it through their diodes.
    fn report_clamps(&self, ctx: &mut Ctx) {
        for (supply, _) in &self.supplies {
            let conducts = |diode: &&Junction| diode.on && diode.pins()[1] == *supply && diode.amps(ctx) > CLAMP_AMPS;
            let amps = |diode: &&Junction| diode.amps(ctx);
            let clamps = self.clamps.iter().filter(conducts);
            let Some(worst) = clamps.max_by(|a, b| amps(a).total_cmp(&amps(b))) else { continue };
            let [pin, _] = worst.pins();
            let (name, rail, label) = (ctx.reference(), ctx.net_name(*supply), ctx.pin_label(pin));
            let (signal, volts, amps) = (ctx.volts(pin), ctx.volts(*supply), worst.amps(ctx));
            ctx.report(Severity::Warning, Kind::Power, &[&name, &rail], || {
                Story::new(format!("{rail} is fed through a signal pin of {name}: the signal is higher than the supply"))
                    .volts(&rail, volts)
                    .volts(&label, signal)
                    .amps(format!("into {label}"), amps)
            });
        }
    }

    /// Reports inputs that nothing decides.
    fn inspect(&self, ctx: &mut Ctx) {
        for (index, node) in self.nodes.iter().enumerate() {
            let Some(pin) = node.pin.filter(|_| node.is_input) else { continue };
            if ctx.level(pin) != Level::Floating || self.driven[index].is_some() || !self.matters(ctx, index) {
                continue;
            }
            let (name, title, label, net) = (ctx.reference(), &self.title, ctx.pin_label(pin), ctx.net_name(pin));
            let supply = self.volts[node.side];
            let [low, high] = self.thresholds(node.side);
            match ctx.volts(pin) {
                None if self.family.open_input != OpenInput::Undefined => {}
                None => ctx.report(Severity::Warning, Kind::Level, &[&name, &label], || {
                    format!("{label} of the {title} floats ({net}): the output it decides changes at random")
                }),
                // between the thresholds of a Schmitt trigger the last level counts
                Some(_) if self.schmitt => {}
                Some(volts) => ctx.report(Severity::Warning, Kind::Level, &[&name, &label], || {
                    format!(
                        "{net} sits at {volts:.2} V, but {name} ({title}, supply {supply:.1} V) takes only {high:.2} V and more as \
                         high and {low:.2} V and less as low: {label} reads it at random"
                    )
                }),
            }
        }
    }
}

impl Part for Logic {
    fn start(&mut self, ctx: &mut Ctx) {
        let name = ctx.reference();
        if let Err(why) = self.build(ctx) {
            ctx.report(Severity::Error, Kind::Library, &[&name], || format!("the library entry of {name} is wrong: {why}"));
            self.cells.clear();
            return;
        }
        for node in &self.nodes {
            match node.pin.filter(|_| node.is_input) {
                Some(pin) if node.by_edge => ctx.want_edges(pin, true),
                Some(pin) => ctx.want_bits(pin, true),
                None => {}
            }
        }
        let wanted: &[&str] = if self.two_supplies { &["VCCA", "VCCB"] } else { &["VCC"] };
        let ground = ctx.soldered_pin("GND");
        for supply in wanted {
            if let (Some(supply), Some(ground)) = (ctx.soldered_pin(supply), ground) {
                ctx.require_power(supply, ground, self.family.supply[0] * 0.95, self.family.supply[1] * 1.05);
                self.supplies.push((supply, ground));
                ctx.watch_volts(supply);
            }
        }
        for (index, node) in self.nodes.iter().enumerate() {
            let (Some(pin), Some((supply, _))) = (node.pin, self.supplies.get(node.side)) else { continue };
            // an open drain output has no transistor to the supply
            if self.goes_high(index) {
                ctx.feed(pin, *supply);
            }
            if self.family.input_max.is_none() {
                self.clamps.push(Junction::new(ctx, pin, *supply, CLAMP_VOLTS, CLAMP_OHMS));
            }
        }
        if self.supplies.len() < wanted.len() {
            ctx.report(Severity::Error, Kind::Library, &[&name], || format!("{name}: supply pins are not identified"));
            self.cells.clear();
        }
    }

    fn is_electrical(&self) -> bool {
        self.family.input_max.is_none()
    }
    fn settle(&mut self, ctx: &mut Ctx) {
        self.clamps.iter_mut().for_each(|diode| diode.settle(ctx));
    }
    fn check(&mut self, ctx: &mut Ctx) {
        let conducts = self.clamps.iter().any(|diode| diode.on && diode.amps(ctx) > CLAMP_AMPS);
        if conducts && !std::mem::replace(&mut self.suspicious, true) {
            ctx.after(CLAMP_TIME, CLAMPED);
        }
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        self.on = on;
        ctx.cancel(INSPECT);
        self.waiting = false;
        self.driven.fill(None);
        self.clocks_in.clear(); // the board tells us again of those that run
        self.clocks_out.clear();
        if !on || self.supplies.is_empty() {
            return;
        }
        for side in 0..self.supplies.len() {
            self.adapt(ctx, side);
        }
        self.now.fill(false);
        for index in 0..self.nodes.len() {
            if self.nodes[index].is_input {
                self.read(ctx, index);
            }
        }
        self.before.copy_from_slice(&self.now);
        self.fresh = true;
        self.run(ctx);
    }

    /// A supply that somebody sets, or that rises slowly: thresholds and high levels go along.
    fn on_volts(&mut self, ctx: &mut Ctx, pin: PinId, _volts: Option<f64>) {
        let Some(side) = self.supplies.iter().position(|(supply, _)| *supply == pin).filter(|_| self.on) else { return };
        let was = self.volts[side];
        if (self.supply(ctx, side) - was).abs() < MOVED * was {
            return;
        }
        self.adapt(ctx, side);
        for index in 0..self.nodes.len() {
            let node = &self.nodes[index];
            if let (Some(pin), Some(true)) = (node.pin.filter(|_| node.side == side), self.driven[index]) {
                self.drive(ctx, pin, side, Some(true));
            }
        }
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, _level: Level) {
        let Some(index) = self.node_at(pin).filter(|index| self.nodes[*index].is_input) else { return };
        self.read(ctx, index);
        self.run(ctx);
        if !self.clocks_in.is_empty() {
            self.pass_clocks(ctx);
        }
    }

    fn takes_bits(&mut self, _ctx: &mut Ctx, clock: PinId, mode: u8, moving: &mut Vec<PinId>) -> bool {
        // the first byte after a change of the mode goes edge by edge
        let rests = self.now == self.before && self.clocks_in.is_empty() && !self.users.is_empty();
        let clock = self.node_at(clock).filter(|node| self.nodes[*node].by_edge && self.now[*node] == (mode & 2 != 0));
        let Some(clock) = clock.filter(|_| rests) else { return false };
        if self.moves_with.as_ref().is_none_or(|(known, _)| *known != clock) {
            self.moves_with = Some((clock, self.moved_by(clock)));
        }
        moving.extend(self.moves_with.iter().flat_map(|(_, pins)| pins));
        true
    }
    fn on_bits(&mut self, ctx: &mut Ctx, clock: PinId, data: &[(PinId, u8)], mode: u8, out: &mut Vec<(PinId, u8)>) {
        let Some(clock) = self.node_at(clock) else { return };
        let (idle, late) = (mode & 2 != 0, mode & 1 != 0);
        self.was_driven.clone_from(&self.driven);
        let first = out.len();
        out.extend(self.moves_with.iter().flat_map(|(_, pins)| pins).map(|pin| (*pin, 0)));
        let mut is_quiet = true;
        for bit in 0..8 {
            if late {
                is_quiet &= self.step(clock, !idle);
            }
            for (pin, bits) in data {
                if let Some(node) = self.node_at(*pin) {
                    is_quiet &= self.step(node, bits << bit & 0x80 != 0);
                }
            }
            for (pin, bits) in &mut out[first..] {
                let level = self.node_at(*pin).and_then(|node| self.driven[node]);
                *bits = *bits << 1 | u8::from(level != Some(false));
            }
            is_quiet &= self.step(clock, late == idle);
            if !late {
                is_quiet &= self.step(clock, idle);
            }
        }
        // the wires are at rest between the bytes
        for (pin, _) in data {
            if let Some(node) = self.node_at(*pin) {
                is_quiet &= self.step(node, ctx.level(*pin) == Level::High);
            }
        }
        if !is_quiet {
            self.fresh = true;
            self.run(ctx);
        }
        for index in 0..self.nodes.len() {
            let (node, level) = (&self.nodes[index], self.driven[index]);
            if let (Some(pin), true) = (node.pin, level != self.was_driven[index]) {
                self.drive(ctx, pin, node.side, level);
            }
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == CLAMPED {
            self.suspicious = false;
            return self.report_clamps(ctx);
        }
        self.waiting = false;
        self.inspect(ctx);
    }

    fn on_serial(&mut self, ctx: &mut Ctx, pin: PinId, byte: SerialByte) {
        for (output, opposite) in self.followers_of(pin) {
            ctx.send_serial(output, SerialByte { inverted: byte.inverted != opposite, ..byte });
        }
    }

    fn on_clock(&mut self, ctx: &mut Ctx, pin: PinId, clock: Option<&Clock>) {
        let Some(index) = self.node_at(pin).filter(|index| self.nodes[*index].is_input && !self.nodes[*index].by_edge) else {
            return;
        };
        self.clocks_in.retain(|(input, _)| *input != index);
        self.clocks_in.extend(clock.map(|clock| (index, *clock)));
        self.pass_clocks(ctx);
    }

    fn on_wave(&mut self, ctx: &mut Ctx, pin: PinId, wave: &Rc<Wave>) {
        for (output, opposite) in self.followers_of(pin) {
            let mut wave = Wave::clone(wave);
            wave.idle_high ^= opposite;
            wave.edges.iter_mut().for_each(|(_, level)| *level ^= opposite);
            ctx.send_wave(output, wave);
        }
    }

    fn describe(&self) -> Value {
        let word = |level: bool| if level { "high" } else { "low" };
        let mut inputs = Map::new();
        let mut outputs = Map::new();
        for (index, node) in self.nodes.iter().enumerate().filter(|(_, node)| node.pin.is_some()) {
            if node.is_input && self.driven[index].is_none() {
                inputs.insert(node.name.clone(), word(self.now[index]).into());
            }
            if node.is_output {
                let level = self.driven[index].map_or("open", word);
                outputs.insert(node.name.clone(), if self.on { level.into() } else { "off".into() });
            }
        }
        json!({
            "chip": self.title, "inputs": inputs, "outputs": outputs,
            "leaves_out": "delays, setup and hold times, maximum clock, supply current. Flip-flops start low, in a real chip \
                           at random",
        })
    }
}
