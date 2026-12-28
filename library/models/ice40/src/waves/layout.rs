//! Puts a circuit into the order in which the wave evaluator goes through it.
use super::wave::Wave;
use super::{BlockState, ClockInput, Derived, Domain, Gate, Input, Loop, Node, Run, STEPS, Unit, Waves, blocks::Log};
use crate::blocks::{Mac, Model, Ram, Spram};
use crate::circuit::{BlockKind, Circuit, HIGH, LOW, Signal};
use std::collections::BTreeMap;

const NONE: u32 = u32::MAX;

/// For every place in the order whether it is in a loop, and where the loop ends; without one that is the next place.
#[derive(Default)]
struct Loops {
    end: Vec<u32>,
    is_loop: Vec<bool>,
}

impl Loops {
    fn has(&self, rank: usize) -> bool {
        self.is_loop[rank]
    }
}

/// Everything that has a place in the order, and what depends on what.
struct Graph {
    nodes: Vec<Node>,
    /// The node that makes each signal.
    maker: Vec<u32>,
    after: Vec<Vec<u32>>,
}

/// `None` when the circuit has gates in a loop without a flip-flop: a latch or a ring oscillator, whose state is not in
/// any flip-flop. `inputs` are the signals that `Waves::set` moves, `watched` those that `Waves::watched` tells.
pub fn compile(circuit: &Circuit, inputs: &[Signal], watched: &[Signal]) -> Option<Waves> {
    let count = circuit.signals as usize;
    let mut domains = Domains::default();
    let mut units = Vec::new();
    let mut ff_place = vec![0; circuit.ffs.len()];
    let mut groups: BTreeMap<(Signal, bool, Signal, Signal, bool), Vec<usize>> = BTreeMap::new();
    for (index, ff) in circuit.ffs.iter().enumerate() {
        groups.entry((ff.clock, ff.falling, ff.enable, ff.reset, ff.is_async)).or_default().push(index);
    }
    for ((clock, falling, enable, reset, is_async), members) in groups {
        let domain = domains.of(clock, falling);
        for members in members.chunks(64) {
            let mut unit = Unit { domain, enable, reset, is_async, made_of: [Wave::HIGH; 3], ..Unit::default() };
            for (at, member) in members.iter().enumerate() {
                ff_place[*member] = units.len() << 6 | at;
                unit.used |= 1 << at;
                unit.reset_to |= u64::from(circuit.ffs[*member].set) << at;
            }
            domains.list[domain as usize].units.push(units.len() as u32);
            units.push(unit);
        }
    }
    let is_read = read_signals(circuit, watched);
    let mut blocks = Vec::new();
    for (index, block) in circuit.blocks.iter().enumerate() {
        let of_ports: Vec<u32> = block.clocks.iter().map(|(clock, falling)| domains.of(*clock, *falling)).collect();
        for (port, domain) in of_ports.iter().enumerate() {
            domains.list[*domain as usize].others.push((index << 1 | port) as u32);
        }
        let is_wired = |output: usize| block.outputs.get(output).is_some_and(|signal| is_read[*signal as usize]);
        let (model, is_registered) = match &block.kind {
            BlockKind::Ram { read_mode, write_mode, words } => {
                (Model::Ram(Ram::new(*read_mode, *write_mode, words.clone())), false)
            }
            BlockKind::Spram => (Model::Spram(Spram::default()), false),
            BlockKind::Mac(settings) => {
                (Model::Mac(Mac::new(settings.clone())), settings.has_registers(is_wired(32) || is_wired(33)))
            }
        };
        blocks.push(BlockState {
            model,
            inputs: block.inputs.clone(),
            // the constant stands for an output that nobody reads
            outputs: block.outputs.iter().map(|signal| if is_read[*signal as usize] { *signal } else { LOW }).collect(),
            out: 0,
            domains: [of_ports[0], of_ports.get(1).copied().unwrap_or(of_ports[0])],
            ranks: [0; 2],
            is_registered,
            waits: [false; 2],
            touched: false,
            log: Log::default(),
        });
    }

    let mut ff_data = vec![LOW; units.len() * 64];
    let mut ff_out = vec![LOW; units.len() * 64];
    for (ff, place) in circuit.ffs.iter().zip(&ff_place) {
        (ff_data[*place], ff_out[*place]) = (ff.d, ff.q);
    }
    let graph = Graph::new(circuit, &units, &ff_place);
    let (order, loops) = graph.order(circuit, &units, &ff_data)?;

    let mut listeners_of: Vec<Vec<u32>> = vec![Vec::new(); count];
    let mut ff_rank = vec![0; units.len() * 64];
    for (rank, node) in order.iter().enumerate() {
        let rank = rank as u32;
        match *node {
            Node::Ff(place) => ff_rank[place as usize] = rank,
            Node::Read(index) | Node::Block(index) => blocks[index as usize].ranks[0] = rank,
            Node::Write(index) => blocks[index as usize].ranks[1] = rank,
            Node::Gate(_) | Node::Control(_) => {}
        }
        for signal in reads(circuit, &units, &ff_data, *node) {
            let list = &mut listeners_of[signal as usize];
            if signal > HIGH && list.last() != Some(&rank) {
                list.push(rank);
            }
        }
    }
    let mut listeners: Vec<u32> = Vec::new();
    let mut spans = [Vec::with_capacity(count), Vec::with_capacity(count)];
    for list in &listeners_of {
        let start = listeners.len() as u32;
        let (looped, straight): (Vec<u32>, Vec<u32>) = list.iter().partition(|rank| loops.has(**rank as usize));
        listeners.extend(&looped);
        listeners.extend(&straight);
        spans[0].push((start, list.len() as u32));
        spans[1].push((start, looped.len() as u32));
    }

    let (gates, tables, order) = gates(circuit, order);
    let runs = runs(&order, &loops, &gates);
    let mut solved = Vec::new();
    let mut loop_of = vec![NONE; order.len()];
    let mut loop_start: Vec<u32> = (0..order.len() as u32).collect();
    for run in &runs {
        let Run::Loop(start, end) = *run else { continue };
        loop_start[start as usize..end as usize].fill(start);
        if let Some(own) = Loop::new(&order[start as usize..end as usize], &gates, &units, &ff_data, &ff_out) {
            loop_of[start as usize] = solved.len() as u32;
            solved.push(own);
        }
    }
    let clock_of = |signal: Signal| ClockInput {
        rising: domains.numbers.get(&(signal, false)).copied(),
        falling: domains.numbers.get(&(signal, true)).copied(),
    };
    let mut derived: Vec<Derived> = Vec::new();
    for (signal, _) in domains.numbers.keys() {
        if *signal > HIGH && !inputs.contains(signal) && derived.last().is_none_or(|d| d.signal != *signal) {
            derived.push(Derived { signal: *signal, edges: clock_of(*signal), level: false });
        }
    }
    let inputs: Vec<Input> = inputs
        .iter()
        .map(|signal| Input {
            signal: *signal,
            clock: clock_of(*signal),
            is_read: !listeners_of[*signal as usize].is_empty() || watched.contains(signal),
        })
        .collect();
    let mut wave = vec![Wave::LOW; count];
    wave[HIGH as usize] = Wave::HIGH;
    let words = order.len().div_ceil(64);
    let mut in_loop = vec![0; words];
    for rank in (0..order.len()).filter(|rank| loops.has(*rank)) {
        in_loop[rank >> 6] |= 1 << (rank & 63);
    }
    let mut waves = Waves {
        gates,
        tables,
        spans,
        listeners,
        ff_data,
        ff_out,
        ff_rank,
        levels: vec![false; inputs.len()],
        inputs,
        watched_signals: watched.to_vec(),
        wave,
        is_active: vec![false; count],
        active: Vec::new(),
        dirty: vec![0; words],
        summary: vec![0; words.div_ceil(64)],
        units,
        touched_units: Vec::new(),
        domains: domains.list,
        derived,
        blocks,
        times: [0; STEPS],
        steps: 0,
        here: 0,
        limit: 0,
        length: 4,
        used_steps: 8 * STEPS,
        blocks_done: 0,
        changes: Wave::LOW,
        changing: Vec::new(),
        ticked: Vec::new(),
        started: Vec::new(),
        is_planned: false,
        last_step: None,
        watched: vec![0; watched.len().div_ceil(64)],
        watched_changed: true,
        oscillates: false,
        evaluations: 0,
        order,
        loop_end: loops.end,
        loop_start,
        loops: solved,
        loop_of,
        locals: Vec::new(),
        runs,
        in_loop,
        is_dense: false,
        was_busy: false,
        goes_back: false,
        stored: 0,
        all_active: false,
    };
    // everything is low; one look at everything makes it true
    for rank in 0..waves.order.len() as u32 {
        waves.mark(rank);
    }
    waves.propagate();
    waves.settle_ticks();
    waves.look_at_watched();
    Some(waves)
}

