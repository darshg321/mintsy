//! The design as gates, flip-flops and blocks. It starts from the pads and goes backwards from input to output, so whatever
//! leads nowhere is never looked at.
//!
//! What the cells do is from the simulation models of Yosys (`techlibs/lattice/common_sim.vh`) and the ECP5 guides of Lattice.
use crate::bitstream::Image;
use crate::cells::{Cell, LUTRAM_WIDTH};
use crate::cram::{Group, Settings};
use crate::database::{Database, Device, Name, Pio, database};
use crate::io::PadPort;
use crate::routes::{Net, Routes};
use board::Kind;
use fpga::circuit::{Ff, Gate, HIGH, LOW, Signal};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Something that is not simulated as it is.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Trouble {
    pub kind: Kind,
    pub message: String,
    /// What it is about, in a word: findings of the same kind about the same things count as one.
    pub about: String,
}

/// A clock that comes from nowhere in the fabric.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// Divider of the internal oscillator.
    Oscillator(u32),
    Pll(Box<Pll>),
}

/// The settings of an `EHXPLLL`, and its wires.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pll {
    pub reference: Signal,
    pub reset: Signal,
    pub standby: Signal,
    pub reference_divider: u32,
    pub feedback_divider: u32,
    /// Which output the feedback comes from, by its number, or 4 for one of the internal paths.
    pub feedback: usize,
    pub outputs: [PllOutput; 4],
    pub lock: Signal,
    /// Moves the phase while it runs: PHASESEL0 and 1, PHASEDIR, PHASESTEP, PHASELOADREG.
    pub phase: Option<[Signal; 5]>,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PllOutput {
    /// What the output drives, `LOW` if nothing.
    pub signal: Signal,
    pub enable: Signal,
    pub divider: u32,
    /// Periods of the oscillator, and eighths of one.
    pub phase: [u32; 2],
    /// It passes the reference on.
    pub bypassed: bool,
}

#[derive(Debug, Clone)]
pub struct ClockSource {
    pub source: Source,
    /// The output, for an oscillator.
    pub signal: Signal,
}

/// Wires to the logic of the chip that looks after its configuration.
#[derive(Debug, Clone, Default)]
pub struct Ports {
    /// The clock pin of the flash: output and tristate (`USRMCLK`).
    pub flash_clock: Option<[Signal; 2]>,
    /// Inputs of the design from the JTAG port (`JTAGG`) by name, and its two answers.
    pub jtag: Vec<(&'static str, Signal)>,
    pub jtag_out: [Signal; 2],
}

#[derive(Debug, Clone, Default)]
pub struct Circuit {
    pub logic: fpga::circuit::Circuit<Cell>,
    pub pads: Vec<PadPort>,
    pub clocks: Vec<ClockSource>,
    pub ports: Ports,
    pub troubles: BTreeSet<Trouble>,
    /// The outputs of the flip-flops by row, column and number, for debugging.
    pub ffs: Vec<([u8; 3], Signal)>,
}

/// What a wire is the output of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Out {
    Table(u8),
    Ff(u8),
    /// The muxes that make tables of five, six and seven inputs.
    Wide5(u8),
    Wide6(u8),
    Carry(u8),
    /// The write port of the lookup tables: the wire that it passes on.
    Pass(&'static str),
    Pad(u8),
    /// The registers of an IO pad: letter and output.
    Io(u8, IoOut),
    Ebr(u8, u8),
    Product(u8),
    ClockGate,
    EdgeClock,
    Divider(u8),
    Pll,
    Oscillator,
    Jtag,
    /// A cell that is not simulated.
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IoOut {
    Registered,
    /// Of an input that takes several bits per clock.
    Data(u8),
}

/// A signal is known by its wire, or by its place inside a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Net(Net),
    /// The lookup table and the carry in the middle of a slice in carry mode.
    Table(u8, u8, u8),
    HalfCarry(u8, u8, u8),
}

/// A flip-flop to be made.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Flop {
    pub d: Signal,
    pub q: Signal,
    pub clock: (Signal, bool),
    pub enable: Signal,
    /// Counts even without the enable.
    pub reset: Signal,
    pub set: bool,
    pub is_async: bool,
    /// The global reset sets it back too.
    pub is_global: bool,
}

/// Lookup tables that are written and read together.
type LutramKey = (Vec<Signal>, (Signal, bool), Vec<Signal>);

pub(crate) struct Builder<'a> {
    pub routes: Routes<'a>,
    pub database: &'a Database,
    pub device: &'a Device,
    pub image: &'a Image,
    outs: BTreeMap<Name, Out>,
    signals: BTreeMap<Key, Signal>,
    todo: VecDeque<Key>,
    pub circuit: Circuit,
    inverses: BTreeMap<Signal, Signal>,
    ors: BTreeMap<(Signal, Signal), Signal>,
    lutrams: BTreeMap<LutramKey, Vec<(Signal, Signal, u16)>>,
    /// Blocks that are built already, by place and number.
    built: BTreeSet<(u8, u8, u8)>,
    global_reset: Signal,
}

const LETTERS: [&str; 4] = ["A", "B", "C", "D"];

