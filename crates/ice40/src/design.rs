//! A bitstream made ready to run: the evaluator, and which of its wires are which pad, clock or port.
use crate::bitstream::Bitstream;
use crate::chipdb::{self, Device, Pio};
use crate::circuit::{Circuit, LOW, Oscillator, Signal};
use crate::compile::compile;
use crate::engine::Engine;
use crate::netlist::{Netlist, Special, Trouble};
use crate::optimise::{INPUTS_MAX, optimise};
use crate::waves::{self, Waves};

/// Numbers of the wires of a pad: `input` for `Engine::set`, the others for `Engine::watched`.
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
    pub pull_up: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Clock {
    pub oscillator: Oscillator,
    pub input: usize,
    /// Watched wires: powered, enabled.
    pub on: [usize; 2],
}

/// A cell that is simulated outside the evaluator. Its inputs are watched wires, its outputs are inputs of the evaluator.
#[derive(Debug, Clone)]
pub struct Port {
    pub cell: Special,
    pub inputs: Vec<(&'static str, usize)>,
    pub outputs: Vec<(&'static str, usize)>,
    /// PLL: the pad that is its reference in the types with a pad, and the evaluator's input on REFERENCECLK if that is a
    /// pad or a clock and not a wire of the design.
    pub reference_pad: Option<usize>,
    pub reference_clock: Option<usize>,
}

impl Port {
    pub fn input(&self, name: &str) -> Option<usize> {
        self.inputs.iter().find(|i| i.0 == name).map(|i| i.1)
    }
    pub fn output(&self, name: &str) -> Option<usize> {
        self.outputs.iter().find(|o| o.0 == name).map(|o| o.1)
    }
}

/// The two ways to run a circuit. They give the same results; the second one is slower and can do gates in a loop.
pub enum Runner {
    Waves(Box<Waves>),
    Events(Box<Engine>),
}

/// Calls the same function of either.
macro_rules! either {
    ($self:ident, $runner:ident => $call:expr) => {
        match $self {
            Self::Waves($runner) => $call,
            Self::Events($runner) => $call,
        }
    };
}

impl Runner {
    /// Moves an input and lets the circuit settle.
    pub fn set(&mut self, input: usize, level: bool) {
        either!(self, runner => runner.set(input, level));
    }
    pub fn level(&self, input: usize) -> bool {
        either!(self, runner => runner.level(input))
    }
    /// Level of a watched wire.
    pub fn watched(&self, index: usize) -> bool {
        either!(self, runner => runner.watched(index))
    }
    /// Watched wires as a bit map.
    pub fn watched_words(&self) -> &[u64] {
        either!(self, runner => runner.watched_words())
    }
    /// Did a watched wire change since `take_changed`?
    pub fn has_changed(&self) -> bool {
        either!(self, runner => runner.has_changed())
    }
    /// The same, and forgets it.
    pub fn take_changed(&mut self) -> bool {
        either!(self, runner => runner.take_changed())
    }
    /// Nothing in the circuit reads this input.
    pub fn is_unused(&self, input: usize) -> bool {
        either!(self, runner => runner.is_unused(input))
    }
    /// Does anything listen to the falling edges of this input?
    pub fn needs_falling(&self, input: usize) -> bool {
        either!(self, runner => runner.needs_falling(input))
    }
    /// The gates kept changing and were stopped.
    pub fn oscillates(&self) -> bool {
        either!(self, runner => runner.oscillates)
    }
    pub fn has_multiplier_or_spram(&self) -> bool {
        either!(self, runner => runner.has_multiplier_or_spram())
    }
    /// Gates and flip-flops computed so far.
    pub fn evaluations(&self) -> u64 {
        either!(self, runner => runner.evaluations)
    }
}

pub struct Design {
    pub device: &'static Device,
    pub engine: Runner,
    pub pads: Vec<Pad>,
    pub clocks: Vec<Clock>,
    pub specials: Vec<Port>,
    /// Outputs of logic cells that were asked for, as watched wires.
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
    pub fn new(image: &Bitstream) -> Result<Self, String> {
        Self::with_probes(image, |_| false, true)
    }

    /// Keeps the outputs of the chosen logic cells (tile and number) visible, for debugging. It runs slower. Without
    /// `waves` it takes the evaluator that goes from event to event in any case.
    pub fn with_probes(image: &Bitstream, wanted: impl Fn([u8; 3]) -> bool, waves: bool) -> Result<Self, String> {
        let die = image.die().map_err(|fault| fault.to_string())?;
        let device = chipdb::device(die).ok_or_else(|| format!("the chip database has no {die}"))?;
        Ok(Self::from_circuit(device, Circuit::new(&Netlist::extract(image, device)), wanted, waves))
    }

    fn from_circuit(device: &'static Device, mut circuit: Circuit, wanted: impl Fn([u8; 3]) -> bool, waves: bool) -> Self {
        let (mut inputs, mut watched) = (Numbers::default(), Numbers::default());
        let mut pads: Vec<Pad> = circuit
            .pads
            .iter()
            .map(|p| Pad {
                pio: p.pio,
                input: inputs.of(p.input),
                output: watched.of(p.output),
                enable: watched.of(p.enable),
                is_output: false,
                is_input: false,
                pull_up: p.pull_up,
            })
            .collect();
        let clocks = circuit
            .clocks
            .iter()
            .map(|c| Clock { oscillator: c.oscillator.clone(), input: inputs.of(c.signal), on: c.on.map(|s| watched.of(s)) })
            .collect();
        let mut specials: Vec<Port> = circuit
            .specials
            .iter()
            .map(|s| Port {
                cell: s.cell.clone(),
                inputs: s.inputs.iter().map(|(name, signal)| (*name, watched.of(*signal))).collect(),
                outputs: s.outputs.iter().map(|(name, signal)| (*name, inputs.of(*signal))).collect(),
                reference_pad: None,
                reference_clock: None,
            })
            .collect();
        let probes = circuit.cells.iter().filter(|c| wanted(c.0)).map(|(place, signal)| (*place, watched.of(*signal))).collect();
        // the wave evaluator has gates of four inputs
        let same = optimise(&mut circuit, &watched.0, if waves { 4 } else { INPUTS_MAX });
        let mut watched: Vec<Signal> = watched.0.iter().map(|s| same[*s as usize]).collect();
        for port in specials.iter_mut().filter(|s| s.cell.kind == "PLL") {
            port.reference_pad = pll_pad(device, &port.cell).and_then(|pio| pads.iter().position(|p| p.pio == pio));
            let Some(wire) = port.input("REFERENCECLK").filter(|wire| watched[*wire] != LOW) else { continue };
            port.reference_clock = inputs.0.iter().position(|s| *s == watched[wire]);
            // a clock is known by its frequency: nobody has to look at millions of edges
            if port.reference_clock.is_some() {
                watched[wire] = LOW;
            }
        }
        let by_waves = if waves { waves::compile(&circuit, &inputs.0, &watched) } else { None };
        let engine = match by_waves {
            Some(waves) => Runner::Waves(Box::new(waves)),
            None => Runner::Events(Box::new(compile(&circuit, &inputs.0, &watched))),
        };
        for pad in &mut pads {
            pad.is_output = watched[pad.enable] != LOW;
            pad.is_input = !engine.is_unused(pad.input) || watched.contains(&inputs.0[pad.input]);
        }
        for port in specials.iter().filter(|s| s.cell.kind == "PLL") {
            let is_pad_type = port.cell.number("PLLTYPE") & 1 == 0;
            let from_pad = port.reference_pad.filter(|_| is_pad_type);
            let from_clock = port.reference_clock.and_then(|input| pads.iter().position(|pad| pad.input == input));
            if let Some(pad) = from_pad.or(from_clock.filter(|_| !is_pad_type)) {
                pads[pad].is_input = true;
            }
        }
        let size = [circuit.gates.len(), circuit.ffs.len(), circuit.blocks.len()];
        Self { device, engine, pads, clocks, specials, probes, troubles: circuit.troubles, size }
    }

    pub fn pad(&self, pio: Pio) -> Option<&Pad> {
        self.pads.iter().find(|p| p.pio == pio)
    }
}

/// The pad of output A, which is the reference input in the PLL types with a pad.
fn pll_pad(device: &Device, cell: &Special) -> Option<Pio> {
    let port = device.cells.iter().find(|c| c.kind == cell.kind && (c.x, c.y) == (cell.x, cell.y))?.port("PLLOUT_A")?;
    Some(Pio { x: port.x, y: port.y, z: port.at.parse().ok()? })
}
