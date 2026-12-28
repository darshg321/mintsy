//! The optimiser must not change what a circuit computes: random circuits with constants, copies and double inputs, before
//! and after, for every combination of inputs, by the plainest evaluation there is.
#![allow(clippy::unwrap_used)]
mod common;
use common::Random;
use fpga::circuit::{Gate, HIGH, Signal};
use fpga::model::Nothing;
use fpga::optimise::{INPUTS_MAX, optimise};

type Circuit = fpga::circuit::Circuit<Nothing>;

const INPUTS: u32 = 7;

/// Gates in order, so that one pass is enough.
fn evaluate(circuit: &Circuit, inputs: u32) -> Vec<bool> {
    let mut level = vec![false; circuit.signals as usize];
    level[HIGH as usize] = true;
    for i in 0..INPUTS {
        level[(2 + i) as usize] = inputs >> i & 1 == 1;
    }
    for gate in &circuit.gates {
        let index = gate.inputs.iter().enumerate().fold(0, |x, (bit, s)| x | usize::from(level[*s as usize]) << bit);
        level[gate.out as usize] = gate.table >> index & 1 == 1;
    }
    level
}

fn random_circuit(random: &mut Random, gates: usize) -> Circuit {
    let mut circuit = Circuit { signals: 2 + INPUTS, ..Circuit::default() };
    for _ in 0..gates {
        let count = 1 + random.below(4);
        // near ones often, so that chains, double inputs and constants come up
        let pick = |random: &mut Random| match random.below(8) {
            0 => random.below(2) as Signal,
            1..5 => circuit.signals - 1 - random.below(4) as Signal,
            _ => random.below(circuit.signals as usize) as Signal,
        };
        let inputs = (0..count).map(|_| pick(random)).collect();
        let table = match random.below(6) {
            0 => 0b10,
            1 => 0b01,
            2 => 0b1000_0000,
            _ => random.next(),
        };
        let table = table & ((1 << (1 << count)) - 1);
        circuit.gates.push(Gate { inputs, table, out: circuit.signals });
        circuit.signals += 1;
    }
    circuit
}

#[test]
fn random_circuits_keep_their_function() {
    let mut random = Random(3);
    let (mut before_total, mut after_total) = (0, 0);
    for round in 0..3000 {
        let gates = 1 + random.below(30);
        let before = random_circuit(&mut random, gates);
        let keep: Vec<Signal> = (0..4).map(|_| random.below(before.signals as usize) as Signal).collect();
        let mut after = before.clone();
        let same = optimise(&mut after, &keep, INPUTS_MAX);
        assert!(after.gates.iter().all(|g| g.inputs.len() <= INPUTS_MAX));
        for inputs in 0..1 << INPUTS {
            let (old, new) = (evaluate(&before, inputs), evaluate(&after, inputs));
            for signal in &keep {
                let (wanted, got) = (old[*signal as usize], new[same[*signal as usize] as usize]);
                assert_eq!(
                    wanted, got,
                    "round {round}: signal {signal} for inputs {inputs:b}\n{:?}\n{:?}",
                    before.gates, after.gates
                );
            }
        }
        before_total += before.gates.len();
        after_total += after.gates.len();
    }
    eprintln!("{before_total} gates became {after_total}");
    assert!(after_total * 3 < before_total, "the optimiser does too little");
}
