//! A bitstream made ready to run: the evaluator, and which of its wires are which pad or clock.
use crate::bitstream::Image;
use crate::cells::Cell;
use crate::circuit::{Circuit, Pll, Source, Trouble};
use crate::database::Pio;
use crate::io::Pull;
use fpga::circuit::{HIGH, LOW, Signal};
use fpga::clockwork::{Bypass, Clockwork, Oscillator, PllOutput, Reference, Switch};
use fpga::compile::compile;
use fpga::edges::Rate;
use fpga::optimise::{INPUTS_MAX, optimise};
use fpga::runner::Runner;
use fpga::waves;

/// The internal oscillator before its divider: "310 MHz nominal" (FPGA-TN-02200, OSCG).
pub const OSCILLATOR_HZ: u64 = 310_000_000;
/// tLOCK, "PLL lock-in time", at most 15 ms (FPGA-DS-02012, "sysCLOCK PLL Timing"). The outputs run in that time already: a design
/// that counts how long the lock is missing relies on it, as the reset in the memory test of the Icepi Zero does.
const LOCK_TIME: board::Ns = 15_000_000;

/// Numbers of the wires of a pad: `input` for `Runner::set`, the others for `Runner::watched`.
#[derive(Debug, Clone)]
pub struct Pad {
    pub pio: Pio,
    pub input: usize,
    pub output: usize,
    pub enable: usize,
    /// It may drive the pad at some time.
    pub is_output: bool,
    /// The design reads it.
    pub is_input: bool,
    pub standard: &'static str,
    pub pull: Pull,
    pub open_drain: bool,
    pub drive: Option<u8>,
    pub is_complement: bool,
    /// The input with the only clock whose edges can change the output: a clock that is passed on, or bits that leave with it.
    pub bit_clock: Option<usize>,
}

pub struct Design {
    pub engine: Runner<Cell>,
    pub clocks: Clockwork,
    pub pads: Vec<Pad>,
    /// Watched wires of the clock pin of the flash: output and tristate.
    pub flash_clock: Option<[usize; 2]>,
    /// Inputs of the design from the JTAG port, and the watched wires of its answers.
    pub jtag: Vec<(&'static str, usize)>,
    pub jtag_out: [usize; 2],
    /// Settings of the PLLs, in the order of `Clockwork::attempts`.
    pub plls: Vec<Pll>,
    /// Outputs of flip-flops that were asked for, as watched wires.
    pub probes: Vec<([u8; 3], usize)>,
    pub troubles: Vec<Trouble>,
    /// Gates, flip-flops and blocks that are left to run.
    pub size: [usize; 3],
}

/// Hands out numbers for wires in the order in which they are asked for.
#[derive(Default)]
struct Numbers(Vec<Signal>);

impl Numbers {
    fn of(&mut self, signal: Signal) -> usize {
        self.0.push(signal);
        self.0.len() - 1
    }
}

impl Design {
    pub fn new(image: &Image) -> Result<Self, String> {
        Self::with_probes(image, |_| false, true)
    }
    /// Keeps the outputs of the chosen flip-flops (row, column, number) visible, for debugging. It runs slower. Without
    /// `waves` only the evaluator that goes from event to event is used.
    pub fn with_probes(image: &Image, wanted: impl Fn([u8; 3]) -> bool, waves: bool) -> Result<Self, String> {
        Ok(Self::from_circuit(Circuit::new(image)?, wanted, waves))
    }

