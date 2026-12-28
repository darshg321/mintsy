//! Lays out a circuit for the evaluator: numbers the gates by depth, puts flip-flops with the same clock, enable and reset
//! into units, and lists for every wire who listens to it.
use crate::circuit::{Circuit, HIGH, LOW, Port, Role, Signal};
use crate::engine::{
    BlockState, ClockNet, ENABLED, Engine, Live, Node, PortSignals, PortState, RESETTING, Signals, Span, Unit, Wiring, listener,
};
use crate::model::Model;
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
pub fn compile<M: Model>(circuit: &Circuit<M>, inputs: &[Signal], watched: &[Signal]) -> Engine<M> {
    let count = circuit.signals as usize;
    let mut to = Collector { gates: vec![Vec::new(); count], others: vec![Vec::new(); count] };
    let mut live = Live::default();
    let mut wiring = Wiring::default();
    let mut clocks = Clocks::default();

    // the gates come in order from the optimiser; the free part of a multiplier goes in where its inputs are ready
    let all_ports: Vec<&Port> = circuit.ports().collect();
    let (node_of_gate, node_of_port) = place_nodes(circuit, &all_ports);
    let nodes = circuit.gates.len() + node_of_port.iter().flatten().count();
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
    for writes in [false, true] {
        for (index, port) in all_ports.iter().enumerate().filter(|(_, port)| (port.role == Role::Write) == writes) {
            if let Some(clock) = port.clock {
                groups.entry(clock).or_default().push(Member::Port(index));
            }
        }
    }

    let mut unit_of_port = vec![NONE; all_ports.len()];
    let mut ff_place = vec![0_usize; circuit.ffs.len()];
    for ((clock, falling), members) in groups {
        let first = live.units.len();
        for member in members {
            let unit = live.units.len();
            live.units.push(match member {
                Member::Port(port) => {
                    unit_of_port[port] = unit as u32;
                    let is_write = all_ports[port].role == Role::Write;
                    Unit { port: port as u32 + 1, is_write, ..Unit::default() }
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

    let mut blocks: Vec<BlockState<M>> = Vec::new();
    let mut ports: Vec<PortState> = Vec::new();
    for block in &circuit.blocks {
        let (mut units, mut nodes) = (Vec::new(), Vec::new());
        let writers = block.ports.iter().filter(|port| port.role == Role::Write).count();
        for (number, port) in block.ports.iter().enumerate() {
            let index = ports.len();
            let (unit, node) = (unit_of_port[index], node_of_port[index]);
            // with a second write port, a write that made no difference may do so now
            if port.role == Role::Read || port.role == Role::Write && writers > 1 {
                units.push(unit);
            } else if port.role == Role::Look {
                nodes.extend(node);
            }
            let first = live.words.len();
            for signals in port.inputs.chunks(64) {
                let word = live.words.len();
                live.words.push(0);
                wiring.word_unit.push(unit);
                wiring.word_node.push(node.unwrap_or(NONE));
                for (bit, signal) in signals.iter().enumerate() {
                    live.words[word] |= u64::from(*signal == HIGH) << bit;
                    to.listen(*signal, listener::WORD, word << 6 | bit);
                }
            }
            if let Some(node) = node {
                live.nodes[node as usize] = Node { table: index as u64, is_port: true, ..Node::default() };
            }
            let spans = wiring.port_spans.len() as u32;
            wiring.port_spans.resize(wiring.port_spans.len() + port.outputs.len(), Span::default());
            ports.push(PortState {
                block: blocks.len() as u32,
                number: number as u32,
                out: 0,
                spans,
                words: first..live.words.len(),
                node,
                looks: port.role == Role::Look,
            });
        }
        blocks.push(BlockState { model: block.model.clone(), units, nodes });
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
    let start = start(circuit, &ff_place);

    let spans = lay_out(&to, &mut wiring.listeners);
    for (gate, node) in circuit.gates.iter().zip(&node_of_gate) {
        live.nodes[*node as usize].span = spans[gate.out as usize];
    }
    wiring.ff_spans = vec![Span::default(); live.units.len() * 64];
    for (ff, place) in circuit.ffs.iter().zip(&ff_place) {
        wiring.ff_spans[*place] = spans[ff.q as usize];
    }
    for (port, state) in all_ports.iter().zip(&ports) {
        for (index, signal) in port.outputs.iter().enumerate() {
            wiring.port_spans[state.spans as usize + index] = spans[*signal as usize];
        }
    }
    wiring.inputs = inputs.iter().map(|s| (spans[*s as usize], clocks.0.get(s).map(|c| *c as u32))).collect();
    Engine::new(signals, wiring, live, blocks, ports, start)
}

/// Units with flip-flops that start high, and which these are.
fn start<M>(circuit: &Circuit<M>, ff_place: &[usize]) -> Vec<(u32, u64)> {
    let mut units: BTreeMap<u32, u64> = BTreeMap::new();
    for (_, place) in circuit.ffs.iter().zip(ff_place).filter(|(ff, _)| ff.starts_high) {
        *units.entry((place >> 6) as u32).or_default() |= 1 << (place & 63);
    }
    units.into_iter().collect()
}

#[allow(clippy::too_many_arguments)]
fn signals<M>(
    circuit: &Circuit<M>,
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
    let ports = circuit.ports().map(|port| PortSignals { inputs: port.inputs.clone(), outputs: port.outputs.clone() });
    let mut clock_signals = vec![LOW; clocks.0.len()];
    clocks.0.iter().for_each(|(signal, clock)| clock_signals[*clock] = *signal);
    Signals {
        gates,
        ffs,
        controls,
        clocks: clock_signals,
        ports: ports.collect(),
        inputs: inputs.to_vec(),
        watched: watched.to_vec(),
    }
}

/// Clock wire, falling edge.
type Edge = (Signal, bool);

enum Member {
    Ffs(Vec<usize>),
    Port(usize),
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

fn ff_unit<M>(circuit: &Circuit<M>, ffs: &[usize], unit: usize, place: &mut [usize], to: &mut Collector) -> Unit {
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
        // it is changed at once where an output starts high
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
fn place_nodes<M>(circuit: &Circuit<M>, ports: &[&Port]) -> (Vec<u32>, Vec<Option<u32>>) {
    #[derive(Clone, Copy)]
    enum Item {
        Gate(usize),
        Port(usize),
    }
    let mut origin: Vec<Option<Item>> = vec![None; circuit.signals as usize];
    let mut items = Vec::new();
    for (index, gate) in circuit.gates.iter().enumerate() {
        origin[gate.out as usize] = Some(Item::Gate(index));
        items.push(Item::Gate(index));
    }
    for (index, port) in ports.iter().enumerate().filter(|(_, port)| matches!(port.role, Role::Look | Role::Logic)) {
        port.outputs.iter().filter(|s| **s > HIGH).for_each(|s| origin[*s as usize] = Some(Item::Port(index)));
        items.push(Item::Port(index));
    }
    let mut gates = vec![NONE; circuit.gates.len()];
    let mut nodes = vec![None; ports.len()];
    let mut seen_gates = vec![false; circuit.gates.len()];
    let mut seen_ports = vec![false; ports.len()];
    let mut next = 0;
    let mut stack: Vec<(Item, usize)> = Vec::new();
    let mut open = |item: Item| match item {
        Item::Gate(i) => !std::mem::replace(&mut seen_gates[i], true),
        Item::Port(i) => !std::mem::replace(&mut seen_ports[i], true),
    };
    for start in items {
        if !open(start) {
            continue;
        }
        stack.push((start, 0));
        while let Some((item, pin)) = stack.last_mut() {
            let inputs = match *item {
                Item::Gate(i) => &circuit.gates[i].inputs,
                Item::Port(i) => &ports[i].inputs,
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
                    Item::Port(i) => nodes[i] = Some(next),
                }
                next += 1;
                stack.pop();
            }
        }
    }
    (gates, nodes)
}
