//! Lays out a circuit for the evaluator: numbers the gates by depth, puts flip-flops with the same clock, enable and reset
//! into units, and lists for every wire who listens to it.
use crate::blocks::{self, Mac, Model, Ram, Spram, WORDS};
use crate::circuit::{BlockKind, Circuit, HIGH, LOW, Signal};
use crate::engine::{
    BlockSignals, BlockState, ClockNet, ENABLED, Engine, Live, Node, RESETTING, Signals, Span, Unit, Wiring, listener,
};
use std::collections::BTreeMap;

const NONE: u32 = u32::MAX;

/// Listeners of every signal while they are collected.
struct Collector {
    gates: Vec<Vec<u32>>,
    others: Vec<Vec<u32>>,
}

impl Collector {
    fn listen(&mut self, signal: Signal, kind: u32, rest: usize) {
        self.others[signal as usize].push(kind << listener::KIND | rest as u32);
    }
}

/// `inputs` are the signals that `Engine::set` moves, `watched` those that `Engine::watched` tells.
pub fn compile(circuit: &Circuit, inputs: &[Signal], watched: &[Signal]) -> Engine {
    let count = circuit.signals as usize;
    let mut to = Collector { gates: vec![Vec::new(); count], others: vec![Vec::new(); count] };
    let mut live = Live::default();
    let mut wiring = Wiring::default();
    let mut clocks = Clocks::default();

    // the gates come in order from the optimiser; the free part of a multiplier goes in where its inputs are ready
    let (node_of_gate, node_of_block) = place_nodes(circuit);
    let nodes = circuit.gates.len() + node_of_block.iter().flatten().count();
    live.nodes = vec![Node::default(); nodes];
    live.dirty = vec![0; nodes.div_ceil(64)];
    live.summary = vec![0; nodes.div_ceil(64 * 64)];
    for (gate, node) in circuit.gates.iter().zip(&node_of_gate) {
        live.nodes[*node as usize].table = gate.table;
        for (pin, signal) in gate.inputs.iter().enumerate() {
            to.gates[*signal as usize].push(node << 3 | pin as u32);
        }
    }

    // units: first by clock edge, so that each edge has a range of the hot map for itself
    let mut groups: BTreeMap<Edge, Vec<Member>> = BTreeMap::new();
    let mut by_control: BTreeMap<(Edge, Signal, Signal, bool), Vec<usize>> = BTreeMap::new();
    for (index, ff) in circuit.ffs.iter().enumerate() {
        by_control.entry(((ff.clock, ff.falling), ff.enable, ff.reset, ff.is_async)).or_default().push(index);
    }
    for ((edge, ..), ffs) in by_control {
        let group = groups.entry(edge).or_default();
        group.extend(ffs.chunks(64).map(|chunk| Member::Ffs(chunk.to_vec())));
    }
    // read ports before write ports: a RAM read and written at the same edge gives the old word
    for port in 0..2 {
        for (index, block) in circuit.blocks.iter().enumerate() {
            if let Some(clock) = block.clocks.get(port) {
                groups.entry(*clock).or_default().push(Member::Port(index, port));
            }
        }
    }

    let mut unit_of_port = vec![[NONE; 2]; circuit.blocks.len()];
    let mut ff_place = vec![0_usize; circuit.ffs.len()];
    for ((clock, falling), members) in groups {
        let first = live.units.len();
        for member in members {
            let unit = live.units.len();
            live.units.push(match member {
                Member::Port(block, port) => {
                    unit_of_port[block][port] = unit as u32;
                    Unit { block: block as u16 + 1, port: port as u8, ..Unit::default() }
                }
                Member::Ffs(ffs) => ff_unit(circuit, &ffs, unit, &mut ff_place, &mut to),
            });
        }
        live.units.resize(live.units.len().next_multiple_of(64), Unit::default());
        let range = first / 64..live.units.len() / 64;
        let clock = clocks.of(clock, &mut live.clocks);
        if falling {
            live.clocks[clock].falling = range;
        } else {
            live.clocks[clock].rising = range;
        }
    }
    live.hot = vec![0; live.units.len() / 64];

    let mut blocks = Vec::new();
    for (index, block) in circuit.blocks.iter().enumerate() {
        let node = node_of_block[index];
        for word in 0..WORDS {
            let port = usize::from(matches!(block.kind, BlockKind::Ram { .. }) && word > 0);
            wiring.word_unit.push(unit_of_port[index][port]);
            wiring.word_node.push(node.unwrap_or(NONE));
            live.words.push(0);
        }
        for (number, signal) in block.inputs.iter().enumerate() {
            let (word, bit, _) = blocks::place(&block.kind, number);
            let word = index * WORDS + word;
            live.words[word] |= u32::from(*signal == HIGH) << bit;
            to.listen(*signal, listener::WORD, word << 5 | bit);
        }
        let model = match &block.kind {
            BlockKind::Ram { read_mode, write_mode, words } => Model::Ram(Ram::new(*read_mode, *write_mode, words.clone())),
            BlockKind::Spram => Model::Spram(Spram::default()),
            BlockKind::Mac(settings) => Model::Mac(Mac::new(settings.clone())),
        };
        if let Some(node) = node {
            live.nodes[node as usize].block = index as u16 + 1;
        }
        let spans = wiring.block_spans.len() as u32;
        wiring.block_spans.resize(wiring.block_spans.len() + block.outputs.len(), Span::default());
        blocks.push(BlockState { model, out: 0, spans, node, reader: unit_of_port[index][0] });
    }

    live.watched = vec![0; watched.len().div_ceil(64)];
    for (index, signal) in watched.iter().enumerate() {
        live.watched[index >> 6] |= u64::from(*signal == HIGH) << (index & 63);
        to.listen(*signal, listener::WATCH, index);
    }

    // clocks from outside sample before anything moves, clocks from the circuit after the gates have settled
    let mut from_outside = vec![false; count];
    for signal in inputs {
        from_outside[*signal as usize] = true;
    }
    for (signal, clock) in &clocks.0 {
        if !from_outside[*signal as usize] {
            to.listen(*signal, listener::CLOCK, *clock);
        }
    }

    let signals = signals(circuit, inputs, watched, &node_of_gate, nodes, &ff_place, live.units.len(), &clocks);

    let spans = lay_out(&to, &mut wiring.listeners);
    for (gate, node) in circuit.gates.iter().zip(&node_of_gate) {
        live.nodes[*node as usize].span = spans[gate.out as usize];
    }
    wiring.ff_spans = vec![Span::default(); live.units.len() * 64];
    for (ff, place) in circuit.ffs.iter().zip(&ff_place) {
        wiring.ff_spans[*place] = spans[ff.q as usize];
    }
    for (block, state) in circuit.blocks.iter().zip(&blocks) {
        for (index, signal) in block.outputs.iter().enumerate() {
            wiring.block_spans[state.spans as usize + index] = spans[*signal as usize];
        }
    }
    wiring.inputs = inputs.iter().map(|s| (spans[*s as usize], clocks.0.get(s).map(|c| *c as u32))).collect();
    Engine::new(signals, wiring, live, blocks)
}

