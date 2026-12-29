//! The wave evaluator, the one that goes from event to event, and a plain one, with random circuits.
#![allow(clippy::unwrap_used)]
mod common;
use board::Ns;
use fpga::circuit::{Block, Ff, Gate, HIGH, LOW, Port, Role, Signal};
use fpga::compile::compile;
use fpga::edges::{Beat, Rate, Sources};
use fpga::fleet;
use fpga::model::{Access, EVERY_ROW, Model, Write};
use fpga::optimise::optimise;
use fpga::runner::Runner;
use fpga::waves;

use common::Random;

type Circuit = fpga::circuit::Circuit<Toy>;

/// A memory of eight bytes with a read port, a port that shows a byte all the time, and two write ports; or an accumulator.
#[derive(Debug, Clone)]
enum Toy {
    Memory([u8; 8]),
    /// Its register, and whether the outputs are the register or the sum.
    Sum(u8, bool),
}

/// Inputs of the memory's ports: address 3, enable, clear; the same with data 8 and a mask of 8.
const CLEAR: u64 = 1 << 4;

impl Model for Toy {
    fn access(&self, port: usize, inputs: u64) -> Access {
        match inputs {
            _ if port == LOOK => Access::Row(inputs as u32 & 7),
            _ if inputs & 8 == 0 => Access::Keep,
            _ if inputs & CLEAR != 0 => Access::Fixed(0x5A),
            _ => Access::Row(inputs as u32 & 7),
        }
    }
    fn select(&self, port: usize, _inputs: u64, word: u64) -> u64 {
        word ^ port as u64
    }
    fn change(&self, _port: usize, inputs: u64) -> Option<Write> {
        let row = if inputs & CLEAR != 0 { EVERY_ROW } else { inputs as u32 & 7 };
        (inputs & 8 != 0).then_some(Write { row, value: inputs >> 5 & 0xFF, mask: inputs >> 13 & 0xFF })
    }
    fn word(&self, row: u32) -> u64 {
        if let Self::Memory(bytes) = self { u64::from(bytes[row as usize]) } else { 0 }
    }
    fn store(&mut self, write: &Write) -> bool {
        let Self::Memory(bytes) = self else { return false };
        let before = *bytes;
        for (row, byte) in bytes.iter_mut().enumerate() {
            if write.row == EVERY_ROW || write.row == row as u32 {
                *byte = *byte & !write.mask as u8 | (write.value & write.mask) as u8;
            }
        }
        before != *bytes
    }
    /// Inputs: 62 that do nothing, a number of 8 bits that goes over into the second word, hold, reset.
    fn outputs(&mut self, inputs: &[u64]) -> u64 {
        let Self::Sum(register, direct) = self else { return 0 };
        if inputs[1] >> 7 & 1 == 1 {
            *register = 0;
        }
        let sum = register.wrapping_add((inputs[0] >> 62) as u8 | (inputs[1] << 2) as u8);
        u64::from(if *direct { *register } else { sum })
    }
    fn clock(&mut self, inputs: &[u64]) -> bool {
        let Self::Sum(register, _) = self else { return false };
        let before = *register;
        if inputs[1] >> 6 & 1 == 0 {
            *register = register.wrapping_add((inputs[0] >> 62) as u8 | (inputs[1] << 2) as u8);
        }
        if inputs[1] >> 7 & 1 == 1 {
            *register = 0;
        }
        before != *register
    }
    fn resets(&self) -> std::ops::Range<usize> {
        71..72
    }
    fn is_registered(&self, _is_wired: &dyn Fn(usize) -> bool) -> bool {
        true
    }
}
/// Number of the port that shows a byte.
const LOOK: usize = 1;

const INPUTS: usize = 6;
/// The first two inputs are clocks.
const CLOCKS: usize = 2;