impl Circuit {
    pub fn new(image: &Image) -> Result<Self, String> {
        let database = database();
        let device = database.by_name(image.device).ok_or("the database does not have this chip")?;
        let mut builder = Builder {
            routes: Routes::new(database, device, &image.cram),
            database,
            device,
            image,
            outs: outs(database),
            signals: BTreeMap::new(),
            todo: VecDeque::new(),
            circuit: Self::default(),
            inverses: BTreeMap::new(),
            ors: BTreeMap::new(),
            lutrams: BTreeMap::new(),
            built: BTreeSet::new(),
            global_reset: LOW,
        };
        builder.global_reset();
        builder.pads();
        builder.ports();
        builder.run();
        builder.lutrams();
        builder.jtag();
        let logic = &builder.circuit.logic;
        let ports = logic.blocks.iter().flat_map(|block| &block.ports).flat_map(|port| &port.outputs);
        let driven = logic.gates.iter().map(|gate| gate.out).chain(logic.ffs.iter().map(|ff| ff.q)).chain(ports.copied());
        debug_assert!(!driven.into_iter().any(|signal| signal <= HIGH), "something drives a constant");
        Ok(builder.circuit)
    }
}

/// All names that are outputs of cells.
fn outs(database: &Database) -> BTreeMap<Name, Out> {
    let mut outs = BTreeMap::new();
    let mut add = |name: String, out: Out| {
        if let Some(name) = database.number(&name) {
            outs.insert(name, out);
        }
    };
    for n in 0..8 {
        add(format!("F{n}_SLICE"), Out::Table(n));
        add(format!("Q{n}_SLICE"), Out::Ff(n));
    }
    for (n, letter) in LETTERS.iter().enumerate() {
        let n = n as u8;
        add(format!("F5{letter}_SLICE"), Out::Wide5(n));
        add(format!("FX{letter}_SLICE"), Out::Wide6(n));
        add(if n == 3 { "FCO_SLICE".into() } else { format!("FCO{letter}_SLICE") }, Out::Carry(n));
        add(format!("JPADDI{letter}_PIO"), Out::Pad(n));
        for side in ["IOLOGIC", "SIOLOGIC"] {
            add(format!("INDD{letter}_{side}"), Out::Pad(n));
            add(format!("JINFF{letter}_{side}"), Out::Io(n, IoOut::Registered));
            add(format!("JCFLAG{letter}_{side}"), Out::Other);
            for bit in 0..7 {
                add(format!("JRXDATA{bit}{letter}_{side}"), Out::Io(n, IoOut::Data(bit)));
            }
        }
    }
    // `RAMW` in slice C (nextpnr, `ecp5/arch.cc`, delays of RAMW)
    let passes = [
        ("WDO0", "C5"),
        ("WDO1", "A5"),
        ("WDO2", "D5"),
        ("WDO3", "B5"),
        ("WADO0", "D4"),
        ("WADO1", "B4"),
        ("WADO2", "C4"),
        ("WADO3", "A4"),
    ];
    for (name, from) in passes {
        add(format!("{name}C_SLICE"), Out::Pass(from));
    }
    for bit in 0..18 {
        add(format!("JDOA{bit}_EBR"), Out::Ebr(0, bit));
        add(format!("JDOB{bit}_EBR"), Out::Ebr(1, bit));
        for name in ["ROA", "ROB", "ROC", "SROA", "SROB"] {
            add(format!("J{name}{bit}_MULT18"), Out::Other);
        }
    }
    (0..36).for_each(|bit| add(format!("JP{bit}_MULT18"), Out::Product(bit)));
    add("JSIGNEDP_MULT18".into(), Out::Other);
    for bit in 0..54 {
        add(format!("JR{bit}_ALU54"), Out::Other);
        add(format!("JCO{bit}_ALU54"), Out::Other);
    }
    for name in ["EQZ", "EQZM", "EQOM", "EQPAT", "EQPATB", "OVER", "UNDER", "OVERUNDER", "SIGNEDR"] {
        add(format!("J{name}_ALU54"), Out::Other);
    }
    for side in ["L", "R", "T", "B"] {
        for number in (0..16).map(|n: u8| n.to_string()).chain(["BL", "BR", "TL", "TR"].map(String::from)) {
            add(format!("G_CLKO_{side}DCC{number}"), Out::ClockGate);
        }
    }
    for n in 0..2 {
        add(format!("G_DCSOUT_DCS{n}"), Out::Other);
        add(format!("JCDIVX_CLKDIV{n}"), Out::Divider(n));
        add(format!("JECLKO_ECLKSYNC{n}"), Out::EdgeClock);
        add(format!("JECLKO_BRGECLKSYNC{n}"), Out::EdgeClock);
        add(format!("ECSOUT_ECLKBRIDGECS{n}"), Out::Other);
    }
    for name in ["CLKOP", "CLKOS", "CLKOS2", "CLKOS3", "LOCK", "INTLOCK"] {
        add(format!("J{name}_PLL"), Out::Pll);
    }
    for name in JTAG {
        add(format!("J{name}_JTAG"), Out::Jtag);
    }
    add("G_JOSC_OSC".into(), Out::Oscillator);
    for name in ["Z_DLLDEL", "JLOCK_DDRDLL", "DDRDEL_DDRDLL", "JDQSR90_DQS", "JDQSW_DQS", "JDQSW270_DQS", "JDATAVALID_DQS"] {
        add(name.into(), Out::Other);
    }
    outs
}
/// Outputs of `JTAGG`.
const JTAG: [&str; 9] = ["JTDI", "JTCK", "JRTI2", "JRTI1", "JSHIFT", "JUPDATE", "JRSTN", "JCE2", "JCE1"];

