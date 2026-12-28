//! Makes the circuit smaller before it runs: constants, copies and dead logic go, and small gates melt into the one that
//! reads them. Nothing visible at a pad, block or clock changes.
use crate::circuit::{Circuit, Ff, Gate, HIGH, LOW, Signal};

const NONE: u32 = u32::MAX;
/// Inputs of the largest gate: its table still fits a machine word.
pub const INPUTS_MAX: usize = 6;

/// Gives every signal its replacement and forgets everything that does not lead to `keep` or back into the circuit.
/// Returns the replacements of all signals. No gate that it puts together has more than `inputs_max` inputs.
pub fn optimise(circuit: &mut Circuit, keep: &[Signal], inputs_max: usize) -> Vec<Signal> {
    let mut same: Vec<Signal> = (0..circuit.signals).collect();
    while fold(circuit, &mut same) {}
    rename(circuit, &same);
    let resolved: Vec<Signal> = (0..circuit.signals).map(|s| find(&same, s)).collect();
    remove_dead(circuit, keep.iter().map(|s| resolved[*s as usize]));
    order(&mut circuit.gates, circuit.signals);
    melt(circuit, keep.iter().map(|s| resolved[*s as usize]).collect(), inputs_max.min(INPUTS_MAX));
    resolved
}

fn find(same: &[Signal], mut signal: Signal) -> Signal {
    while same[signal as usize] != signal {
        signal = same[signal as usize];
    }
    signal
}

/// The table when input `pin` of `count` is fixed.
fn fixed(table: u64, count: usize, pin: usize, value: bool) -> u64 {
    let low = (1_usize << pin) - 1;
    (0..1_usize << (count - 1)).fold(0, |new, i| {
        let index = i & low | (i & !low) << 1 | usize::from(value) << pin;
        new | (table >> index & 1) << i
    })
}

impl Gate {
    /// Drops inputs that are constant, double or without effect.
    fn simplify(&mut self) {
        let mut pin = 0;
        while pin < self.inputs.len() {
            let count = self.inputs.len();
            let signal = self.inputs[pin];
            let new = if signal == LOW || signal == HIGH {
                Some(fixed(self.table, count, pin, signal == HIGH))
            } else if let Some(twin) = self.inputs[..pin].iter().position(|s| *s == signal) {
                // keep the half of the table where both are equal
                Some((0..1_usize << (count - 1)).fold(0, |new, i| {
                    let low = (1_usize << pin) - 1;
                    let index = i & low | (i & !low) << 1 | (i >> twin & 1) << pin;
                    new | (self.table >> index & 1) << i
                }))
            } else {
                let [without, with] = [false, true].map(|value| fixed(self.table, count, pin, value));
                (without == with).then_some(with)
            };
            match new {
                Some(table) => {
                    self.table = table;
                    self.inputs.remove(pin);
                }
                None => pin += 1,
            }
        }
        if self.inputs.len() < INPUTS_MAX {
            self.table &= (1 << (1 << self.inputs.len())) - 1;
        }
    }
}

/// One pass over everything. True when something new turned out to be constant or a copy.
fn fold(circuit: &mut Circuit, same: &mut [Signal]) -> bool {
    let mut changed = false;
    let mut replace = |same: &mut [Signal], signal: Signal, by: Signal| {
        // a gate that copies itself holds the value it has from the start, which is low
        let by = if by == signal { LOW } else { by };
        if signal > HIGH && same[signal as usize] == signal {
            same[signal as usize] = by;
            changed = true;
        }
    };
    for gate in &mut circuit.gates {
        for input in &mut gate.inputs {
            *input = find(same, *input);
        }
        gate.simplify();
        match (&gate.inputs[..], gate.table) {
            ([], table) => replace(same, gate.out, if table & 1 == 1 { HIGH } else { LOW }),
            ([only], 0b10) => replace(same, gate.out, *only),
            _ => {}
        }
    }
    for ff in &mut circuit.ffs {
        for signal in [&mut ff.d, &mut ff.clock, &mut ff.enable, &mut ff.reset] {
            *signal = find(same, *signal);
        }
        if stays_low(ff) {
            replace(same, ff.q, LOW);
        }
    }
    changed
}