/// Any mixture of gates, flip-flops with loops, memories and derived clocks. Gates have no loops among themselves.
fn random_circuit(random: &mut Random) -> (Circuit, Vec<Signal>) {
    let mut circuit = Circuit::default();
    let inputs: Vec<Signal> = (0..INPUTS).map(|_| circuit.new_signal()).collect();
    let ffs = 1 + random.below(40);
    let outputs: Vec<Signal> = (0..ffs).map(|_| circuit.new_signal()).collect();
    let memory = random.below(2) == 0;
    let sum = random.below(3) == 0;
    let mut outs = |count: usize| (0..count).map(|_| circuit.new_signal()).collect::<Vec<Signal>>();
    let [read_out, look_out] = [8, 8].map(|count| outs(if memory { count } else { 0 }));
    let sum_out = outs(if sum { 8 } else { 0 });
    for _ in 0..random.below(80) {
        let signals = circuit.signals as usize;
        let near = random.below(3) == 0;
        let pick = |random: &mut Random| {
            (if near { signals.saturating_sub(1 + random.below(6)) } else { random.below(signals) }) as Signal
        };
        let count = 1 + random.below(4);
        let inputs = (0..count).map(|_| pick(random)).collect();
        // one half exclusive or, which passes on every change
        let table = if random.below(2) == 0 { 0x6996 } else { random.next() } & ((1 << (1 << count)) - 1);
        let out = circuit.new_signal();
        circuit.gates.push(Gate { inputs, table, out });
    }
    let signals = circuit.signals as usize;
    let any = |random: &mut Random| random.below(signals) as Signal;
    // clocks: mostly the inputs, sometimes a flip-flop or gate
    let clocks: Vec<Signal> =
        (0..3).map(|_| if random.below(4) == 0 { any(random) } else { inputs[random.below(CLOCKS)] }).collect();
    let enables: Vec<Signal> = (0..3).map(|i| if i == 0 { HIGH } else { any(random) }).collect();
    let resets: Vec<Signal> = (0..3).map(|i| if i == 0 { LOW } else { any(random) }).collect();
    let clock = |random: &mut Random| match random.below(10) {
        0 => clocks[2],
        1..4 => inputs[1],
        _ => inputs[0],
    };
    let clocks_inside = !inputs[..CLOCKS].contains(&clocks[2]);
    for q in outputs {
        // An asynchronous reset comes from a pin that is no clock, and not together with clocks that the circuit makes. If it
        // could change because of the edge itself, that would be a race, on a real chip too.
        let is_async = !clocks_inside && random.below(12) == 0;
        let reset = if is_async { inputs[CLOCKS + random.below(INPUTS - CLOCKS)] } else { resets[random.below(3)] };
        circuit.ffs.push(Ff {
            d: any(random),
            q,
            clock: clock(random),
            falling: random.below(8) == 0,
            enable: enables[random.below(3)],
            reset,
            set: random.below(3) == 0,
            is_async,
            starts_high: random.below(4) == 0,
        });
    }
    let port = |role, clock, inputs, outputs| Port { role, clock, inputs, enables: 0..0, outputs };
    if memory {
        let mut take = |count: usize| (0..count).map(|_| any(random)).collect::<Vec<Signal>>();
        // what is written comes from the address and the data of the other ports at times
        let (read, look) = (take(3), take(3));
        let [first, second] = [take(19), take(19)].map(|other| [&read[..2], &other[..]].concat());
        // a wipe in some of them
        let clear = |random: &mut Random| if random.below(4) == 0 { any(random) } else { LOW };
        let read = [read, vec![any(random), clear(random)]].concat();
        let [first, second] = [first, second].map(|mut inputs| {
            inputs[4] = clear(random);
            inputs
        });
        let mut ports = vec![
            port(Role::Read, Some((clock(random), false)), read, read_out),
            port(Role::Look, None, look, look_out),
            port(Role::Write, Some((clock(random), random.below(4) == 0)), first, Vec::new()),
        ];
        // an enable that is told apart from the other inputs changes nothing
        ports[0].enables = if random.below(2) == 0 { 3..4 } else { 0..0 };
        if random.below(2) == 0 {
            ports.push(port(Role::Write, Some((clock(random), false)), second, Vec::new()));
        }
        circuit.blocks.push(Block { model: Toy::Memory(random.next().to_le_bytes()), ports });
    }
    if sum {
        // logic that follows at once must not depend on itself, so its inputs come from flip-flops and pins
        let ffs: Vec<Signal> = circuit.ffs.iter().map(|ff| ff.q).chain(inputs[CLOCKS..].iter().copied()).collect();
        let mut terms: Vec<Signal> = (0..71).map(|i| if i < 62 { LOW } else { ffs[random.below(ffs.len())] }).collect();
        // see above: only from a pin
        terms.push(if clocks_inside { LOW } else { inputs[CLOCKS + random.below(INPUTS - CLOCKS)] });
        let ports = vec![port(Role::Logic, Some((clock(random), false)), terms, sum_out)];
        circuit.blocks.push(Block { model: Toy::Sum(0, random.below(2) == 0), ports });
    }
    (circuit, inputs)
}