impl<'a> Builder<'a> {
    pub fn trouble(&mut self, kind: Kind, about: &str, message: impl Into<String>) {
        self.circuit.troubles.insert(Trouble { kind, message: message.into(), about: about.into() });
    }

    // ---- wires ---------------------------------------------------------------------------------------------
    /// The signal on a wire, whoever drives it.
    pub fn wire(&mut self, row: u8, column: u8, name: &str) -> Signal {
        match self.routes.net(row, column, name) {
            Some(net) => self.read(net),
            None => LOW,
        }
    }
    pub fn read(&mut self, net: Net) -> Signal {
        let end = self.routes.follow(net, |net| self.outs.contains_key(&net.name));
        match self.outs.get(&end.name) {
            // constants come out of tables that are all 0 or all 1
            Some(Out::Table(n)) if self.mode(end.row, end.column, n / 2) == "LOGIC" => match self.init(end.row, end.column, *n) {
                0 => LOW,
                u16::MAX => HIGH,
                _ => self.signal(Key::Net(end)),
            },
            Some(_) => self.signal(Key::Net(end)),
            None => self.rest(end),
        }
    }
    /// The level of a wire that nothing drives: high, unless the bitstream ties it low. Clock and reset wires can only be
    /// tied high (`tie_cib_signal` in `ecp5/bitstream.cc` of nextpnr).
    fn rest(&self, net: Net) -> Signal {
        let name = self.database.name(net.name);
        // JA0 to JD7
        let is_data = matches!(name.as_bytes(), [b'J', b'A'..=b'D', b'0'..=b'7']);
        if !is_data {
            return if name == "G_VCC" || !name.contains("GND") { HIGH } else { LOW };
        }
        let setting = format!("CIB.{name}MUX");
        let is_low = self.routes.group(net.row, net.column, 1).is(self.database, &setting, "0");
        if is_low { LOW } else { HIGH }
    }
    fn signal(&mut self, key: Key) -> Signal {
        if let Some(signal) = self.signals.get(&key) {
            return *signal;
        }
        let signal = self.circuit.logic.new_signal();
        self.signals.insert(key, signal);
        self.todo.push_back(key);
        signal
    }
    /// The signal of an output that somebody listens to, if there is one.
    pub fn listened(&self, row: u8, column: u8, name: &str) -> Signal {
        self.routes.net(row, column, name).and_then(|net| self.signals.get(&Key::Net(net))).copied().unwrap_or(LOW)
    }

    /// The signal of an output of a block that is being built, whether or not somebody has asked for it yet.
    pub fn output(&mut self, row: u8, column: u8, name: &str) -> Signal {
        let Some(net) = self.routes.net(row, column, name) else { return LOW };
        let logic = &mut self.circuit.logic;
        *self.signals.entry(Key::Net(net)).or_insert_with(|| logic.new_signal())
    }

    pub fn gate(&mut self, inputs: &[Signal], table: u64) -> Signal {
        self.circuit.logic.gate(inputs, table)
    }
    fn gate_to(&mut self, inputs: Vec<Signal>, table: u64, out: Signal) {
        self.circuit.logic.gates.push(Gate { inputs, table, out });
    }
    pub fn not(&mut self, signal: Signal) -> Signal {
        match signal {
            LOW => HIGH,
            HIGH => LOW,
            _ => match self.inverses.get(&signal) {
                Some(inverse) => *inverse,
                None => {
                    let inverse = self.gate(&[signal], 0b01);
                    self.inverses.insert(signal, inverse);
                    inverse
                }
            },
        }
    }
    pub fn inverted_if(&mut self, invert: bool, signal: Signal) -> Signal {
        if invert { self.not(signal) } else { signal }
    }
    pub fn or(&mut self, a: Signal, b: Signal) -> Signal {
        match (a, b) {
            (LOW, other) | (other, LOW) => other,
            (HIGH, _) | (_, HIGH) => HIGH,
            _ if a == b => a,
            _ => {
                if let Some(or) = self.ors.get(&(a, b)) {
                    return *or;
                }
                let or = self.gate(&[a, b], 0b1110);
                self.ors.insert((a, b), or);
                or
            }
        }
    }
    pub fn flop(&mut self, flop: Flop) {
        let Flop { mut d, q, clock: (clock, falling), mut enable, mut reset, set, mut is_async, is_global } = flop;
        if !is_async {
            enable = self.or(enable, reset);
        }
        if is_global && self.global_reset != LOW {
            if is_async {
                reset = self.or(reset, self.global_reset);
            } else {
                // two resets of different kinds: the one with the clock becomes part of the data
                if reset != LOW {
                    d = self.gate(&[d, reset], if set { 0b1110 } else { 0b0010 });
                }
                (reset, is_async) = (self.global_reset, true);
            }
        }
        self.circuit.logic.ffs.push(Ff { d, q, clock, falling, enable, reset, set, is_async, starts_high: set });
    }