/// Every flip-flop starts at 0. Can it ever leave that?
fn stays_low(ff: &Ff) -> bool {
    let set = ff.set && ff.reset != LOW;
    let clocked = ff.clock > HIGH && ff.enable != LOW;
    !(set && (ff.is_async || clocked) || clocked && ff.d != LOW)
}

fn rename(circuit: &mut Circuit, same: &[Signal]) {
    circuit.gates.retain(|g| same[g.out as usize] == g.out);
    circuit.ffs.retain(|f| same[f.q as usize] == f.q);
    for block in &mut circuit.blocks {
        let clocks = block.clocks.iter_mut().map(|c| &mut c.0);
        block.inputs.iter_mut().chain(clocks).for_each(|s| *s = find(same, *s));
    }
    for clock in &mut circuit.clocks {
        clock.on.iter_mut().for_each(|s| *s = find(same, *s));
    }
    for pad in &mut circuit.pads {
        pad.output = find(same, pad.output);
        pad.enable = find(same, pad.enable);
    }
    for special in &mut circuit.specials {
        special.inputs.iter_mut().for_each(|i| i.1 = find(same, i.1));
    }
}

#[derive(Clone, Copy)]
enum Origin {
    Outside,
    Gate(usize),
    Ff(usize),
    Block(usize),
}

fn remove_dead(circuit: &mut Circuit, keep: impl Iterator<Item = Signal>) {
    let mut origin = vec![Origin::Outside; circuit.signals as usize];
    circuit.gates.iter().enumerate().for_each(|(i, g)| origin[g.out as usize] = Origin::Gate(i));
    circuit.ffs.iter().enumerate().for_each(|(i, f)| origin[f.q as usize] = Origin::Ff(i));
    for (index, block) in circuit.blocks.iter().enumerate() {
        block.outputs.iter().filter(|s| **s > HIGH).for_each(|s| origin[*s as usize] = Origin::Block(index));
    }
    let mut alive = vec![false; circuit.signals as usize];
    let mut blocks = vec![false; circuit.blocks.len()];
    let mut open: Vec<Signal> = keep.collect();
    while let Some(signal) = open.pop() {
        if std::mem::replace(&mut alive[signal as usize], true) {
            continue;
        }
        match origin[signal as usize] {
            Origin::Outside => {}
            Origin::Gate(i) => open.extend(&circuit.gates[i].inputs),
            Origin::Ff(i) => {
                let ff = &circuit.ffs[i];
                open.extend([ff.d, ff.clock, ff.enable, ff.reset]);
            }
            Origin::Block(i) => {
                if !std::mem::replace(&mut blocks[i], true) {
                    open.extend(&circuit.blocks[i].inputs);
                    open.extend(circuit.blocks[i].clocks.iter().map(|c| c.0));
                }
            }
        }
    }
    circuit.gates.retain(|g| alive[g.out as usize]);
    circuit.ffs.retain(|f| alive[f.q as usize]);
    let mut blocks = blocks.into_iter();
    circuit.blocks.retain(|_| blocks.next().unwrap_or(true));
}

/// Sorts gates so that each comes after those it reads, as far as there are no loops.
fn order(gates: &mut Vec<Gate>, signals: u32) {
    let mut driver = vec![NONE; signals as usize];
    gates.iter().enumerate().for_each(|(i, g)| driver[g.out as usize] = i as u32);
    let mut state = vec![0_u8; gates.len()];
    let mut sorted = Vec::with_capacity(gates.len());
    let mut stack: Vec<(u32, usize)> = Vec::new();
    for start in 0..gates.len() as u32 {
        if state[start as usize] != 0 {
            continue;
        }
        state[start as usize] = 1;
        stack.push((start, 0));
        while let Some((gate, pin)) = stack.last_mut() {
            if let Some(input) = gates[*gate as usize].inputs.get(*pin) {
                *pin += 1;
                let next = driver[*input as usize];
                if next != NONE && state[next as usize] == 0 {
                    state[next as usize] = 1;
                    stack.push((next, 0));
                }
            } else {
                sorted.push(*gate);
                stack.pop();
            }
        }
    }
    let mut old: Vec<Option<Gate>> = std::mem::take(gates).into_iter().map(Some).collect();
    gates.extend(sorted.into_iter().filter_map(|i| old[i as usize].take()));
}