/// Counters as they are in real designs: bit after bit with a carry, back to zero at some number, with an enable from the one before,
/// up or down, reset in every way there is, and gates that mix some of their bits.
fn random_counters(random: &mut Random) -> (Circuit, Vec<Signal>) {
    let mut circuit = Circuit::default();
    let inputs: Vec<Signal> = (0..INPUTS).map(|_| circuit.new_signal()).collect();
    let pin = |random: &mut Random| inputs[CLOCKS + random.below(INPUTS - CLOCKS)];
    let mut enable = HIGH;
    let mut seen: Vec<Signal> = Vec::new();
    for _ in 0..1 + random.below(3) {
        let width = 1 + random.below(18);
        let clock = inputs[random.below(8) / 7];
        let bits: Vec<Signal> = (0..width).map(|_| circuit.new_signal()).collect();
        // it is compared with a small number, so that it gets there in a short test
        let last = random.below(1 << width.min(6));
        let is_last = bits.chunks(3).enumerate().fold(HIGH, |all, (group, bits)| {
            let wanted = last >> (3 * group) & 7;
            let at = (wanted & ((1 << bits.len()) - 1)) << 1 | 1;
            circuit.gate(&[&[all][..], bits].concat(), 1 << at)
        });
        let has_enable = random.below(2) == 0;
        let steps = if has_enable && enable != HIGH { enable } else { HIGH };
        // three ways to start over: in the gates, with the reset pin of the flip-flops, or not at all
        let start_over = random.below(4);
        let (reset, is_async) = match (random.below(3), start_over) {
            (_, 1) => (circuit.gate(&[is_last, steps], 0b1000), false),
            (0, _) => (pin(random), true),
            (1, _) => (pin(random), false),
            _ => (LOW, false),
        };
        // the enable is in the gates or at the flip-flops
        let at_pins = random.below(2) == 0;
        let direction = if random.below(4) == 0 { pin(random) } else { LOW };
        let mut carry = if at_pins { HIGH } else { steps };
        for q in &bits {
            let sum = circuit.gate(&[*q, carry], 0b0110);
            let d = if start_over == 0 { circuit.gate(&[sum, is_last, steps], 0b0010_1010) } else { sum };
            carry = circuit.gate(&[carry, *q, direction], 0b0010_1000);
            let enable = if at_pins { steps } else { HIGH };
            circuit.ffs.push(Ff { d, q: *q, clock, enable, reset, is_async, set: random.below(5) == 0, ..Ff::default() });
        }
        enable = is_last;
        seen.extend(&bits);
        seen.push(is_last);
    }
    // registers that take something in or keep what they have, with others on the way back to themselves
    for _ in 0..random.below(4) {
        let clock = inputs[random.below(8) / 7];
        let chain: Vec<Signal> = (0..1 + random.below(5)).map(|_| circuit.new_signal()).collect();
        let [data, takes] = [0; 2].map(|_| seen[random.below(seen.len())]);
        let next = circuit.gate(&[chain[chain.len() - 1], data, takes], 0xCA);
        let reset = if random.below(4) == 0 { pin(random) } else { LOW };
        for (at, q) in chain.iter().enumerate() {
            let (d, reset) = if at == 0 { (next, reset) } else { (chain[at - 1], LOW) };
            let enable = if random.below(12) == 0 { pin(random) } else { HIGH };
            circuit.ffs.push(Ff { d, q: *q, clock, enable, reset, set: random.below(2) == 0, ..Ff::default() });
        }
        seen.extend(&chain);
    }
    // a shift register that feeds itself, and sometimes a second set of registers that keeps its state and gives it back
    if random.below(3) == 0 {
        let width = 3 + random.below(12);
        let [bits, kept] = [0; 2].map(|_| (0..width).map(|_| circuit.new_signal()).collect::<Vec<Signal>>());
        let [shift, save, back] = [0; 3].map(|_| seen[random.below(seen.len())]);
        let is_kept = random.below(3) > 0;
        let moves = circuit.gate(&[shift, back], 0b1110);
        let feedback = circuit.gate(&[bits[0], bits[1 + random.below(width - 1)], pin(random)], 0b1001_0110);
        for at in 0..width {
            let next = *bits.get(at + 1).unwrap_or(&feedback);
            let d = if is_kept { circuit.gate(&[next, kept[at], back], 0b1100_1010) } else { next };
            let own = Ff { clock: inputs[0], set: at == 0, starts_high: at % 3 == 0, reset: LOW, ..Ff::default() };
            circuit.ffs.push(Ff { d, q: bits[at], enable: moves, ..own });
            circuit.ffs.push(Ff { d: bits[at], q: kept[at], enable: save, ..own });
        }
        seen.extend(&bits);
    }
    for _ in 0..random.below(20) {
        let picked: Vec<Signal> = (0..4).map(|_| seen[random.below(seen.len())]).collect();
        let out = circuit.gate(&picked, random.next() & 0xFFFF);
        seen.push(out);
        if random.below(3) == 0 {
            let q = circuit.ff(out, inputs[0], false, HIGH);
            seen.push(q);
        }
    }
    (circuit, inputs)
}