    // ---- what to build -------------------------------------------------------------------------------------
    fn run(&mut self) {
        while let Some(key) = self.todo.pop_front() {
            let Some(out) = self.signals.get(&key).copied() else { continue };
            match key {
                Key::Net(net) => self.build(net, out),
                Key::Table(row, column, n) => {
                    let (inputs, table) = self.table(row, column, n);
                    self.gate_to(inputs, u64::from(table), out);
                }
                Key::HalfCarry(row, column, z) => {
                    let before = self.carry_in(row, column, z);
                    self.carry(row, column, 2 * z, before, out);
                }
            }
        }
    }

    fn build(&mut self, net: Net, out: Signal) {
        let (row, column) = (net.row, net.column);
        let Some(kind) = self.outs.get(&net.name).copied() else { return };
        match kind {
            Out::Table(n) => self.table_out(row, column, n, out),
            Out::Ff(n) => self.ff(row, column, n, out),
            Out::Wide5(z) => {
                let choose = self.mux_input(row, column, 2 * z);
                let [low, high] = [2 * z, 2 * z + 1].map(|n| self.wire(row, column, &format!("F{n}_SLICE")));
                self.gate_to(vec![low, high, choose], 0b1100_1010, out);
            }
            Out::Wide6(z) => {
                let choose = self.mux_input(row, column, 2 * z + 1);
                let letter = LETTERS[usize::from(z)];
                let [low, high] = ["A", "B"].map(|half| self.wire(row, column, &format!("FX{half}{letter}_SLICE")));
                self.gate_to(vec![low, high, choose], 0b1100_1010, out);
            }
            Out::Carry(z) => {
                let before = self.signal(Key::HalfCarry(row, column, z));
                self.carry(row, column, 2 * z + 1, before, out);
            }
            Out::Pass(from) => {
                let from = self.lookup_input(row, column, from);
                self.gate_to(vec![from], 0b10, out);
            }
            Out::Pad(letter) => self.pad_input(Pio { row, column, letter }, out),
            Out::Io(letter, which) => self.io_input(Pio { row, column, letter }, which, out),
            Out::Ebr(..) => self.ebr(row, column),
            Out::Product(_) => self.multiplier(row, column),
            Out::ClockGate => self.clock_gate(net, out),
            Out::EdgeClock => {
                let name = self.database.name(net.name).trim_start_matches("JECLKO_");
                let [clock, stop] = ["ECLKI", "JSTOP"].map(|pin| self.wire(row, column, &format!("{pin}_{name}")));
                let run = self.not(stop);
                self.gated(clock, run, out);
            }
            Out::Divider(n) => self.divider(row, column, n, out),
            Out::Pll => self.pll(row, column),
            Out::Oscillator => self.oscillator(out),
            Out::Jtag => {}
            Out::Other => {
                let cell = self.database.name(net.name).rsplit('_').next().unwrap_or_default();
                self.trouble(
                    Kind::Library,
                    cell,
                    format!("the design uses the cell {cell}, which is not simulated: its outputs stay low"),
                );
            }
        }
    }