#[allow(clippy::too_many_arguments)]
fn signals(
    circuit: &Circuit,
    inputs: &[Signal],
    watched: &[Signal],
    node_of_gate: &[u32],
    nodes: usize,
    ff_place: &[usize],
    units: usize,
    clocks: &Clocks,
) -> Signals {
    let mut gates = vec![(Vec::new(), LOW); nodes];
    for (gate, node) in circuit.gates.iter().zip(node_of_gate) {
        gates[*node as usize] = (gate.inputs.clone(), gate.out);
    }
    let (mut ffs, mut controls) = (vec![[LOW; 2]; units * 64], vec![[LOW; 2]; units]);
    for (ff, place) in circuit.ffs.iter().zip(ff_place) {
        ffs[*place] = [ff.d, ff.q];
        controls[place >> 6] = [ff.enable, ff.reset];
    }
    let blocks = circuit.blocks.iter().enumerate().map(|(index, block)| {
        let place = |number: usize| {
            let (word, bit, _) = blocks::place(&block.kind, number);
            ((index * WORDS + word) << 5 | bit) as u32
        };
        let inputs = block.inputs.iter().enumerate().map(|(number, signal)| (*signal, place(number)));
        BlockSignals { inputs: inputs.collect(), outputs: block.outputs.clone() }
    });
    let mut clock_signals = vec![LOW; clocks.0.len()];
    clocks.0.iter().for_each(|(signal, clock)| clock_signals[*clock] = *signal);
    Signals {
        gates,
        ffs,
        controls,
        clocks: clock_signals,
        blocks: blocks.collect(),
        inputs: inputs.to_vec(),
        watched: watched.to_vec(),
    }
}