fn read_signals(circuit: &Circuit, watched: &[Signal]) -> Vec<bool> {
    let mut is_read = vec![false; circuit.signals as usize];
    let gates = circuit.gates.iter().flat_map(|gate| gate.inputs.iter().copied());
    let ffs = circuit.ffs.iter().flat_map(|ff| [ff.d, ff.clock, ff.enable, ff.reset]);
    let blocks = circuit.blocks.iter().flat_map(|block| block.inputs.iter().copied().chain(block.clocks.iter().map(|c| c.0)));
    gates.chain(ffs).chain(blocks).chain(watched.iter().copied()).for_each(|signal| is_read[signal as usize] = true);
    (is_read[LOW as usize], is_read[HIGH as usize]) = (false, false);
    is_read
}

#[derive(Default)]
struct Domains {
    numbers: BTreeMap<(Signal, bool), u32>,
    list: Vec<Domain>,
}

impl Domains {
    fn of(&mut self, clock: Signal, falling: bool) -> u32 {
        *self.numbers.entry((clock, falling)).or_insert_with(|| {
            self.list.push(Domain::default());
            self.list.len() as u32 - 1
        })
    }
}

/// The gates in their order, their tables in the form that `look_up` takes, each table once, and the order with the new
/// numbers of the gates.
fn gates(circuit: &Circuit, mut order: Vec<Node>) -> (Vec<Gate>, Vec<[u64; 16]>, Vec<Node>) {
    let mut numbers: BTreeMap<u16, u32> = BTreeMap::new();
    let mut tables = Vec::new();
    let mut gates = Vec::with_capacity(circuit.gates.len());
    for node in &mut order {
        let Node::Gate(index) = node else { continue };
        let gate = &circuit.gates[*index as usize];
        let used = (1 << gate.inputs.len()) - 1;
        // inputs that are not there make no difference
        let table = (0..16).fold(0_u16, |table, i| table | ((gate.table >> (i & used) & 1) as u16) << i);
        let number = *numbers.entry(table).or_insert_with(|| {
            tables.push(split(table));
            tables.len() as u32 - 1
        });
        let mut inputs = [LOW; 4];
        inputs.iter_mut().zip(&gate.inputs).for_each(|(slot, signal)| *slot = *signal);
        *index = gates.len() as u32;
        gates.push(Gate { inputs, out: gate.out, table: number });
    }
    (gates, tables, order)
}
fn runs(order: &[Node], loops: &Loops, gates: &[Gate]) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut rank = 0;
    while rank < order.len() {
        let (start, end) = (rank as u32, loops.end[rank]);
        let gate = |index: u32| match gates[index as usize].inputs {
            [_, _, LOW, LOW] => Run::Gates2(index, index + 1),
            [_, _, _, LOW] => Run::Gates3(index, index + 1),
            _ => Run::Gates4(index, index + 1),
        };
        let run = match order[rank] {
            _ if loops.has(rank) => Run::Loop(start, end),
            Node::Gate(index) => gate(index),
            _ => Run::Others(start, end),
        };
        match (runs.last_mut(), run) {
            (Some(Run::Gates2(_, last)), Run::Gates2(from, to))
            | (Some(Run::Gates3(_, last)), Run::Gates3(from, to))
            | (Some(Run::Gates4(_, last)), Run::Gates4(from, to))
            | (Some(Run::Others(_, last)), Run::Others(from, to))
                if *last == from =>
            {
                *last = to;
            }
            _ => runs.push(run),
        }
        rank = end as usize;
    }
    runs
}
/// See `look_up`: for each of the four values of the inputs 2 and 3 the factors of 1, a, b and a&b.
fn split(table: u16) -> [u64; 16] {
    let word = |level: bool| if level { u64::MAX } else { 0 };
    let mut parts = [0; 16];
    for i in 0..4 {
        let [none, a, b, both] = [0, 1, 2, 3].map(|at| table >> (4 * i + at) & 1 == 1);
        parts[i] = word(none);
        parts[4 + i] = word(none ^ a);
        parts[8 + i] = word(none ^ b);
        parts[12 + i] = word(none ^ a ^ b ^ both);
    }
    parts
}