/// Puts gates with a single reader into it as long as the result has at most `inputs_max` inputs. `gates` are in order.
fn melt(circuit: &mut Circuit, keep: Vec<Signal>, inputs_max: usize) {
    let mut uses = vec![0_u32; circuit.signals as usize];
    let mut driver = vec![NONE; circuit.signals as usize];
    for (index, gate) in circuit.gates.iter().enumerate() {
        gate.inputs.iter().for_each(|s| uses[*s as usize] += 1);
        driver[gate.out as usize] = index as u32;
    }
    let ffs = circuit.ffs.iter().flat_map(|f| [f.d, f.clock, f.enable, f.reset]);
    let blocks = circuit.blocks.iter().flat_map(|b| b.inputs.iter().copied().chain(b.clocks.iter().map(|c| c.0)));
    ffs.chain(blocks).chain(keep).for_each(|s| uses[s as usize] += 2);

    let mut gone = vec![false; circuit.gates.len()];
    for index in 0..circuit.gates.len() {
        let mut pin = 0;
        while pin < circuit.gates[index].inputs.len() {
            let signal = circuit.gates[index].inputs[pin];
            let from = driver[signal as usize] as usize;
            // only from earlier gates, so that a loop is never opened
            let candidate = uses[signal as usize] == 1 && from < index;
            if let Some(merged) = candidate.then(|| merge(&circuit.gates[from], &circuit.gates[index], pin, inputs_max)).flatten()
            {
                for input in circuit.gates[from].inputs.iter().chain(&circuit.gates[index].inputs) {
                    uses[*input as usize] = uses[*input as usize].saturating_sub(1);
                }
                merged.inputs.iter().for_each(|s| uses[*s as usize] += 1);
                circuit.gates[index] = merged;
                gone[from] = true;
                pin = 0;
            } else {
                pin += 1;
            }
        }
    }
    let mut gone = gone.into_iter();
    circuit.gates.retain(|_| !gone.next().unwrap_or(false));
}

/// `reader` with its input `pin` replaced by the gate that drives it.
fn merge(gate: &Gate, reader: &Gate, pin: usize, inputs_max: usize) -> Option<Gate> {
    if gate.inputs.contains(&reader.out) || gate.inputs.contains(&gate.out) {
        return None;
    }
    let mut inputs = reader.inputs.clone();
    inputs.remove(pin);
    for input in &gate.inputs {
        if !inputs.contains(input) {
            inputs.push(*input);
        }
    }
    if inputs.len() > inputs_max {
        return None;
    }
    let place = |signal: &Signal| inputs.iter().position(|s| s == signal).unwrap_or(0);
    let gate_pins: Vec<usize> = gate.inputs.iter().map(place).collect();
    let reader_pins: Vec<usize> = reader.inputs.iter().map(place).collect();
    let mut table = 0;
    for index in 0..1_usize << inputs.len() {
        let inner = gate_pins.iter().enumerate().fold(0, |i, (bit, from)| i | (index >> from & 1) << bit);
        let value = (gate.table >> inner & 1) as usize;
        let outer = reader_pins
            .iter()
            .enumerate()
            .fold(0, |i, (bit, from)| i | if bit == pin { value } else { index >> from & 1 } << bit);
        table |= (reader.table >> outer & 1) << index;
    }
    let mut merged = Gate { inputs, table, out: reader.out };
    merged.simplify();
    Some(merged)
}
