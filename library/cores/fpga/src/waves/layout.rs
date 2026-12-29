//! Puts a circuit into the order in which the wave evaluator goes through it.
use super::blocks::{Log, Rows};
use super::plan::{Build, Plan, Planned};
use super::wave::Wave;
use super::{BlockState, ClockInput, Derived, Domain, Gate, Input, Loop, NONE, Node, PortState, STEPS, TRUST, Unit, Waves, bits};
use crate::circuit::{Circuit, HIGH, LOW, Port, Role, Signal};
use crate::model::Model;
use crate::streams::Streams;
use std::collections::BTreeMap;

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
pub fn compile<M: Model>(circuit: &Circuit<M>, inputs: &[Signal], watched: &[Signal]) -> Option<Waves<M>> {
    compile_part(circuit, inputs, watched, &[])
}
/// The same for a part of a circuit. Others take the signals in `exports`.
pub(crate) fn compile_part<M: Model>(
    circuit: &Circuit<M>,
    inputs: &[Signal],
    watched: &[Signal],
    exports: &[Signal],
) -> Option<Waves<M>> {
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
                unit.q |= u64::from(circuit.ffs[*member].starts_high) << at;
            }
            domains.list[domain as usize].units.push(units.len() as u32);
            units.push(unit);
        }
    }
    let is_read = read_signals(circuit, watched, exports);
    let all_ports: Vec<&Port> = circuit.ports().collect();
    let mut blocks = Vec::new();
    let mut ports = Vec::new();
    for block in &circuit.blocks {
        let first = ports.len() as u32;
        for (number, port) in block.ports.iter().enumerate() {
            let is_wired = |output: usize| port.outputs.get(output).is_some_and(|signal| is_read[*signal as usize]);
            let domain = port.clock.map_or(NONE, |(clock, falling)| domains.of(clock, falling));
            if domain != NONE {
                domains.list[domain as usize].ports.push(ports.len() as u32);
            }
            ports.push(PortState {
                block: blocks.len() as u32,
                number: number as u32,
                role: port.role,
                inputs: port.inputs.clone(),
                enables: port.enables.clone(),
                // the constant stands for an output that nobody reads
                outputs: port.outputs.iter().map(|signal| if is_read[*signal as usize] { *signal } else { LOW }).collect(),
                out: 0,
                domain,
                rank: 0,
                is_registered: domain != NONE && port.role == Role::Logic && block.model.is_registered(&is_wired),
                waits: false,
                is_computed: false,
                rows: Rows::default(),
            });
        }
        blocks.push(BlockState {
            model: block.model.clone(),
            ports: first..ports.len() as u32,
            writers: block.ports.iter().filter(|port| port.role == Role::Write).count(),
            touched: false,
            log: Log::default(),
        });
    }

    let mut ff_data = vec![LOW; units.len() * 64];
    let mut ff_out = vec![LOW; units.len() * 64];
    for (ff, place) in circuit.ffs.iter().zip(&ff_place) {
        (ff_data[*place], ff_out[*place]) = (ff.d, ff.q);
    }
    let graph = Graph::new(circuit, &all_ports, &units, &ff_place);
    let (order, loops, after) = graph.order(circuit, &all_ports, &units, &ff_data)?;

    let mut listeners_of: Vec<Vec<u32>> = vec![Vec::new(); count];
    let mut ff_rank = vec![0; units.len() * 64];
    for (rank, node) in order.iter().enumerate() {
        let rank = rank as u32;
        match *node {
            Node::Ff(place) => ff_rank[place as usize] = rank,
            Node::Port(index) => ports[index as usize].rank = rank,
            Node::Gate(_) | Node::Control(_) => {}
        }
        for signal in reads(circuit, &all_ports, &units, &ff_data, *node) {
            let list = &mut listeners_of[signal as usize];
            if signal > HIGH && list.last() != Some(&rank) {
                list.push(rank);
            }
        }
    }
    let (mut gates, tables, order) = gates(circuit, order);
    let mut solved = Vec::new();
    let mut loop_of = vec![NONE; order.len()];
    let mut loop_start: Vec<u32> = (0..order.len() as u32).collect();
    let words = order.len().div_ceil(64);
    let (mut in_loop, mut in_tried_loop) = (vec![0_u64; words], vec![0_u64; words]);
    let mut start = 0;
    while start < order.len() {
        let end = loops.end[start] as usize;
        if loops.has(start) {
            loop_start[start..end].fill(start as u32);
            let own = Loop::new(&order[start..end], &gates, &units, &ff_data, &ff_out);
            for rank in start..end {
                in_loop[rank >> 6] |= 1 << (rank & 63);
            }
            if let Some(own) = own {
                loop_of[start] = solved.len() as u32;
                solved.push(own);
            }
        }
        start = end;
    }
    let plan = Plan {
        order: &order,
        loop_end: &loops.end,
        is_loop: &loops.is_loop,
        loop_of: &loop_of,
        loops: &mut solved,
        after: &after,
        listeners: &listeners_of,
        gates: &gates,
        tables: &tables,
        units: &units,
        ports: &ports,
        ff_data: &ff_data,
        ff_out: &ff_out,
        build: Build::new(circuit.signals),
    };
    let Planned { mut dense, made, tried } = plan.lay_out();
    for start in tried {
        for rank in start as usize..loops.end[start as usize] as usize {
            in_tried_loop[rank >> 6] |= 1 << (rank & 63);
        }
    }

    let is_tried = |rank: u32| in_tried_loop[(rank >> 6) as usize] >> (rank & 63) & 1 == 1;
    for domain in &mut domains.list {
        let has_tried = |unit: &u32| bits(units[*unit as usize].used).any(|at| is_tried(ff_rank[(*unit as usize) << 6 | at]));
        let (tried, others): (Vec<u32>, Vec<u32>) = domain.units.iter().partition(|unit| has_tried(unit));
        domain.tried = tried.len();
        domain.units = [tried, others].concat();
    }

    // From here on every signal has another number: first the constants and what comes from outside, then the others as they are
    // made, and at the end those of which the optimiser has left nothing. The wires that only `dense` knows do the same among themselves.
    let mut names = vec![NONE; count + dense.inner as usize];
    for signal in &made {
        names[*signal as usize] = 0;
    }
    let (mut next, mut next_inner) = (0, count as u32);
    let others: Vec<u32> = (0..names.len() as u32).filter(|signal| names[*signal as usize] == NONE).collect();
    let is_there = |signal: &u32| *signal <= HIGH || inputs.contains(signal) || is_read.get(*signal as usize) != Some(&false);
    let (outside, gone): (Vec<u32>, Vec<u32>) = others.into_iter().partition(is_there);
    let used = count - gone.iter().filter(|signal| (**signal as usize) < count).count();
    for signal in outside.iter().chain(&made).chain(&gone) {
        let next = if (*signal as usize) < count { &mut next } else { &mut next_inner };
        names[*signal as usize] = *next;
        *next += 1;
    }
    let name = |signal: u32| names[signal as usize];
    dense.rename(name);
    solved.iter_mut().for_each(|own| own.rename(name));
    for gate in &mut gates {
        (gate.inputs, gate.out) = (gate.inputs.map(name), name(gate.out));
    }
    for unit in &mut units {
        (unit.enable, unit.reset) = (name(unit.enable), name(unit.reset));
    }
    for signal in ports.iter_mut().flat_map(|port| port.inputs.iter_mut().chain(&mut port.outputs)) {
        *signal = name(*signal);
    }
    ff_data.iter_mut().chain(&mut ff_out).for_each(|signal| *signal = name(*signal));

    let mut listeners: Vec<u32> = Vec::new();
    let mut spans = [vec![(0, 0); count], vec![(0, 0); count]];
    for (signal, list) in listeners_of.iter().enumerate() {
        let start = listeners.len() as u32;
        let (tried, others): (Vec<u32>, Vec<u32>) = list.iter().partition(|rank| is_tried(**rank));
        listeners.extend(&tried);
        listeners.extend(&others);
        let own = names[signal] as usize;
        (spans[0][own], spans[1][own]) = ((start, list.len() as u32), (start, tried.len() as u32));
    }
    let clock_of = |signal: Signal| ClockInput {
        rising: domains.numbers.get(&(signal, false)).copied(),
        falling: domains.numbers.get(&(signal, true)).copied(),
    };
    let mut derived: Vec<Derived> = Vec::new();
    for (signal, _) in domains.numbers.keys() {
        if *signal > HIGH && !inputs.contains(signal) && derived.last().is_none_or(|d| d.signal != name(*signal)) {
            derived.push(Derived { signal: name(*signal), edges: clock_of(*signal), level: false });
        }
    }
    let resets = instant_resets(circuit);
    let inputs: Vec<Input> = inputs
        .iter()
        .map(|signal| Input {
            signal: name(*signal),
            name: *signal,
            clock: clock_of(*signal),
            is_read: !listeners_of[*signal as usize].is_empty() || watched.contains(signal),
            resets: resets[*signal as usize],
        })
        .collect();
    let mut wave = vec![Wave::LOW; names.len()];
    names.truncate(count);
    wave[HIGH as usize] = Wave::HIGH;
    let watched_signals: Vec<u32> = watched.iter().map(|signal| names[*signal as usize]).collect();
    let shown: Vec<(u32, u32)> = (0..).zip(watched_signals.iter().copied()).filter(|(_, signal)| *signal > HIGH).collect();
    let mut constants = vec![0_u64; watched.len().div_ceil(64)];
    for (index, _) in watched_signals.iter().enumerate().filter(|(_, signal)| **signal == HIGH) {
        constants[index >> 6] |= 1 << (index & 63);
    }
    let mut goes_out = vec![[false; 2]; count];
    shown.iter().for_each(|(_, signal)| goes_out[*signal as usize][0] = true);
    exports.iter().for_each(|signal| goes_out[names[*signal as usize] as usize][1] = true);
    let mut waves = Waves {
        gates,
        tables: tables.into_iter().map(split).collect(),
        spans,
        listeners,
        ff_data,
        ff_out,
        ff_rank,
        levels: vec![false; inputs.len()],
        inputs,
        watched_signals,
        shown,
        names,
        used,
        wave,
        is_active: vec![false; count],
        active: Vec::new(),
        spare: Vec::new(),
        dirty: vec![0; words],
        summary: vec![0; words.div_ceil(64)],
        units,
        touched_units: Vec::new(),
        domains: domains.list,
        derived,
        blocks,
        ports,
        times: [0; STEPS],
        steps: 0,
        here: 0,
        limit: 0,
        length: 4,
        used_steps: 8 * STEPS,
        blocks_done: 0,
        turned: 0,
        goes_out,
        is_taken: false,
        changes: Wave::LOW,
        changing: Vec::new(),
        ticked: Vec::new(),
        started: Vec::new(),
        moved: Vec::new(),
        is_planned: false,
        last_step: None,
        watched: constants,
        watched_changed: true,
        streams: Streams::default(),
        stream_steps: Wave::LOW,
        is_quiet: vec![false; watched.len()],
        follower_moves: Wave::LOW,
        oscillates: false,
        evaluations: 0,
        order,
        loop_end: loops.end,
        loop_start,
        loops: solved,
        loop_of,
        locals: Vec::new(),
        dense,
        in_loop,
        in_tried_loop,
        is_dense: false,
        tracked: (0, 1),
        never_tracks: false,
        evaluations_before: 0,
        blocks_to_trust: TRUST[0],
        has_news: false,
        trust: TRUST[0],
        goes_back: false,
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

fn read_signals<M>(circuit: &Circuit<M>, watched: &[Signal], exports: &[Signal]) -> Vec<bool> {
    let mut is_read = vec![false; circuit.signals as usize];
    circuit.reads().chain(watched.iter().chain(exports).copied()).for_each(|signal| is_read[signal as usize] = true);
    (is_read[LOW as usize], is_read[HIGH as usize]) = (false, false);
    is_read
}

/// The signals that get to a reset which does not wait for a clock.
fn instant_resets<M: Model>(circuit: &Circuit<M>) -> Vec<bool> {
    // what makes each signal at once, without a register
    let mut makers: BTreeMap<Signal, &[Signal]> = circuit.gates.iter().map(|gate| (gate.out, &gate.inputs[..])).collect();
    let mut open: Vec<Signal> = circuit.ffs.iter().filter(|ff| ff.is_async).map(|ff| ff.reset).collect();
    for block in &circuit.blocks {
        for port in block.ports.iter().filter(|port| matches!(port.role, Role::Look | Role::Logic)) {
            makers.extend(port.outputs.iter().map(|out| (*out, &port.inputs[..])));
            open.extend(port.inputs.get(block.model.resets()).into_iter().flatten());
        }
    }
    let mut resets = vec![false; circuit.signals as usize];
    while let Some(signal) = open.pop() {
        if signal > HIGH && !std::mem::replace(&mut resets[signal as usize], true) {
            open.extend(makers.get(&signal).copied().unwrap_or_default());
        }
    }
    resets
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

/// The gates in their order, their tables, each table once, and the order with the new numbers of the gates.
fn gates<M>(circuit: &Circuit<M>, mut order: Vec<Node>) -> (Vec<Gate>, Vec<u16>, Vec<Node>) {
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
            tables.push(table);
            tables.len() as u32 - 1
        });
        let mut inputs = [LOW; 4];
        inputs.iter_mut().zip(&gate.inputs).for_each(|(slot, signal)| *slot = *signal);
        *index = gates.len() as u32;
        gates.push(Gate { inputs, out: gate.out, table: number });
    }
    (gates, tables, order)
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
fn reads<M>(circuit: &Circuit<M>, ports: &[&Port], units: &[Unit], ff_data: &[Signal], node: Node) -> Vec<Signal> {
    match node {
        Node::Gate(index) => circuit.gates[index as usize].inputs.clone(),
        Node::Control(index) => vec![units[index as usize].enable, units[index as usize].reset],
        Node::Ff(place) => vec![ff_data[place as usize]],
        Node::Port(index) => ports[index as usize].inputs.clone(),
    }
}