/// The signals that a node looks at.
fn reads(circuit: &Circuit, units: &[Unit], ff_data: &[Signal], node: Node) -> Vec<Signal> {
    match node {
        Node::Gate(index) => circuit.gates[index as usize].inputs.clone(),
        Node::Control(index) => vec![units[index as usize].enable, units[index as usize].reset],
        Node::Ff(place) => vec![ff_data[place as usize]],
        Node::Read(index) => circuit.blocks[index as usize].inputs[..13].to_vec(),
        Node::Write(index) => circuit.blocks[index as usize].inputs[13..].to_vec(),
        Node::Block(index) => circuit.blocks[index as usize].inputs.clone(),
    }
}

impl Graph {
    fn new(circuit: &Circuit, units: &[Unit], ff_place: &[usize]) -> Self {
        let mut nodes: Vec<Node> = (0..circuit.gates.len() as u32).map(Node::Gate).collect();
        let mut maker = vec![NONE; circuit.signals as usize];
        circuit.gates.iter().enumerate().for_each(|(index, gate)| maker[gate.out as usize] = index as u32);
        for index in 0..units.len() as u32 {
            nodes.push(Node::Control(index));
        }
        for (ff, place) in circuit.ffs.iter().zip(ff_place) {
            maker[ff.q as usize] = nodes.len() as u32;
            nodes.push(Node::Ff(*place as u32));
        }
        for (index, block) in circuit.blocks.iter().enumerate() {
            for output in block.outputs.iter().filter(|signal| **signal > HIGH) {
                maker[*output as usize] = nodes.len() as u32;
            }
            if matches!(block.kind, BlockKind::Ram { .. }) {
                nodes.extend([Node::Read(index as u32), Node::Write(index as u32)]);
            } else {
                nodes.push(Node::Block(index as u32));
            }
        }
        let after = vec![Vec::new(); nodes.len()];
        Self { nodes, maker, after }
    }