    fn from_circuit(mut circuit: Circuit, wanted: impl Fn([u8; 3]) -> bool, waves: bool) -> Self {
        let (mut inputs, mut watched) = (Numbers::default(), Numbers::default());
        // a pad that nobody reads has a wire of its own all the same
        for pad in circuit.pads.iter_mut().filter(|pad| pad.input == LOW) {
            pad.input = circuit.logic.new_signal();
        }
        let mut pads: Vec<Pad> = circuit
            .pads
            .iter()
            .map(|pad| Pad {
                pio: pad.pio,
                input: inputs.of(pad.input),
                output: watched.of(pad.output),
                enable: watched.of(pad.enable),
                is_output: false,
                is_input: false,
                standard: pad.standard,
                pull: pad.pull,
                open_drain: pad.open_drain,
                drive: pad.drive,
                is_complement: pad.is_complement,
                bit_clock: None,
            })
            .collect();
        let flash_clock = circuit.ports.flash_clock.map(|wires| wires.map(|signal| watched.of(signal)));
        let jtag = circuit.ports.jtag.iter().map(|(name, signal)| (*name, inputs.of(*signal))).collect();
        let jtag_out = circuit.ports.jtag_out.map(|signal| watched.of(signal));
        let mut oscillators = Vec::new();
        let mut plls: Vec<(Pll, usize, [usize; 4], usize)> = Vec::new();
        for clock in &circuit.clocks {
            match &clock.source {
                Source::Oscillator(divider) => oscillators.push(Oscillator {
                    input: inputs.of(clock.signal),
                    rate: Rate::new(OSCILLATOR_HZ, u64::from(*divider)),
                    powered: Vec::new(),
                    delay: 0,
                    enabled: Vec::new(),
                }),
                Source::Pll(pll) => {
                    let outputs = pll.outputs.map(|output| inputs.of(output.signal));
                    plls.push((pll.as_ref().clone(), watched.of(pll.reference), outputs, inputs.of(pll.lock)));
                }
            }
        }
        let switches: Vec<[Switch; 2]> =
            plls.iter().map(|(pll, ..)| [(watched.of(pll.reset), false), (watched.of(pll.standby), false)]).collect();
        let enables: Vec<[Switch; 4]> =
            plls.iter().map(|(pll, ..)| pll.outputs.map(|output| (watched.of(output.enable), true))).collect();
        let probes = circuit.ffs.iter().filter(|ff| wanted(ff.0)).map(|(place, signal)| (*place, watched.of(*signal))).collect();

        let mut logic = circuit.logic;
        // the wave evaluator has gates of four inputs
        let same = optimise(&mut logic, &watched.0, if waves { 4 } else { INPUTS_MAX });
        let mut watched: Vec<Signal> = watched.0.iter().map(|signal| same[*signal as usize]).collect();
        let mut references = Vec::new();
        for (_, wire, ..) in &plls {
            let signal = watched[*wire];
            let input = inputs.0.iter().position(|input| *input == signal).filter(|_| signal > HIGH);
            references.push(match input {
                Some(input) => {
                    // a clock is known by its frequency: nobody has to look at millions of edges
                    watched[*wire] = LOW;
                    Reference::Input(input)
                }
                None if signal > HIGH => Reference::Watched(*wire),
                None => Reference::None,
            });
        }
        let ahead = if waves { waves::compile(&logic, &inputs.0, &watched) } else { None };
        let engine = Runner::new(compile(&logic, &inputs.0, &watched), ahead);
        for pad in &mut pads {
            pad.is_output = watched[pad.enable] != LOW;
            let is_reference = references.contains(&Reference::Input(pad.input));
            pad.is_input = is_reference || !engine.is_unused(pad.input) || watched.contains(&inputs.0[pad.input]);
        }
        let cones = Cones::new(&logic);
        for pad in pads.iter_mut().filter(|pad| pad.is_output) {
            let clock = cones.clock(watched[pad.output]);
            pad.bit_clock = clock.and_then(|clock| inputs.0.iter().position(|input| *input == clock));
        }
        let machines = plls
            .iter()
            .zip(&references)
            .zip(switches.iter().zip(&enables))
            .map(|(((pll, _, outputs, lock), reference), (switches, enables))| fpga::clockwork::Pll {
                reference: *reference,
                running: switches.to_vec(),
                lock_time: LOCK_TIME,
                runs_while_locking: true,
                lock: Some(*lock),
                outputs: (0..4)
                    .filter(|i| pll.outputs[*i].signal != LOW)
                    .map(|i| pll.output(i, outputs[i], enables[i]))
                    .collect(),
            })
            .collect();
        let clocks = Clockwork::new(&engine, oscillators, machines, pads.iter().map(|pad| pad.input));
        Self {
            engine,
            clocks,
            pads,
            flash_clock,
            jtag,
            jtag_out,
            plls: plls.into_iter().map(|pll| pll.0).collect(),
            probes,
            troubles: circuit.troubles.into_iter().collect(),
            size: [logic.gates.len(), logic.ffs.len(), logic.blocks.len()],
        }
    }
    pub fn pad(&self, pio: Pio) -> Option<&Pad> {
        self.pads.iter().find(|pad| pad.pio == pio)
    }
    /// Nothing drives the pad and nobody reads it.
    pub fn is_idle(&self, pad: usize) -> bool {
        !self.pads[pad].is_input && !self.pads[pad].is_output
    }
}

impl Pll {
    /// The oscillator as a ratio to the reference: it runs so that the feedback, behind the divider of its output, is
    /// `CLKFB_DIV` / `CLKI_DIV` of the reference (FPGA-TN-02200, "PLL Divider").
    pub fn oscillator(&self) -> (u64, u64) {
        let behind = self.outputs.get(self.feedback).map_or(1, |output| output.divider);
        (u64::from(self.feedback_divider) * u64::from(behind), u64::from(self.reference_divider))
    }
    fn output(&self, index: usize, input: usize, enabled: Switch) -> PllOutput {
        let (multiplier, divider) = self.oscillator();
        let output = self.outputs[index];
        let own = u64::from(output.divider.max(1));
        // The feedback output rises with the reference, the others by the difference of the phase settings later. In eighths
        // of a period of the oscillator.
        let eighths = |phase: [u32; 2]| i64::from(phase[0]) * 8 + i64::from(phase[1]);
        let feedback = self.outputs.get(self.feedback).map_or(0, |output| eighths(output.phase));
        let parts = 8 * own;
        let delay = (eighths(output.phase) - feedback).rem_euclid(parts as i64) as u64;
        PllOutput {
            input,
            ratio: (multiplier, divider * own),
            delay: (delay, parts),
            bypass: if output.bypassed { Bypass::Always } else { Bypass::Never },
            enabled: vec![enabled],
        }
    }
}

/// Finds out which clocks an output hangs on.
struct Cones<'a> {
    logic: &'a fpga::circuit::Circuit<Cell>,
    /// What makes each signal: a gate, or a flip-flop with the highest bit set. `u32::MAX`: something else.
    maker: Vec<u32>,
}