impl Graph {
    fn new<M>(circuit: &Circuit<M>, ports: &[&Port], units: &[Unit], ff_place: &[usize]) -> Self {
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
        for (index, port) in ports.iter().enumerate() {
            for output in port.outputs.iter().filter(|signal| **signal > HIGH) {
                maker[*output as usize] = nodes.len() as u32;
            }
            nodes.push(Node::Port(index as u32));
        }
        let after = vec![Vec::new(); nodes.len()];
        Self { nodes, maker, after }
    }

    /// Everything after what it depends on, and the members of a loop side by side: gates first, as they depend on each
    /// other, then the flip-flops. And for each place the places that depend on it.
    fn order<M>(
        mut self,
        circuit: &Circuit<M>,
        ports: &[&Port],
        units: &[Unit],
        ff_data: &[Signal],
    ) -> Option<(Vec<Node>, Loops, Vec<Vec<u32>>)> {
        let follows = |port: u32| matches!(ports[port as usize].role, Role::Look | Role::Logic);
        let control = circuit.gates.len() as u32;
        // what each node needs at once, without a clock in between
        let mut at_once: Vec<Vec<u32>> = vec![Vec::new(); self.nodes.len()];
        for index in 0..self.nodes.len() {
            let node = self.nodes[index];
            let mut needs: Vec<u32> = Vec::new();
            for signal in reads(circuit, ports, units, ff_data, node) {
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
                Node::Port(port) if follows(port) => needs,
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
        let (mut numbers, mut rank_of) = (Vec::with_capacity(self.nodes.len()), vec![0; self.nodes.len()]);
        for mut group in self.by_level(circuit, groups(&self.after)) {
            group.sort_by_key(|index| {
                let class = match self.nodes[*index as usize] {
                    Node::Gate(_) => 0,
                    Node::Port(port) if follows(port) => 0,
                    Node::Control(_) => 1,
                    Node::Ff(_) | Node::Port(_) => 2,
                };
                (class, depth[*index as usize], *index)
            });
            for index in &group {
                rank_of[*index as usize] = order.len() as u32;
                numbers.push(*index);
                order.push(self.nodes[*index as usize]);
            }
            // a memory may feed its own address
            let is_loop = group.len() > 1 || self.after[group[0] as usize].contains(&group[0]);
            loops.end.resize(order.len(), order.len() as u32);
            loops.is_loop.resize(order.len(), is_loop);
        }
        let after = numbers.iter().map(|index| self.after[*index as usize].iter().map(|next| rank_of[*next as usize]).collect());
        Some((order, loops, after.collect()))
    }
}

impl Graph {
    /// Groups that do not depend on each other side by side, alike next to alike. They come in a possible order already.
    fn by_level<M>(&self, circuit: &Circuit<M>, groups: Vec<Vec<u32>>) -> Vec<Vec<u32>> {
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
                Node::Port(_) => 7,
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
pub(crate) fn groups(after: &[Vec<u32>]) -> Vec<Vec<u32>> {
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