    // ---- slices --------------------------------------------------------------------------------------------
    fn slice(&self, row: u8, column: u8) -> Option<Settings<'a>> {
        let kind = self.database.number("PLC2")?;
        self.device.at(row, column).filter_map(|tile| self.routes.settings(tile)).find(|settings| settings.kind.name == kind)
    }
    fn setting(&self, row: u8, column: u8, name: &str) -> &'static str {
        self.slice(row, column).and_then(|slice| slice.choice(database(), name)).unwrap_or_default()
    }
    fn mode(&self, row: u8, column: u8, z: u8) -> &'static str {
        self.setting(row, column, &format!("SLICE{}.MODE", LETTERS[usize::from(z)]))
    }
    /// Input `A0` to `D7` or `M0` to `M7` of the lookup tables.
    fn lookup_input(&mut self, row: u8, column: u8, name: &str) -> Signal {
        let (pin, n) = name.split_at(1);
        let n: usize = n.parse().unwrap_or(0);
        let setting = format!("SLICE{}.{pin}{}MUX", LETTERS[n / 2 % 4], n % 2);
        match self.setting(row, column, &setting) {
            "1" => HIGH,
            "0" => LOW,
            _ => self.wire(row, column, &format!("{name}_SLICE")),
        }
    }
    fn mux_input(&mut self, row: u8, column: u8, n: u8) -> Signal {
        self.lookup_input(row, column, &format!("M{n}"))
    }
    fn table(&mut self, row: u8, column: u8, n: u8) -> (Vec<Signal>, u16) {
        let inputs = ["A", "B", "C", "D"].map(|pin| self.lookup_input(row, column, &format!("{pin}{n}")));
        (inputs.to_vec(), self.init(row, column, n))
    }
    fn init(&self, row: u8, column: u8, n: u8) -> u16 {
        let name = format!("SLICE{}.K{}.INIT", LETTERS[usize::from(n / 2)], n % 2);
        self.slice(row, column).and_then(|slice| slice.word(self.database, &name)).unwrap_or(0) as u16
    }
    /// It adds nothing to the carry and takes none.
    fn is_cut(&self, row: u8, column: u8, n: u8) -> bool {
        self.setting(row, column, &format!("SLICE{}.CCU2.INJECT1_{}", LETTERS[usize::from(n / 2)], n % 2)) == "YES"
    }
    fn carry_in(&mut self, row: u8, column: u8, z: u8) -> Signal {
        let name = if z == 0 { "FCI_SLICE".to_string() } else { format!("FCI{}_SLICE", LETTERS[usize::from(z)]) };
        self.wire(row, column, &name)
    }
    /// The carry behind table `n`: that from before if the table says so, or else what the inputs A and B make alone.
    fn carry(&mut self, row: u8, column: u8, n: u8, before: Signal, out: Signal) {
        let table = self.signal(Key::Table(row, column, n));
        if self.is_cut(row, column, n) {
            self.gate_to(vec![table, before], 0b1000, out);
            return;
        }
        let [a, b] = ["A", "B"].map(|pin| self.lookup_input(row, column, &format!("{pin}{n}")));
        let small = self.gate(&[a, b], u64::from(self.init(row, column, n) & 0xF));
        // table high: `before`, low: `small`
        self.gate_to(vec![small, before, table], 0b1100_1010, out);
    }
    fn table_out(&mut self, row: u8, column: u8, n: u8, out: Signal) {
        match self.mode(row, column, n / 2) {
            "CCU2" => {
                let table = self.signal(Key::Table(row, column, n));
                let before = if self.is_cut(row, column, n) {
                    LOW
                } else if n % 2 == 1 {
                    self.signal(Key::HalfCarry(row, column, n / 2))
                } else {
                    self.carry_in(row, column, n / 2)
                };
                self.gate_to(vec![table, before], 0b0110, out);
            }
            "DPRAM" => self.lutram(row, column, n, out),
            _ => {
                let (inputs, table) = self.table(row, column, n);
                self.gate_to(inputs, u64::from(table), out);
            }
        }
    }
    /// The clock (or reset) behind one of a slice's wires, and whether one of the two shared inverters is in the way.
    fn shared(&mut self, row: u8, column: u8, wire: &str, kind: &str) -> (Signal, usize, bool) {
        let Some(net) = self.routes.net(row, column, wire) else { return (LOW, 0, false) };
        let [first, second] = [0, 1].map(|n| self.routes.net(row, column, &format!("{kind}{n}")));
        let passed = self.routes.follow(net, |net| Some(net) == first || Some(net) == second);
        // with neither of the two chosen there is no reset and no clock
        if Some(passed) != first && Some(passed) != second {
            return (LOW, 0, false);
        }
        let number = usize::from(Some(passed) == second);
        let is_inverted = self.setting(row, column, &format!("{kind}{number}.{kind}MUX")) == "INV";
        (self.read(net), number, is_inverted)
    }
    fn ff(&mut self, row: u8, column: u8, n: u8, q: Signal) {
        let (z, k) = (n / 2, n % 2);
        let slice = LETTERS[usize::from(z)];
        let has =
            |builder: &Self, name: &str, option: &str| builder.setting(row, column, &format!("SLICE{slice}.{name}")) == option;
        let set = has(self, &format!("REG{k}.REGSET"), "SET");
        let is_global = has(self, "GSR", "ENABLED");
        let mut d = if has(self, &format!("REG{k}.SD"), "1") {
            self.wire(row, column, &format!("DI{n}_SLICE"))
        } else {
            self.mux_input(row, column, n)
        };
        let enable = match self.setting(row, column, &format!("SLICE{slice}.CEMUX")) {
            "0" => LOW,
            "1" => HIGH,
            other => {
                let enable = self.wire(row, column, &format!("CE{z}_SLICE"));
                self.inverted_if(other == "INV", enable)
            }
        };
        let (clock, _, falling) = self.shared(row, column, &format!("CLK{z}_SLICE"), "CLK");
        let (reset, number, is_inverted) = self.shared(row, column, &format!("LSR{z}_SLICE"), "LSR");
        let mut reset = self.inverted_if(is_inverted, reset);
        let is_async = self.setting(row, column, &format!("LSR{number}.SRMODE")) == "ASYNC";
        let mut enable = enable;
        if has(self, &format!("REG{k}.LSRMODE"), "PRLD") && reset != LOW {
            // the reset loads the other input
            if is_async {
                self.trouble(Kind::Library, "flip-flops", "the design loads flip-flops without a clock, which is not simulated");
            }
            let other = self.mux_input(row, column, n);
            d = self.gate(&[d, other, reset], 0b1100_1010);
            enable = self.or(enable, reset);
            reset = LOW;
        }
        self.circuit.ffs.push(([row, column, n], q));
        self.flop(Flop { d, q, clock: (clock, falling), enable, reset, set, is_async, is_global });
    }

    // ---- memory in lookup tables ---------------------------------------------------------------------------
    fn lutram(&mut self, row: u8, column: u8, n: u8, out: Signal) {
        let z = n / 2;
        let letter = LETTERS[usize::from(z)];
        let look = ["D", "B", "C", "A"].map(|pin| self.lookup_input(row, column, &format!("{pin}{n}"))).to_vec();
        let mut write: Vec<Signal> = (0..4).map(|i| self.wire(row, column, &format!("WAD{i}{letter}_SLICE"))).collect();
        let enable = self.wire(row, column, &format!("WRE{z}_SLICE"));
        write.push(match self.setting(row, column, "SLICEA.WREMUX") {
            "0" => LOW,
            "1" => HIGH,
            "INV" => self.not(enable),
            _ => enable,
        });
        let (clock, _, falling) = self.shared(row, column, &format!("WCK{z}_SLICE"), "CLK");
        let data = self.wire(row, column, &format!("WD{}{letter}_SLICE", n % 2));
        let init = self.init(row, column, n);
        self.lutrams.entry((write, (clock, falling), look)).or_default().push((data, out, init));
    }
    /// Tables with the same addresses become one memory.
    fn lutrams(&mut self) {
        for ((write, clock, look), bits) in std::mem::take(&mut self.lutrams) {
            for bits in bits.chunks(LUTRAM_WIDTH) {
                // the address lines go to D, B, C and A of the table, the lowest first
                let place = |row: usize| row >> 3 & 1 | row & 0b0110 | (row & 1) << 3;
                let word = |row: usize| {
                    let row = place(row);
                    bits.iter().enumerate().fold(0, |word, (bit, (_, _, init))| word | u64::from(init >> row & 1) << bit)
                };
                let write = write.iter().copied().chain(bits.iter().map(|bit| bit.0)).collect();
                let out = bits.iter().map(|bit| bit.1).collect();
                let block = Cell::lutram(std::array::from_fn(word), write, clock, look.clone(), out);
                self.circuit.logic.blocks.push(block);
            }
        }
    }

    // ---- multipliers ---------------------------------------------------------------------------------------
    /// `MULT18X18D` (Lattice FPGA-TN-02205).
    fn multiplier(&mut self, row: u8, column: u8) {
        if !self.built.insert((row, column, 0)) {
            return;
        }
        // four of them share nine tiles
        let kinds = [("MIB_DSP0", 0), ("MIB_DSP1", 1), ("MIB_DSP4", 4), ("MIB_DSP5", 5)];
        let here = self.routes.group(row, column, 1);
        let names: Vec<&str> = here.0.iter().map(|tile| self.database.name(tile.kind.name)).collect();
        let Some((_, z)) = kinds.into_iter().find(|(kind, _)| names.contains(kind)) else { return };
        let first = column - z % 4;
        let group = self.routes.group(row, first, 5);
        let database = self.database;
        let setting = |name: &str| group.choice(database, &format!("MULT18_{z}.{name}")).unwrap_or_default();
        let registers = ["INPUTA", "INPUTB", "PIPELINE", "OUTPUT"]
            .map(|name| ["CLK", "CE", "RST"].map(|pin| setting(&format!("REG_{name}_{pin}"))));
        let is_async = setting("RESETMODE") == "ASYNC";
        let is_global = setting("GSR") == "ENABLED";
        let is_inverted: Vec<bool> = ["CLK", "CE", "RST"]
            .iter()
            .flat_map(|pin| (0..4).map(move |i| format!("{pin}{i}")))
            .map(|pin| setting(&format!("{pin}MUX")) == "INV")
            .collect();
        let pin = |builder: &mut Self, name: &str| builder.wire(row, column, &format!("J{name}_MULT18"));
        if [pin(self, "SOURCEA"), pin(self, "SOURCEB")].iter().any(|source| *source != LOW && *source != HIGH) {
            self.trouble(
                Kind::Library,
                "multiplier",
                "the design switches a multiplier to the operands of its neighbour, which is not simulated",
            );
        }
        let register = |builder: &mut Self, which: usize, d: Signal| -> Signal {
            let [clock, enable, reset] = registers[which];
            if clock == "NONE" || clock.is_empty() {
                return d;
            }
            let mut line = |kind: usize, name: &str| {
                let number = name.bytes().last().map_or(0, |digit| usize::from(digit & 3));
                (pin(builder, name), is_inverted[4 * kind + number])
            };
            let clock = line(0, clock);
            let (enable, enable_inverted) = line(1, if enable.is_empty() { "CE0" } else { enable });
            let (reset, reset_inverted) = line(2, if reset.is_empty() { "RST0" } else { reset });
            let enable = builder.inverted_if(enable_inverted, enable);
            let reset = builder.inverted_if(reset_inverted, reset);
            let q = builder.circuit.logic.new_signal();
            builder.flop(Flop { d, q, clock, enable, reset, set: false, is_async, is_global });
            q
        };
        let mut inputs = Vec::with_capacity(38);
        for (which, name) in ["A", "B"].iter().enumerate() {
            for bit in 0..18 {
                let level = pin(self, &format!("{name}{bit}"));
                inputs.push(register(self, which, level));
            }
        }
        for (which, name) in ["SIGNEDA", "SIGNEDB"].iter().enumerate() {
            let level = pin(self, name);
            inputs.push(register(self, which, level));
        }
        let outputs: Vec<Signal> = (0..36).map(|bit| self.output(row, column, &format!("JP{bit}_MULT18"))).collect();
        let mut products = Vec::with_capacity(36);
        for out in outputs {
            // both registers lie behind the multiplier here, which makes no difference
            let product = self.circuit.logic.new_signal();
            let piped = register(self, 2, product);
            let done = register(self, 3, piped);
            self.gate_to(vec![done], 0b10, out);
            products.push(product);
        }
        self.circuit.logic.blocks.push(Cell::multiplier(inputs, products));
    }
    /// So that the outputs of a block may be asked for after it was built.
    pub(crate) fn build_once(&mut self, row: u8, column: u8, number: u8) -> bool {
        self.built.insert((row, column, number))
    }
    pub(crate) fn alias(&mut self, from: Signal, out: Signal) {
        self.gate_to(vec![from], 0b10, out);
    }
    pub(crate) fn group(&self, row: u8, column: u8, columns: u8) -> Group<'a> {
        self.routes.group(row, column, columns)
    }

    // ---- clocks --------------------------------------------------------------------------------------------
    /// A clock that `run` lets through. "The enable is taken over while the clock is low" (FPGA-TN-02200, DCC).
    fn gated(&mut self, clock: Signal, run: Signal, out: Signal) {
        if run == HIGH {
            self.alias(clock, out);
        } else {
            let held = self.circuit.logic.ff(run, clock, true, HIGH);
            self.gate_to(vec![clock, held], 0b1000, out);
        }
    }
    fn clock_gate(&mut self, net: Net, out: Signal) {
        let name = self.database.name(net.name).trim_start_matches("G_CLKO_");
        let clock = self.wire(0, 0, &format!("G_CLKI_{name}"));
        let setting = format!("DCC_{}.MODE", name.replacen("DCC", "", 1));
        let is_gated = self.device.tiles.iter().filter_map(|tile| self.routes.settings(tile));
        let is_gated = is_gated.filter_map(|tile| tile.choice(self.database, &setting)).any(|mode| mode == "DCCA");
        let run = if is_gated { self.wire(0, 0, &format!("G_JCE_{name}")) } else { HIGH };
        self.gated(clock, run, out);
    }
    /// `CLKDIVF`: divides an edge clock by two (FPGA-TN-02200).
    fn divider(&mut self, row: u8, column: u8, n: u8, out: Signal) {
        let pin = |builder: &mut Self, name: &str| builder.wire(row, column, &format!("{name}_CLKDIV{n}"));
        let (clock, reset, align) = (pin(self, "CLKI"), pin(self, "JRST"), pin(self, "JALIGNWD"));
        if align != LOW && align != HIGH {
            self.trouble(
                Kind::Library,
                "divider phase",
                "the design shifts the phase of a clock divider, which is not simulated",
            );
        }
        let group = self.group(row, column, 1);
        let side = if column < self.device.columns / 2 { "L" } else { "R" };
        if group.is(self.database, &format!("CLKDIV_{side}{n}.DIV"), "3.5") {
            self.trouble(Kind::Library, "divider", "the design divides a clock by 3.5, which is simulated as a division by 2");
        }
        let next = self.not(out);
        self.flop(Flop {
            d: next,
            q: out,
            clock: (clock, false),
            enable: HIGH,
            reset,
            set: false,
            is_async: true,
            is_global: false,
        });
    }
    fn oscillator(&mut self, out: Signal) {
        let tiles = self.device.tiles.iter().filter_map(|tile| self.routes.settings(tile));
        let group = Group(tiles.filter(|tile| tile.choice(self.database, "OSC.DIV").is_some()).collect());
        let divider = group.choice(self.database, "OSC.DIV").and_then(|text| text.parse().ok()).unwrap_or(128);
        self.circuit.clocks.push(ClockSource { source: Source::Oscillator(divider), signal: out });
    }
    /// `EHXPLLL` (FPGA-TN-02200, section "sysCLOCK PLL").
    fn pll(&mut self, row: u8, column: u8) {
        if !self.build_once(row, column, 8) {
            return;
        }
        // its settings are in two tiles, in the same or the next row, to one side
        let around = [(0, 0), (0, -1), (0, 1), (1, 0), (1, -1), (1, 1)];
        let tiles = around.iter().filter_map(|(down, right)| {
            let (row, column) = (row.checked_add(*down)?, column.checked_add_signed(*right)?);
            Some(self.routes.group(row, column, 1).0)
        });
        let database = self.database;
        let is_own = |tile: &Settings| ["PLL", "BANKREF"].iter().any(|kind| database.name(tile.kind.name).starts_with(kind));
        let group = Group(tiles.flatten().filter(is_own).collect());
        let word = |name: &str| group.word(database, name).unwrap_or(0) as u32;
        let is = |name: &str, option: &str| group.is(database, name, option);
        let names = ["CLKOP", "CLKOS", "CLKOS2", "CLKOS3"];
        let mut pll = Pll {
            reference_divider: word("CLKI_DIV") + 1,
            feedback_divider: word("CLKFB_DIV") + 1,
            // "INT_OP" and the like inside; all others have the same bits and come over a wire
            feedback: group
                .choice(database, "FEEDBK_PATH")
                .and_then(|path| names.iter().position(|name| path.strip_prefix("INT_") == Some(&name[3..])))
                .or_else(|| self.feedback(row, column, &names))
                .unwrap_or(4),
            ..Pll::default()
        };
        let muxes = ["A", "B", "C", "D"];
        for ((output, name), mux) in pll.outputs.iter_mut().zip(names).zip(muxes) {
            output.divider = word(&format!("{name}_DIV")) + 1;
            output.phase = [word(&format!("{name}_CPHASE")), word(&format!("{name}_FPHASE"))];
            output.bypassed = is(&format!("OUTDIVIDER_MUX{mux}"), "REFCLK");
        }
        let enabled = names.map(|name| is(&format!("{name}_ENABLE"), "ENABLED"));
        let (resets, stands_by) = (is("PLLRST_ENA", "ENABLED"), is("STDBY_ENABLE", "ENABLED"));
        let moves = is("DPHASE_SOURCE", "ENABLED");
        if pll.feedback == 4 {
            let text = "a PLL takes its feedback from outside; it is simulated as if that path did not divide";
            self.trouble(Kind::Library, "PLL", text);
        }
        let pin = |builder: &mut Self, name: &str| builder.wire(row, column, &format!("{name}_PLL"));
        pll.reference = pin(self, "CLKI");
        pll.reset = if resets { pin(self, "JRST") } else { LOW };
        pll.standby = if stands_by { pin(self, "JSTDBY") } else { LOW };
        for (index, name) in names.iter().enumerate() {
            pll.outputs[index].signal = self.output(row, column, &format!("J{name}_PLL"));
            pll.outputs[index].enable = if enabled[index] { HIGH } else { pin(self, &format!("JEN{name}")) };
        }
        pll.lock = self.output(row, column, "JLOCK_PLL");
        let internal = self.output(row, column, "JINTLOCK_PLL");
        self.alias(pll.lock, internal);
        if moves {
            let pins = ["JPHASESEL0", "JPHASESEL1", "JPHASEDIR", "JPHASESTEP", "JPHASELOADREG"];
            pll.phase = Some(pins.map(|name| pin(self, name)));
        }
        self.circuit.clocks.push(ClockSource { source: Source::Pll(Box::new(pll)), signal: LOW });
    }

    /// The output of a PLL that its own feedback input is wired to, through the clock network or directly.
    fn feedback(&self, row: u8, column: u8, names: &[&str; 4]) -> Option<usize> {
        let mut net = self.routes.net(row, column, "CLKFB_PLL")?;
        // a clock goes through one buffer as a rule
        for _ in 0..4 {
            let end = self.routes.follow(net, |net| self.outs.contains_key(&net.name));
            let name = self.database.name(end.name);
            if let Some(buffer) = name.strip_prefix("G_CLKO_") {
                net = self.routes.net(0, 0, &format!("G_CLKI_{buffer}"))?;
                continue;
            }
            let output = name.strip_prefix('J')?.strip_suffix("_PLL")?;
            return names.iter().position(|name| *name == output).filter(|_| (end.row, end.column) == (row, column));
        }
        None
    }

    // ---- the rest of the chip ------------------------------------------------------------------------------
    fn global_reset(&mut self) {
        let mode = self.of_chip("GSR.GSRMODE");
        let Some((row, column)) = self.place_of("EFB0_PICB0").filter(|_| matches!(mode, "ACTIVE_LOW" | "ACTIVE_HIGH")) else {
            return;
        };
        let signal = self.wire(row, column, "JGSR_GSR");
        self.global_reset = self.inverted_if(mode == "ACTIVE_LOW", signal);
    }
    /// The place where the wires of the configuration logic are, seen from its first tile.
    fn place_of(&self, kind: &str) -> Option<(u8, u8)> {
        let kind = self.database.number(kind)?;
        let tile = self.device.tiles.iter().find(|tile| self.database.kinds[usize::from(tile.kind)].name == kind)?;
        Some((tile.row.checked_sub(1)?, tile.column))
    }
    /// A setting that the chip has once.
    pub fn of_chip(&self, name: &str) -> &'static str {
        let tiles = self.device.tiles.iter().filter_map(|tile| self.routes.settings(tile));
        tiles.filter_map(|tile| tile.choice(database(), name)).next().unwrap_or_default()
    }
    fn ports(&mut self) {
        if let Some((row, column)) = self.place_of("EFB1_PICB1").and_then(|(row, column)| Some((row + 1, column.checked_sub(5)?)))
        {
            let is_used = ["JPADDO_CCLK", "JPADDT_CCLK"]
                .map(|name| self.routes.net(row, column, name).map(|net| self.wire_is_driven(net)).unwrap_or(false));
            if is_used.contains(&true) {
                self.circuit.ports.flash_clock = Some(["JPADDO_CCLK", "JPADDT_CCLK"].map(|name| self.wire(row, column, name)));
            }
        }
        if let Some((row, column)) = self.place_of("EFB0_PICB0") {
            self.circuit.ports.jtag_out = ["JJTDO1_JTAG", "JJTDO2_JTAG"].map(|name| self.wire(row, column, name));
        }
    }
    /// What the design listens to at the JTAG port, when everything else is known.
    fn jtag(&mut self) {
        let Some((row, column)) = self.place_of("EFB0_PICB0") else { return };
        for name in JTAG {
            let signal = self.listened(row, column, &format!("J{name}_JTAG"));
            if signal != LOW {
                self.circuit.ports.jtag.push((name, signal));
            }
        }
    }
    fn wire_is_driven(&self, net: Net) -> bool {
        let end = self.routes.follow(net, |net| self.outs.contains_key(&net.name));
        self.outs.contains_key(&end.name)
    }
}
