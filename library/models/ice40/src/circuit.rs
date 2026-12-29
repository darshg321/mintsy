//! The design as gates, flip-flops and blocks, with every cell of the chip taken apart into these.
//!
//! IO blocks become flip-flops and gates around a bare pad, latches become gates with a loop, and the carry becomes a gate
//! of its own. What the evaluator then runs knows nothing about iCE40 cells except the big blocks.
use crate::blocks::{Cell, MacSettings, Ram};
use crate::chipdb::Pio;
use crate::netlist::{Net, Netlist, Pad, Sig, Special, Trouble};
use board::Kind;
use fpga::circuit::{Ff, Gate, HIGH, LOW, Signal};

const NONE: u32 = u32::MAX;

/// A pad as the board sees it.
#[derive(Debug, Clone)]
pub struct PadPort {
    pub pio: Pio,
    /// Carries what the board puts on the pad.
    pub input: Signal,
    pub output: Signal,
    pub enable: Signal,
    pub pull_up: Option<f64>,
}

/// Something that makes clock edges by itself.
#[derive(Debug, Clone, PartialEq)]
pub enum Oscillator {
    /// 48 MHz divided by 1, 2, 4 or 8.
    High {
        divider: u32,
    },
    Low,
}

#[derive(Debug, Clone)]
pub struct ClockSource {
    pub oscillator: Oscillator,
    pub signal: Signal,
    /// Power and enable.
    pub on: [Signal; 2],
}

/// The circuit, and what connects it to the world outside of the fabric.
#[derive(Debug, Clone, Default)]
pub struct Circuit {
    pub logic: fpga::circuit::Circuit<Cell>,
    pub pads: Vec<PadPort>,
    pub clocks: Vec<ClockSource>,
    /// Cells that are simulated outside the evaluator, with the signals at their ports.
    pub specials: Vec<SpecialPort>,
    /// The outputs of all logic cells, by tile and number.
    pub cells: Vec<([u8; 3], Signal)>,
    pub troubles: Vec<Trouble>,
}