    /// Everything after what it depends on, and the members of a loop side by side: gates first, as they depend on each
    /// other, then the flip-flops.
    fn order(mut self, circuit: &Circuit, units: &[Unit], ff_data: &[Signal]) -> Option<(Vec<Node>, Loops)> {
        let control = circuit.gates.len() as u32;
        // what each node needs at once, without a clock in between
        let mut at_once: Vec<Vec<u32>> = vec![Vec::new(); self.nodes.len()];
        for index in 0..self.nodes.len() {
            let node = self.nodes[index];
            let mut needs: Vec<u32> = Vec::new();
            for signal in reads(circuit, units, ff_data, node) {
                let maker = self.maker[signal as usize];
                if maker != NONE {
                    self.after[maker as usize].push(index as u32);
                    needs.push(maker);
                }
            }
            if let Node::Ff(place) = node {
                self.after[(control + (place >> 6)) as usize].push(index as u32);
            }
            at_once[index] = match node {
                Node::Gate(_) => needs,
                Node::Block(block) if matches!(circuit.blocks[block as usize].kind, BlockKind::Mac(_)) => needs,
                Node::Ff(place) if units[(place >> 6) as usize].is_async => vec![control + (place >> 6)],
                Node::Control(unit) if units[unit as usize].is_async => {
                    let maker = self.maker[units[unit as usize].reset as usize];
                    if maker == NONE { Vec::new() } else { vec![maker] }
                }
                _ => Vec::new(),
            };
        }
        let depth = depths(&at_once)?;
        let mut order = Vec::with_capacity(self.nodes.len());
        let mut loops = Loops::default();
        for mut group in self.by_level(circuit, groups(&self.after)) {
            group.sort_by_key(|index| {
                let class = match self.nodes[*index as usize] {
                    Node::Gate(_) | Node::Block(_) => 0,
                    Node::Control(_) => 1,
                    Node::Ff(_) | Node::Read(_) | Node::Write(_) => 2,
                };
                (class, depth[*index as usize], *index)
            });
            order.extend(group.iter().map(|index| self.nodes[*index as usize]));
            // a memory may feed its own address
            let is_loop = group.len() > 1 || self.after[group[0] as usize].contains(&group[0]);
            loops.end.resize(order.len(), order.len() as u32);
            loops.is_loop.resize(order.len(), is_loop);
        }
        Some((order, loops))
    }
}

