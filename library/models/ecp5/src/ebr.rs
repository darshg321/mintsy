//! Block RAM: from the settings and wires of a `DP16KD` or `PDPW16KD` to the ports of a memory (Lattice FPGA-TN-02204).
use crate::cells::{Cell, EBR_INPUTS, Ebr, Side, WriteMode};
use crate::circuit::{Builder, Flop};
use board::Kind;
use fpga::circuit::{Block, HIGH, LOW, Port, Role, Signal};

/// The wires of one side.
struct Wires {
    address: Vec<Signal>,
    clock: (Signal, bool),
    enable: Signal,
    write: Signal,
    select: Vec<Signal>,
    reset: Signal,
    output_enable: Signal,
    data: Vec<Signal>,
}

impl Builder<'_> {
    pub(crate) fn ebr(&mut self, row: u8, column: u8) {
        if !self.build_once(row, column, 9) {
            return;
        }
        let database = self.database;
        let here = self.group(row, column, 1);
        // a place has the end of one block and the beginning of the next; the wires belong to the one that begins
        let Some(z) = (0..4).rev().find(|z| here.choice(database, &format!("EBR{z}.CLKAMUX")).is_some()) else {
            return;
        };
        let routes = crate::routes::Routes::new(database, self.device, &self.image.cram);
        let group = routes.group(row, column, 3);
        let name = |setting: &str| format!("EBR{z}.{setting}");
        let is = |setting: &str, option: &str| group.is(database, &name(setting), option);
        let number = |setting: &str| group.choice(database, &name(setting)).and_then(|text| text.parse::<u8>().ok());

        let is_wide = is("MODE", "PDPW16KD");
        let select = |side: &str| group.word(database, &name(&format!("CSDECODE_{side}"))).unwrap_or(0) as u8;
        let mode = |side: &str| match group.choice(database, &name(&format!("DP16KD.WRITEMODE_{side}"))) {
            Some("WRITETHROUGH") => WriteMode::WriteThrough,
            Some("READBEFOREWRITE") => WriteMode::ReadBeforeWrite,
            _ => WriteMode::Normal,
        };
        let sides = if is_wide {
            let write = Side { width: 36, only_writes: true, select: select("A"), ..Side::default() };
            let width = number("PDPW16KD.DATA_WIDTH_R").unwrap_or(36);
            [write, Side { width, only_reads: true, select: select("B"), ..Side::default() }]
        } else {
            ["A", "B"].map(|side| Side {
                width: number(&format!("DP16KD.DATA_WIDTH_{side}")).unwrap_or(18),
                mode: mode(side),
                select: select(side),
                ..Side::default()
            })
        };
        let is_async = is("RESETMODE", "ASYNC");
        let reset = ["A", "B"].map(|side| self.wire(row, column, &format!("JRST{side}_EBR")));
        if is_async && reset.iter().any(|reset| *reset > HIGH) {
            self.trouble(
                Kind::Library,
                "block RAM",
                "the design resets block RAM without a clock; it is simulated with the clock",
            );
        }
        let registered = ["A", "B"].map(|side| is(&format!("REGMODE_{side}"), "OUTREG"));
        let wires: Vec<Wires> = ["A", "B"]
            .iter()
            .map(|side| {
                let mut pin = |pin: &str, inverts: bool| {
                    let signal = self.wire(row, column, &format!("J{pin}_EBR"));
                    let is_inverted = inverts && is(&format!("{pin}MUX"), "INV");
                    self.inverted_if(is_inverted, signal)
                };
                let bus = |pin: &mut dyn FnMut(&str, bool) -> Signal, name: &str, count: usize| {
                    (0..count).map(|i| pin(&format!("{name}{side}{i}"), false)).collect::<Vec<Signal>>()
                };
                Wires {
                    address: bus(&mut pin, "AD", 14),
                    enable: pin(&format!("CE{side}"), true),
                    write: pin(&format!("WE{side}"), true),
                    select: bus(&mut pin, "CS", 3),
                    reset: pin(&format!("RST{side}"), true),
                    output_enable: pin(&format!("OCE{side}"), true),
                    data: bus(&mut pin, "DI", 18),
                    clock: (pin(&format!("CLK{side}"), false), is(&format!("CLK{side}MUX"), "INV")),
                }
            })
            .collect();

        let mut ports = Vec::new();
        let mut of_port = Vec::new();
        for writes in [false, true] {
            for (index, (side, wires)) in sides.iter().zip(&wires).enumerate() {
                if writes && (side.only_reads || !side.only_writes && wires.write == LOW) || !writes && side.only_writes {
                    continue;
                }
                if wires.enable == LOW && wires.reset == LOW || wires.clock.0 <= HIGH {
                    continue;
                }
                let mut inputs = wires.address.clone();
                inputs.extend([wires.enable, wires.write]);
                inputs.extend(&wires.select);
                inputs.push(if writes { LOW } else { wires.reset });
                if writes || side.mode == WriteMode::WriteThrough {
                    inputs.extend(&wires.data);
                }
                of_port.push(*side);
                let outputs = if writes { Vec::new() } else { self.ebr_outputs(row, column, index, side.width == 36) };
                let outputs =
                    if registered[index] && !writes { self.output_registers(outputs, wires, is_async) } else { outputs };
                // a reset counts without the enable
                let enables = if writes || wires.reset == LOW { 14..15 } else { 0..0 };
                let role = if writes { Role::Write } else { Role::Read };
                ports.push(Port { role, clock: Some(wires.clock), inputs, enables, outputs });
            }
        }
        if is_wide {
            // the upper half of the data comes in at the other side
            for port in ports.iter_mut().filter(|port| port.role == Role::Write) {
                port.inputs.extend(&wires[1].data);
            }
        }
        debug_assert!(ports.iter().all(|port| port.inputs.len() <= EBR_INPUTS));

        let wid = group.word(database, &name("WID")).unwrap_or(0);
        let mut rows = [0; 512];
        // the number is there with its bits in the wrong order (nextpnr, `write_bram`)
        let wid = (0..9).fold(0, |number, bit| number | (wid >> bit & 1) << (8 - bit)) as u16;
        if let Some((_, words)) = self.image.ebr.iter().find(|ebr| ebr.0 == wid) {
            for (row, words) in rows.iter_mut().zip(words.chunks(4)) {
                *row = words.iter().enumerate().fold(0, |row, (i, word)| row | u64::from(*word) << (9 * i));
            }
        }
        let model = Cell::Ebr(Box::new(Ebr { rows, sides: of_port }));
        self.circuit.logic.blocks.push(Block { model, ports });
    }

    /// The outputs of a side. A port of 36 bits has its lower half on the pins of side A (`brams_map_16kd.v` of Yosys, which
    /// works on real chips).
    fn ebr_outputs(&mut self, row: u8, column: u8, index: usize, is_wide: bool) -> Vec<Signal> {
        let mut half = |side: &str| (0..18).map(|i| self.output(row, column, &format!("JDO{side}{i}_EBR"))).collect::<Vec<_>>();
        if is_wide {
            let mut all = half("A");
            all.extend(half("B"));
            all
        } else {
            half(["A", "B"][index])
        }
    }
    /// Flip-flops behind the memory; returns the wires between.
    fn output_registers(&mut self, outputs: Vec<Signal>, wires: &Wires, is_async: bool) -> Vec<Signal> {
        let register = |q: Signal| {
            let d = self.circuit.logic.new_signal();
            let (enable, reset) = (wires.output_enable, wires.reset);
            self.flop(Flop { d, q, clock: wires.clock, enable, reset, set: false, is_async, is_global: false });
            d
        };
        outputs.into_iter().map(register).collect()
    }
}