/// The plainest evaluator there is: it computes everything again until nothing changes. It cannot do clocks that the circuit
/// makes itself.
struct Plain<'a> {
    circuit: &'a Circuit,
    level: Vec<bool>,
    models: Vec<Toy>,
    beats: [Option<Beat>; CLOCKS],
    /// The next edge of each beat.
    next: [u64; CLOCKS],
}

impl<'a> Plain<'a> {
    fn new(circuit: &'a Circuit) -> Self {
        let mut level = vec![false; circuit.signals as usize];
        level[HIGH as usize] = true;
        circuit.ffs.iter().for_each(|ff| level[ff.q as usize] = ff.starts_high);
        let models = circuit.blocks.iter().map(|block| block.model.clone()).collect();
        let mut plain = Self { circuit, level, models, beats: [None; CLOCKS], next: [0; CLOCKS] };
        plain.settle();
        plain
    }
    fn at(&self, signal: Signal) -> bool {
        self.level[signal as usize]
    }
    fn words(&self, port: &Port) -> Vec<u64> {
        let word = |signals: &[Signal]| signals.iter().rev().fold(0, |word, signal| word << 1 | u64::from(self.at(*signal)));
        port.inputs.chunks(64).map(word).collect()
    }
    fn show(&mut self, port: &Port, out: u64) -> bool {
        let mut changed = false;
        for (bit, signal) in port.outputs.iter().enumerate() {
            let new = out >> bit & 1 == 1;
            changed |= std::mem::replace(&mut self.level[*signal as usize], new) != new;
        }
        changed
    }
    fn look_up(&self, block: usize, number: usize, inputs: u64) -> Option<u64> {
        let model = &self.models[block];
        match model.access(number, inputs) {
            Access::Keep => None,
            Access::Fixed(value) => Some(value),
            Access::Row(row) => Some(model.select(number, inputs, model.word(row))),
        }
    }
    fn settle(&mut self) {
        let circuit = self.circuit;
        for _ in 0..10_000 {
            let mut changed = false;
            for gate in &circuit.gates {
                let index = gate.inputs.iter().rev().fold(0, |index, signal| index << 1 | u64::from(self.at(*signal)));
                let new = gate.table >> index & 1 == 1;
                changed |= std::mem::replace(&mut self.level[gate.out as usize], new) != new;
            }
            for ff in circuit.ffs.iter().filter(|ff| ff.is_async) {
                if self.at(ff.reset) {
                    changed |= std::mem::replace(&mut self.level[ff.q as usize], ff.set) != ff.set;
                }
            }
            for (index, block) in circuit.blocks.iter().enumerate() {
                for (number, port) in block.ports.iter().enumerate() {
                    let words = self.words(port);
                    let out = match port.role {
                        Role::Look => self.look_up(index, number, words[0]),
                        Role::Logic => Some(self.models[index].outputs(&words)),
                        Role::Read | Role::Write => None,
                    };
                    changed |= out.is_some_and(|out| self.show(port, out));
                }
            }
            if !changed {
                return;
            }
        }
        panic!("no end of changes");
    }
    /// These inputs move at the same moment.
    fn step(&mut self, moves: &[(Signal, bool)]) {
        let circuit = self.circuit;
        let ticks = |clock: Signal, falling: bool| moves.contains(&(clock, !falling));
        let mut new = Vec::new();
        for ff in circuit.ffs.iter().filter(|ff| ticks(ff.clock, ff.falling) && self.at(ff.enable)) {
            new.push((ff.q, if self.at(ff.reset) { ff.set } else { self.at(ff.d) }));
        }
        let (mut shown, mut writes) = (Vec::new(), Vec::new());
        for (index, block) in circuit.blocks.iter().enumerate() {
            for (number, port) in block.ports.iter().enumerate() {
                if !port.clock.is_some_and(|(clock, falling)| ticks(clock, falling)) {
                    continue;
                }
                let words = self.words(port);
                match port.role {
                    Role::Read => shown.extend(self.look_up(index, number, words[0]).map(|out| (port, out))),
                    Role::Write => writes.extend(self.models[index].change(number, words[0]).map(|write| (index, write))),
                    Role::Logic => _ = self.models[index].clock(&words),
                    Role::Look => {}
                }
            }
        }
        for (index, write) in writes {
            self.models[index].store(&write);
        }
        for (port, out) in shown {
            self.show(port, out);
        }
        for (signal, level) in new.into_iter().chain(moves.iter().copied()) {
            self.level[signal as usize] = level;
        }
        self.settle();
    }
    fn set_beat(&mut self, clock: usize, beat: Option<Beat>, now: Ns) {
        (self.beats[clock], self.next[clock]) = (beat, beat.map_or(0, |beat| beat.edges_before(now)));
    }
    /// Lets the clocks run, `until` included.
    fn run(&mut self, inputs: &[Signal], until: Ns) {
        loop {
            let due = |clock: usize| self.beats[clock].map_or(Ns::MAX, |beat| beat.edge(self.next[clock]));
            let times: [Ns; CLOCKS] = std::array::from_fn(due);
            let time = times[0].min(times[1]);
            if time > until {
                return;
            }
            let mut moves = Vec::new();
            for clock in (0..CLOCKS).filter(|clock| times[*clock] == time) {
                let up = self.beats[clock].is_some_and(|beat| self.next[clock].is_multiple_of(2) == beat.rising);
                self.next[clock] += 1;
                // the first edge of a clock counts, whatever the level was before
                moves.push((inputs[clock], up));
            }
            self.step(&moves);
        }
    }
}