impl Graph {
    /// Groups that do not depend on each other side by side, alike next to alike. They come in a possible order already.
    fn by_level(&self, circuit: &Circuit, groups: Vec<Vec<u32>>) -> Vec<Vec<u32>> {
        let mut level = vec![0_u32; self.nodes.len()];
        let mut keyed: Vec<((u32, u32), Vec<u32>)> = Vec::with_capacity(groups.len());
        for group in groups {
            let own = group.iter().map(|index| level[*index as usize]).max().unwrap_or(0);
            for next in group.iter().flat_map(|index| &self.after[*index as usize]) {
                level[*next as usize] = level[*next as usize].max(own + 1);
            }
            let class = match self.nodes[group[0] as usize] {
                _ if group.len() > 1 || self.after[group[0] as usize].contains(&group[0]) => 0,
                Node::Gate(index) => circuit.gates[index as usize].inputs.len().clamp(2, 4) as u32,
                Node::Control(_) => 5,
                Node::Ff(_) => 6,
                Node::Read(_) | Node::Write(_) | Node::Block(_) => 7,
            };
            keyed.push(((own, class), group));
        }
        keyed.sort_by_key(|(key, _)| *key);
        keyed.into_iter().map(|(_, group)| group).collect()
    }
}

/// How many nodes are in front of each, or `None` when they form a loop.
fn depths(needs: &[Vec<u32>]) -> Option<Vec<u32>> {
    let mut after: Vec<Vec<u32>> = vec![Vec::new(); needs.len()];
    let mut open: Vec<usize> = needs.iter().map(Vec::len).collect();
    for (index, needs) in needs.iter().enumerate() {
        for need in needs {
            after[*need as usize].push(index as u32);
        }
    }
    let mut depth = vec![0; needs.len()];
    let mut ready: Vec<u32> = (0..needs.len() as u32).filter(|index| open[*index as usize] == 0).collect();
    let mut done = 0;
    while let Some(index) = ready.pop() {
        done += 1;
        for next in &after[index as usize] {
            let next = *next as usize;
            depth[next] = depth[next].max(depth[index as usize] + 1);
            open[next] -= 1;
            if open[next] == 0 {
                ready.push(next as u32);
            }
        }
    }
    (done == needs.len()).then_some(depth)
}

/// The strongly connected groups of a graph, each after all those that lead to it (Tarjan's algorithm, without recursion).
fn groups(after: &[Vec<u32>]) -> Vec<Vec<u32>> {
    let count = after.len();
    let (mut number, mut lowest) = (vec![NONE; count], vec![0; count]);
    let mut is_open = vec![false; count];
    let (mut open, mut found) = (Vec::new(), Vec::new());
    let mut next = 0;
    let mut way: Vec<(u32, usize)> = Vec::new();
    for start in 0..count as u32 {
        if number[start as usize] != NONE {
            continue;
        }
        way.push((start, 0));
        while let Some((node, edge)) = way.last_mut() {
            let at = *node as usize;
            if *edge == 0 {
                (number[at], lowest[at]) = (next, next);
                next += 1;
                open.push(*node);
                is_open[at] = true;
            }
            if let Some(to) = after[at].get(*edge) {
                *edge += 1;
                let to = *to as usize;
                if number[to] == NONE {
                    way.push((to as u32, 0));
                } else if is_open[to] {
                    lowest[at] = lowest[at].min(number[to]);
                }
                continue;
            }
            way.pop();
            if let Some((before, _)) = way.last() {
                lowest[*before as usize] = lowest[*before as usize].min(lowest[at]);
            }
            if lowest[at] == number[at] {
                let first = open.iter().rposition(|n| *n as usize == at).unwrap_or(0);
                let group = open.split_off(first);
                for member in &group {
                    is_open[*member as usize] = false;
                }
                found.push(group);
            }
        }
    }
    found.reverse();
    found
}