/// Clock wire, falling edge.
type Edge = (Signal, bool);

enum Member {
    Ffs(Vec<usize>),
    Port(usize, usize),
}

#[derive(Default)]
struct Clocks(BTreeMap<Signal, usize>);

impl Clocks {
    fn of(&mut self, signal: Signal, nets: &mut Vec<ClockNet>) -> usize {
        *self.0.entry(signal).or_insert_with(|| {
            nets.push(ClockNet::default());
            nets.len() - 1
        })
    }
}

fn ff_unit(circuit: &Circuit, ffs: &[usize], unit: usize, place: &mut [usize], to: &mut Collector) -> Unit {
    let first = &circuit.ffs[ffs[0]];
    let mut state = Unit { is_async: first.is_async, ..Unit::default() };
    state.control |= if first.enable == HIGH { ENABLED } else { 0 };
    state.control |= if first.reset == HIGH { RESETTING } else { 0 };
    to.listen(first.enable, listener::ENABLE, unit);
    to.listen(first.reset, listener::RESET, unit);
    for (bit, index) in ffs.iter().enumerate() {
        let ff = &circuit.ffs[*index];
        place[*index] = unit << 6 | bit;
        state.used |= 1 << bit;
        state.reset_to |= u64::from(ff.set) << bit;
        // all outputs start low
        state.pending |= u64::from(ff.d == HIGH) << bit;
        to.listen(ff.d, listener::DATA, unit << 6 | bit);
    }
    state
}

/// One list with the listeners of all signals. The constants have none: they never change.
fn lay_out(to: &Collector, listeners: &mut Vec<u32>) -> Vec<Span> {
    let mut spans = Vec::with_capacity(to.gates.len());
    for (signal, (gates, others)) in to.gates.iter().zip(&to.others).enumerate() {
        if signal == LOW as usize || signal == HIGH as usize {
            spans.push(Span::default());
            continue;
        }
        let start = listeners.len() as u32;
        // more gates than fit the count are an impossible fan-out on these chips
        let gates = &gates[..gates.len().min(usize::from(u16::MAX))];
        listeners.extend(gates);
        listeners.extend(others);
        spans.push(Span { start, gates: gates.len() as u16, others: others.len() as u32 });
    }
    spans
}

/// Node numbers for gates and for the blocks that react without a clock, so that readers come after what they read.
fn place_nodes(circuit: &Circuit) -> (Vec<u32>, Vec<Option<u32>>) {
    #[derive(Clone, Copy)]
    enum Item {
        Gate(usize),
        Block(usize),
    }
    let mut origin: Vec<Option<Item>> = vec![None; circuit.signals as usize];
    let mut items = Vec::new();
    for (index, gate) in circuit.gates.iter().enumerate() {
        origin[gate.out as usize] = Some(Item::Gate(index));
        items.push(Item::Gate(index));
    }
    for (index, block) in circuit.blocks.iter().enumerate() {
        if matches!(block.kind, BlockKind::Mac(_)) {
            block.outputs.iter().filter(|s| **s > HIGH).for_each(|s| origin[*s as usize] = Some(Item::Block(index)));
            items.push(Item::Block(index));
        }
    }
    let mut gates = vec![NONE; circuit.gates.len()];
    let mut blocks = vec![None; circuit.blocks.len()];
    let mut seen_gates = vec![false; circuit.gates.len()];
    let mut seen_blocks = vec![false; circuit.blocks.len()];
    let mut next = 0;
    let mut stack: Vec<(Item, usize)> = Vec::new();
    let mut open = |item: Item| match item {
        Item::Gate(i) => !std::mem::replace(&mut seen_gates[i], true),
        Item::Block(i) => !std::mem::replace(&mut seen_blocks[i], true),
    };
    for start in items {
        if !open(start) {
            continue;
        }
        stack.push((start, 0));
        while let Some((item, pin)) = stack.last_mut() {
            let inputs = match *item {
                Item::Gate(i) => &circuit.gates[i].inputs,
                Item::Block(i) => &circuit.blocks[i].inputs,
            };
            if let Some(input) = inputs.get(*pin) {
                *pin += 1;
                if let Some(before) = origin[*input as usize]
                    && open(before)
                {
                    stack.push((before, 0));
                }
            } else {
                match *item {
                    Item::Gate(i) => gates[i] = next,
                    Item::Block(i) => blocks[i] = Some(next),
                }
                next += 1;
                stack.pop();
            }
        }
    }
    (gates, blocks)
}
