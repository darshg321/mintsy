//! A circuit of gates, flip-flops and blocks, whatever chip it comes from.

/// Index of a wire. 0 is always low and 1 always high.
pub type Signal = u32;
pub const LOW: Signal = 0;
pub const HIGH: Signal = 1;

/// A truth table of up to six inputs: bit `i` is the output when the inputs, first one lowest, read as `i`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gate {
    pub inputs: Vec<Signal>,
    pub table: u64,
    pub out: Signal,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Ff {
    pub d: Signal,
    pub q: Signal,
    pub clock: Signal,
    pub falling: bool,
    pub enable: Signal,
    pub reset: Signal,
    /// What a reset leaves.
    pub set: bool,
    pub is_async: bool,
    /// Its level when the configuration is over.
    pub starts_high: bool,
}

/// What a port of a block does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// Reads a memory at a clock edge and keeps that until the next one.
    Read,
    /// Writes to a memory at a clock edge.
    Write,
    /// Shows a place of a memory all the time.
    Look,
    /// No memory: outputs that follow the inputs, with or without registers in between.
    Logic,
}

#[derive(Debug, Clone)]
pub struct Port {
    pub role: Role,
    /// Clock and whether it counts on the falling edge. `Read` and `Write` have one.
    pub clock: Option<(Signal, bool)>,
    /// In the order that the model expects; up to 64, for `Logic` any number.
    pub inputs: Vec<Signal>,
    /// The inputs that must all be high for a clock edge to do anything.
    pub enables: std::ops::Range<usize>,
    /// Up to 64.
    pub outputs: Vec<Signal>,
}

/// A memory or multiplier. When ports meet at one clock edge, reads come before writes, and of two writes to the same
/// place the later port wins.
#[derive(Debug, Clone)]
pub struct Block<M> {
    /// In the state in which it starts.
    pub model: M,
    pub ports: Vec<Port>,
}

#[derive(Debug, Clone)]
pub struct Circuit<M> {
    pub signals: u32,
    pub gates: Vec<Gate>,
    pub ffs: Vec<Ff>,
    pub blocks: Vec<Block<M>>,
}

impl<M> Default for Circuit<M> {
    fn default() -> Self {
        Self { signals: 2, gates: Vec::new(), ffs: Vec::new(), blocks: Vec::new() }
    }
}

impl<M> Circuit<M> {
    pub fn new_signal(&mut self) -> Signal {
        self.signals += 1;
        self.signals - 1
    }
    /// A new gate; returns its output.
    pub fn gate(&mut self, inputs: &[Signal], table: u64) -> Signal {
        let out = self.new_signal();
        self.gates.push(Gate { inputs: inputs.to_vec(), table, out });
        out
    }
    /// A new flip-flop without reset; returns its output.
    pub fn ff(&mut self, d: Signal, clock: Signal, falling: bool, enable: Signal) -> Signal {
        let q = self.new_signal();
        self.ffs.push(Ff { d, q, clock, falling, enable, reset: LOW, ..Ff::default() });
        q
    }
    /// Every signal that something in the circuit looks at.
    pub(crate) fn reads(&self) -> impl Iterator<Item = Signal> {
        let gates = self.gates.iter().flat_map(|gate| gate.inputs.iter().copied());
        let ffs = self.ffs.iter().flat_map(|ff| [ff.d, ff.clock, ff.enable, ff.reset]);
        gates.chain(ffs).chain(self.ports().flat_map(Port::reads))
    }
    pub(crate) fn ports(&self) -> impl Iterator<Item = &Port> {
        self.blocks.iter().flat_map(|block| &block.ports)
    }
}

impl Port {
    pub(crate) fn reads(&self) -> impl Iterator<Item = Signal> {
        self.inputs.iter().copied().chain(self.clock.map(|clock| clock.0))
    }
}

/// Hands out numbers for wires in the order in which they are asked for.
#[derive(Default)]
pub struct Numbers(pub Vec<Signal>);

impl Numbers {
    pub fn of(&mut self, signal: Signal) -> usize {
        self.0.push(signal);
        self.0.len() - 1
    }
}