#[derive(Debug, Clone)]
pub struct SpecialPort {
    pub cell: Special,
    pub inputs: Vec<(&'static str, Signal)>,
    /// Signals that the cell drives.
    pub outputs: Vec<(&'static str, Signal)>,
}

impl SpecialPort {
    pub fn input(&self, name: &str) -> Signal {
        self.inputs.iter().find(|i| i.0 == name).map_or(LOW, |i| i.1)
    }
    pub fn output(&self, name: &str) -> Option<Signal> {
        self.outputs.iter().find(|o| o.0 == name).map(|o| o.1)
    }
}

/// Tables of the gates that the cells are made of; the first input is the lowest bit of the index.
const MAJORITY: u64 = 0b1110_1000;
/// Input 2 chooses input 1 (high) or input 0.
const CHOOSE: u64 = 0b1100_1010;
const NOT: u64 = 0b01;

impl Circuit {
    pub fn new(netlist: &Netlist) -> Self {
        let mut builder = Builder { signal: vec![NONE; netlist.device.net_count as usize], circuit: Self::default() };
        builder.circuit.troubles.clone_from(&netlist.troubles);
        builder.name_outputs(netlist);
        builder.logic(netlist);
        for pad in &netlist.pads {
            builder.pad(pad);
        }
        builder.rams(netlist);
        for special in &netlist.specials {
            builder.special(special, netlist);
        }
        builder.circuit
    }
}

struct Builder {
    /// The signal of each net that a cell drives.
    signal: Vec<Signal>,
    circuit: Circuit,
}

impl Builder {
    fn define(&mut self, net: Net) -> Signal {
        let Some(slot) = self.signal.get_mut(net as usize) else { return LOW };
        if *slot == NONE {
            *slot = self.circuit.logic.new_signal();
        }
        *slot
    }
    fn alias(&mut self, net: Net, signal: Signal) {
        if let Some(slot) = self.signal.get_mut(net as usize) {
            *slot = signal;
        }
    }
    /// A net that no cell drives reads as low.
    fn read(&self, sig: Sig) -> Signal {
        match sig {
            Sig::Low => LOW,
            Sig::High => HIGH,
            Sig::Net(net) => self.signal.get(net as usize).copied().filter(|s| *s != NONE).unwrap_or(LOW),
        }
    }

    /// First give every output its signal, so that the inputs can be looked up in any order.
    fn name_outputs(&mut self, netlist: &Netlist) {
        for cell in &netlist.logic {
            let out = self.define(cell.out);
            if let Some(net) = cell.table_out {
                let signal = if cell.ff.is_some() { self.define(net) } else { out };
                self.alias(net, signal);
            }
            if let Some((_, carry)) = cell.carry {
                self.define(carry);
            }
        }
        for pad in &netlist.pads {
            pad.inputs.iter().flatten().for_each(|net| _ = self.define(*net));
            if let Some(net) = pad.global {
                self.define(net);
            }
        }
        for ram in &netlist.rams {
            ram.read_data.iter().for_each(|net| _ = self.define(*net));
        }
        for special in &netlist.specials {
            // the same clock on two ways
            let twins = |name: &str| match name {
                "CLKHF" => special.output("CLKHF_FABRIC"),
                "CLKLF" => special.output("CLKLF_FABRIC"),
                "GLOBAL_A" => special.output("CORE_A"),
                "GLOBAL_B" => special.output("CORE_B"),
                _ => None,
            };
            for (name, net) in &special.outputs {
                let signal = match twins(name) {
                    Some(twin) => self.define(twin),
                    None => self.define(*net),
                };
                self.alias(*net, signal);
            }
        }
    }

    fn logic(&mut self, netlist: &Netlist) {
        for cell in &netlist.logic {
            let inputs = cell.inputs.map(|i| self.read(i));
            let out = self.read(Sig::Net(cell.out));
            self.circuit.cells.push((cell.place, out));
            if let Some((carry_in, carry_out)) = cell.carry {
                let gate = Gate {
                    inputs: vec![inputs[1], inputs[2], self.read(carry_in)],
                    table: MAJORITY,
                    out: self.read(Sig::Net(carry_out)),
                };
                self.circuit.logic.gates.push(gate);
            }
            let table_out = if let Some(ff) = cell.ff {
                let d = match cell.table_out {
                    Some(net) => self.read(Sig::Net(net)),
                    None => self.circuit.logic.new_signal(),
                };
                self.circuit.logic.ffs.push(Ff {
                    d,
                    q: out,
                    clock: self.read(ff.clock),
                    falling: ff.falling,
                    enable: self.read(ff.enable),
                    reset: self.read(ff.reset),
                    set: ff.set,
                    is_async: ff.is_async,
                    starts_high: false,
                });
                d
            } else {
                out
            };
            self.circuit.logic.gates.push(Gate { inputs: inputs.to_vec(), table: u64::from(cell.table), out: table_out });
        }
    }

    /// `SB_IO` as in the iCE40 Technology Library (FPGA-TN-02026), "Input Pin Function Table" and "Output Pin Function
    /// Table", and `cells_sim.v` of Yosys.
    fn pad(&mut self, pad: &Pad) {
        let [direct, second] = pad.inputs;
        let has_output = pad.kind & 0x30 != 0;
        let is_input = direct.is_some() || second.is_some() || pad.global.is_some() || pad.feeds_pll;
        if !is_input && !has_output && pad.pull_up.is_none() {
            return;
        }
        let at = pad.pio;
        if pad.differential {
            self.trouble(
                Kind::Library,
                "differential input",
                format!("the differential input at IO block {},{} is read as a plain input", at.x, at.y),
            );
        }
        let input = self.circuit.logic.new_signal();
        let [enable, input_clock, output_clock, latch] =
            [pad.clock_enable, pad.input_clock, pad.output_clock, pad.latch].map(|s| self.read(s));
        let [out0, out1] = pad.outputs.map(|s| self.read(s));
        let output_enable = self.read(pad.output_enable);
        let falling = pad.falling;
        let circuit = &mut self.circuit.logic;

        let arriving = if pad.input_on { input } else { LOW };
        if let Some(net) = direct {
            let value = if pad.kind & 1 != 0 { arriving } else { circuit.ff(arriving, input_clock, falling, enable) };
            let out = self.signal[net as usize];
            // latched: high holds the value, which a gate does by reading its own output
            let gate = if pad.kind & 2 != 0 {
                Gate { inputs: vec![value, out, latch], table: CHOOSE, out }
            } else {
                Gate { inputs: vec![value], table: 0b10, out }
            };
            circuit.gates.push(gate);
        }
        // the clock enable for the second edge is taken over at the first one
        if let Some(net) = second {
            let held = if enable == HIGH { HIGH } else { circuit.ff(enable, input_clock, falling, HIGH) };
            let q = circuit.ff(arriving, input_clock, !falling, held);
            circuit.gates.push(Gate { inputs: vec![q], table: 0b10, out: self.signal[net as usize] });
        }
        if let Some(net) = pad.global {
            circuit.gates.push(Gate { inputs: vec![arriving], table: 0b10, out: self.signal[net as usize] });
        }

        let output = match pad.kind >> 2 & 3 {
            _ if !has_output => LOW,
            0b00 => {
                let first = circuit.ff(out0, output_clock, falling, enable);
                let held = if enable == HIGH { HIGH } else { circuit.ff(enable, output_clock, falling, HIGH) };
                let second = circuit.ff(out1, output_clock, !falling, held);
                let halves = if falling { [first, second] } else { [second, first] };
                circuit.gate(&[halves[0], halves[1], output_clock], CHOOSE)
            }
            0b01 => circuit.ff(out0, output_clock, falling, enable),
            0b10 => out0,
            _ => {
                let q = circuit.ff(out0, output_clock, falling, enable);
                circuit.gate(&[q], NOT)
            }
        };
        let enable = match pad.kind >> 4 {
            0b00 => LOW,
            0b01 => HIGH,
            0b10 => output_enable,
            _ => circuit.ff(output_enable, output_clock, falling, enable),
        };
        self.circuit.pads.push(PadPort { pio: at, input, output, enable, pull_up: pad.pull_up });
    }

    fn rams(&mut self, netlist: &Netlist) {
        for ram in &netlist.rams {
            let read: Vec<Signal> = ram.read_address.iter().chain(&ram.read[..2]).map(|s| self.read(*s)).collect();
            let write = ram.write_address.iter().chain(&ram.write[..2]).chain(&ram.write_data).chain(&ram.mask);
            let write = write.map(|s| self.read(*s)).collect();
            let outputs = ram.read_data.iter().map(|net| self.read(Sig::Net(*net))).collect();
            let clocks = [(self.read(ram.read[2]), ram.read_falling), (self.read(ram.write[2]), ram.write_falling)];
            let read = std::array::from_fn(|i| read.get(i).copied().unwrap_or(LOW));
            let model = Ram::new(ram.read_mode, ram.write_mode, ram.words.clone());
            self.circuit.logic.blocks.push(Cell::ram(model, read, write, outputs, clocks));
        }
    }

    fn trouble(&mut self, kind: Kind, about: &'static str, message: String) {
        self.circuit.troubles.push(Trouble { kind, message, about });
    }

    fn special(&mut self, cell: &Special, netlist: &Netlist) {
        let output = |builder: &Self, name: &str| cell.output(name).map_or(LOW, |net| builder.read(Sig::Net(net)));
        let bus = |name: &str, count: usize| (0..count).map(|i| cell.input(&format!("{name}_{i}"))).collect::<Vec<_>>();
        match cell.kind {
            "HFOSC" | "LFOSC" => {
                let (oscillator, prefix) = if cell.kind == "HFOSC" {
                    (Oscillator::High { divider: 1 << cell.number("CLKHF_DIV") }, "CLKHF")
                } else {
                    (Oscillator::Low, "CLKLF")
                };
                let signal = [prefix, &format!("{prefix}_FABRIC")].iter().find_map(|name| cell.output(name));
                let Some(signal) = signal.map(|net| self.read(Sig::Net(net))) else { return };
                let on = ["PU", "EN"].map(|name| self.read(cell.input(&format!("{prefix}{name}"))));
                self.circuit.clocks.push(ClockSource { oscillator, signal, on });
            }
            "SPRAM" if cell.is_set("SPRAM_EN") => {
                let mut inputs = bus("ADDRESS", 14);
                inputs.extend(bus("MASKWREN", 4));
                inputs.extend(["WREN", "CHIPSELECT", "STANDBY", "SLEEP", "POWEROFF"].map(|name| cell.input(name)));
                inputs.extend(bus("DATAIN", 16));
                let inputs = inputs.into_iter().map(|s| self.read(s)).collect();
                let outputs = (0..16).map(|i| output(self, &format!("DATAOUT_{i}"))).collect();
                let clock = (self.read(cell.input("CLOCK")), false);
                self.circuit.logic.blocks.push(Cell::spram(inputs, outputs, clock));
            }
            "MAC16" => self.mac(cell, netlist),
            "SPRAM" => {}
            _ => {
                let inputs = cell.inputs.iter().map(|(name, sig)| (*name, self.read(*sig))).collect();
                let outputs = cell.outputs.iter().map(|(name, net)| (*name, self.read(Sig::Net(*net)))).collect();
                self.circuit.specials.push(SpecialPort { cell: cell.clone(), inputs, outputs });
            }
        }
    }

    fn mac(&mut self, cell: &Special, netlist: &Netlist) {
        let settings = MacSettings::new(cell);
        if (cell.output("CO").is_none() && !(0..32).any(|i| cell.output(&format!("O_{i}")).is_some()))
            && !netlist.specials.iter().any(|s| s.kind == "MAC16" && s.x == cell.x && s.y == cell.y + 5)
        {
            return;
        }
        let mut inputs = Vec::new();
        for name in ["A", "B", "C", "D"] {
            inputs.extend((0..16).map(|i| cell.input(&format!("{name}_{i}"))));
        }
        inputs.extend(crate::blocks::MAC_CONTROLS.map(|name| match name {
            // active when nothing is connected
            "CE" => cell.input_or(name, Sig::High),
            _ => cell.input(name),
        }));
        let mut inputs: Vec<Signal> = inputs.into_iter().map(|s| self.read(s)).collect();
        // The cascade goes up from multiplier to multiplier without a switch. The lowest gets nothing, nor does the one at
        // 23, because the SPRAM side of the chip lies between (`last_dsp_y` in `nextpnr/ice40/chipdb.py`).
        let below = self.circuit.logic.blocks.iter().find(|b| matches!(&b.model, Cell::Mac(m) if m.settings.feeds(&settings)));
        let cascade = below.map_or([LOW, LOW], |b| [b.ports[0].outputs[33], b.ports[0].outputs[34]]);
        inputs.extend(cascade);
        let mut outputs: Vec<Signal> = (0..32)
            .map(|i| cell.output(&format!("O_{i}")))
            .chain([cell.output("CO")])
            .map(|net| net.map_or(LOW, |net| self.read(Sig::Net(net))))
            .collect();
        outputs.extend([self.circuit.logic.new_signal(), self.circuit.logic.new_signal()]);
        let clock = (self.read(cell.input("CLK")), false);
        self.circuit.logic.blocks.push(Cell::mac(settings, inputs, outputs, clock));
    }
}