/// What a round saw, or what differed in it.
#[derive(Default)]
struct Round {
    has_loop: bool,
    /// Loops that the wave evaluator can only try.
    tried: usize,
    /// Parts with clocks of their own that it was taken apart into.
    parts: usize,
    changes: u64,
    long: bool,
}

fn compare(circuit: &Circuit, inputs: &[Signal], watched: &[Signal], random: &mut Random) -> Result<Round, String> {
    let Some(mut waves) = fleet::compile(circuit, inputs, watched) else {
        return Ok(Round { has_loop: true, ..Round::default() });
    };
    // in half of the rounds every block is computed without keeping track, however little there is to do
    if random.below(2) == 0 {
        waves.never_track();
    }
    let (tried, parts) = (waves.tried_loops(), waves.parts());
    let mut events = compile(circuit, inputs, watched);
    let mut waves = Runner::new(compile(circuit, inputs, watched), Some(waves));
    // in half of the rounds the two evaluators take turns
    let takes_turns = random.below(2) == 0;
    if events.oscillates {
        return Err("the wave evaluator should have seen a loop".into());
    }
    let is_inside = |clock: Signal| clock > HIGH && !inputs[..CLOCKS].contains(&clock);
    let ports = circuit.blocks.iter().flat_map(|block| &block.ports).filter_map(|port| port.clock).map(|clock| clock.0);
    let clocks_inside = circuit.ffs.iter().map(|ff| ff.clock).chain(ports).any(is_inside);
    let mut plain = (!clocks_inside).then(|| Plain::new(circuit));
    let check_plain = |plain: &Plain, events: &fpga::engine::Engine<Toy>, when: &dyn Fn() -> String| match (0..watched.len())
        .find(|i| plain.at(watched[*i]) != events.watched(*i))
    {
        Some(i) => Err(format!("{}: signal {}: the plain evaluator has {}", when(), watched[i], plain.at(watched[i]))),
        None => Ok(()),
    };
    let check = |waves: &Runner<Toy>, events: &fpga::engine::Engine<Toy>, when: &dyn Fn() -> String| {
        let differ = (0..watched.len()).filter(|i| waves.watched(*i) != events.watched(*i));
        let list: Vec<String> =
            differ.map(|i| format!("signal {}: {} instead of {}", watched[i], waves.watched(i), events.watched(i))).collect();
        if list.is_empty() { Ok(()) } else { Err(format!("{}: {}", when(), list.join(", "))) }
    };
    check(&waves, &events, &|| "at the start".into())?;
    let hears: Vec<(usize, bool)> = (0..INPUTS).map(|input| (input, !waves.needs_falling(input))).collect();
    let mut ours = Sources::new(hears.into_iter());
    let hears: Vec<(usize, bool)> = (0..INPUTS).map(|input| (input, !events.needs_falling(input))).collect();
    let mut theirs = Sources::new(hears.into_iter());
    // two clocks whose edges sometimes fall together
    let rates = [Rate::new(100_000_000, 1), Rate::new([50_000_000, 33_333_333, 70_000_000][random.below(3)], 1)];
    for (input, rate) in rates.into_iter().enumerate() {
        let beat = Some(Beat { start: 10 + 5 * random.below(4) as Ns, rising: random.below(2) == 0, rate });
        ours.set(input, beat, 0, true);
        theirs.set(input, beat, 0, true);
        plain.iter_mut().for_each(|plain| plain.set_beat(input, beat, 0));
    }
    let mut now = 0;
    let mut round = Round { tried, parts, ..Round::default() };
    for _ in 0..30 {
        let end = now + [3, 20, 400, 3_000][random.below(4)];
        // both stop at each change of a watched signal
        while now < end {
            // a derived clock may undo a change at once, and only one of them stops for that
            let before = waves.watched_words().to_vec();
            let (mut a, mut b) = (now, now);
            while a < end && waves.watched_words() == before {
                waves.take_changed();
                a = waves.run_on(&mut ours, end);
            }
            while b < end && events.watched_words() == before {
                events.take_changed();
                (b, _) = theirs.run_events(&mut events, end, u64::MAX);
            }
            if let Some(plain) = &mut plain {
                plain.run(inputs, b);
                check_plain(plain, &events, &|| format!("from {now} to {b} ns"))?;
            }
            check(&waves, &events, &|| format!("from {now} to {a} or {b} ns"))?;
            if a != b {
                return Err(format!("the next change after {now} ns is at {a} instead of {b} ns"));
            }
            waves.take_changed();
            events.take_changed();
            now = a;
            round.changes += 1;
        }
        if takes_turns && random.below(3) == 0 {
            waves.hand_over(&mut ours);
            check(&waves, &events, &|| format!("after handing over at {now} ns"))?;
        }
        let input = CLOCKS + random.below(INPUTS - CLOCKS);
        let level = random.below(2) == 0;
        waves.set(input, level);
        events.set(input, level);
        if let Some(plain) = &mut plain {
            plain.step(&[(inputs[input], level)]);
            check_plain(plain, &events, &|| format!("input {input} to {level} at {now} ns"))?;
        }
        check(&waves, &events, &|| format!("input {input} to {level} at {now} ns"))?;
        waves.take_changed();
        events.take_changed();
        if random.below(8) == 0 {
            let beat = (random.below(3) > 0).then(|| Beat { start: now + random.below(20) as Ns, rising: true, rate: rates[1] });
            waves.halt(&mut ours);
            ours.set(1, beat, now, true);
            theirs.set(1, beat, now, true);
            if beat.is_none() {
                waves.set(1, false);
                events.set(1, false);
            }
            if let Some(plain) = &mut plain {
                if beat.is_none() && plain.at(inputs[1]) {
                    plain.step(&[(inputs[1], false)]);
                }
                plain.set_beat(1, beat, now);
                check_plain(plain, &events, &|| format!("clock 1 becomes {beat:?} at {now} ns"))?;
            }
            check(&waves, &events, &|| format!("clock 1 becomes {beat:?} at {now} ns"))?;
            waves.take_changed();
            events.take_changed();
        }
    }
    if waves.oscillates() || events.oscillates {
        return Err(format!("no end of ticks: {} {}", waves.oscillates(), events.oscillates));
    }
    round.long = waves.reach() == waves::STEPS;
    Ok(round)
}