const IS_FF: u32 = 1 << 31;

impl<'a> Cones<'a> {
    fn new(logic: &'a fpga::circuit::Circuit<Cell>) -> Self {
        let mut maker = vec![u32::MAX; logic.signals as usize];
        logic.gates.iter().enumerate().for_each(|(index, gate)| maker[gate.out as usize] = index as u32);
        logic.ffs.iter().enumerate().for_each(|(index, ff)| maker[ff.q as usize] = index as u32 | IS_FF);
        Self { logic, maker }
    }
    /// The clock if there is only one, and nothing else gets to the output without it.
    fn clock(&self, output: Signal) -> Option<Signal> {
        let clocks: std::collections::BTreeSet<Signal> = self.logic.ffs.iter().map(|ff| ff.clock).collect();
        let mut clock = None;
        let (mut open, mut seen) = (vec![output], std::collections::BTreeSet::new());
        while let Some(signal) = open.pop() {
            if signal <= HIGH || !seen.insert(signal) {
                continue;
            }
            let own = match self.maker[signal as usize] {
                // an input counts only as a clock
                u32::MAX if signal == output || clocks.contains(&signal) => signal,
                u32::MAX => return None,
                index if index & IS_FF != 0 => {
                    let ff = &self.logic.ffs[(index & !IS_FF) as usize];
                    if ff.is_async && ff.reset != LOW {
                        return None;
                    }
                    ff.clock
                }
                index => {
                    open.extend(&self.logic.gates[index as usize].inputs);
                    continue;
                }
            };
            if clock.replace(own).is_some_and(|other| other != own) {
                return None;
            }
        }
        clock
    }
}