fn size(circuit: &Circuit) -> usize {
    circuit.gates.len() + circuit.ffs.len() + circuit.blocks.len()
}

/// Leaves out gates, flip-flops and blocks as long as there is still a difference. What they drove is low then.
fn shrink(mut circuit: Circuit, differs: impl Fn(&Circuit) -> Option<String>) -> (Circuit, String) {
    let mut why = differs(&circuit).unwrap_or_default();
    loop {
        let before = size(&circuit);
        for index in (0..size(&circuit)).rev() {
            let mut less = circuit.clone();
            let (gates, ffs) = (circuit.gates.len(), circuit.ffs.len());
            if index < gates {
                less.gates.remove(index);
            } else if index < gates + ffs {
                less.ffs.remove(index - gates);
            } else {
                less.blocks.remove(index - gates - ffs);
            }
            if let Some(reason) = differs(&less) {
                (circuit, why) = (less, reason);
            }
        }
        if size(&circuit) == before {
            return (circuit, why);
        }
    }
}

/// What came out of many circuits: how many there were, had loops of gates, and got to long blocks; loops that are only tried, and
/// changes of watched wires.
#[derive(Debug, Default)]
struct Total {
    rounds: u32,
    loops: u32,
    long: u32,
    tried: usize,
    apart: u32,
    changes: u64,
}

fn compare_many(make: fn(&mut Random) -> (Circuit, Vec<Signal>), rounds: u32) -> Total {
    let mut random = Random(11);
    let mut total = Total::default();
    let mut failures = 0;
    let mut smallest: Option<(Circuit, String)> = None;
    // `EQUAL_ROUNDS` for a longer run
    let rounds = std::env::var("EQUAL_ROUNDS").map_or(rounds, |rounds| rounds.parse().unwrap());
    total.rounds = rounds;
    let only = std::env::var("EQUAL_ONLY").ok().map(|number| number.parse::<u32>().unwrap());
    for number in 0..rounds {
        let (mut circuit, inputs) = make(&mut random);
        // all signals, or so few that clocks can be left out of a block
        let watched: Vec<Signal> = if random.below(2) == 0 {
            (0..circuit.signals).collect()
        } else {
            (0..4).map(|_| (2 + INPUTS + random.below(circuit.signals as usize - 2 - INPUTS)) as Signal).collect()
        };
        // both evaluators expect what the optimiser leaves: no gate with a constant input
        let same = optimise(&mut circuit, &watched, 4);
        let watched: Vec<Signal> = watched.iter().map(|signal| same[*signal as usize]).collect();
        let seed = random.next();
        if only.is_some_and(|only| only != number) {
            continue;
        }
        match compare(&circuit, &inputs, &watched, &mut Random(seed)) {
            Ok(round) => {
                total.loops += u32::from(round.has_loop);
                total.changes += round.changes;
                total.long += u32::from(round.long);
                total.tried += round.tried;
                total.apart += u32::from(round.parts > 1);
            }
            Err(_) if failures > 20 => failures += 1,
            Err(_) => {
                failures += 1;
                let (circuit, why) = shrink(circuit, |circuit| compare(circuit, &inputs, &watched, &mut Random(seed)).err());
                if smallest.as_ref().is_none_or(|(other, _)| size(&circuit) < size(other)) {
                    smallest = Some((circuit, format!("circuit {number}, {why}")));
                }
            }
        }
    }
    if let Some((circuit, why)) = smallest {
        let gates = circuit.gates.iter().map(|gate| format!("{gate:?}"));
        let ffs = circuit.ffs.iter().map(|ff| format!("{ff:?}"));
        let blocks = circuit.blocks.iter().map(|block| format!("{block:?}"));
        let parts: Vec<String> = gates.chain(ffs).chain(blocks).collect();
        panic!("{failures} circuits differ, the smallest is {why}\n{}", parts.join("\n"));
    }
    total
}

#[test]
fn random_circuits_run_the_same_in_blocks_and_edge_by_edge() {
    let total = compare_many(random_circuit, 1_500);
    assert!(total.loops < total.rounds / 2 && total.changes > 40_000 && total.long > total.rounds / 8, "{total:?}");
}

#[test]
fn counters_run_the_same_in_blocks_and_edge_by_edge() {
    let total = compare_many(random_counters, 1_000);
    assert!(total.loops == 0 && total.changes > 40_000 && total.long > total.rounds / 8, "{total:?}");
    assert!(total.apart > total.rounds / 30, "{total:?}");
    // hardly any of them needs more than a few cuts
    assert!(total.tried < total.rounds as usize / 20, "{total:?}");
}
