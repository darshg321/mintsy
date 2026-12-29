//! From configuration bits to cells and the nets between them.
//!
//! Every closed switch says which net drives which. Following these chains from a cell's input leads to the output of
//! another cell. Meaning and position of the bits are those of the chip database and of `icebox_vlog.py` and
//! `nextpnr/ice40/bitstream.cc` (all ISC licence); behaviour of the cells follows the Lattice data sheets.
use crate::bitstream::Bitstream;
use crate::chipdb::{Cell, Class, Device, Pio};
use crate::cram::{self, Rows, is_set};
use board::Kind;

pub type Net = u32;
const NONE: u32 = u32::MAX;

/// What arrives at an input of a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sig {
    Low,
    High,
    Net(Net),
}

/// Something about the design that the user should know.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trouble {
    pub kind: Kind,
    pub message: String,
    /// What it is about, in a word: findings of the same kind about the same things count as one.
    pub about: &'static str,
}

/// A logic cell: lookup table, carry and flip-flop.
#[derive(Debug, Clone)]
pub struct LogicCell {
    /// Tile, and which of its eight cells.
    pub place: [u8; 3],
    pub inputs: [Sig; 4],
    pub table: u16,
    /// Output of the table before the flip-flop, for the cascade into the next cell. The eighth cell has no such wire.
    pub table_out: Option<Net>,
    pub out: Net,
    /// Carry in and out, if the carry is on.
    pub carry: Option<(Sig, Net)>,
    pub ff: Option<FlipFlop>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FlipFlop {
    pub clock: Sig,
    pub falling: bool,
    pub enable: Sig,
    pub reset: Sig,
    /// Reset goes to 1.
    pub set: bool,
    /// Reset does not wait for the clock.
    pub is_async: bool,
}

/// An IO block and its pad.
#[derive(Debug, Clone)]
pub struct Pad {
    pub pio: Pio,
    /// `PIN_TYPE` of `SB_IO`.
    pub kind: u8,
    pub falling: bool,
    pub outputs: [Sig; 2],
    pub output_enable: Sig,
    pub clock_enable: Sig,
    pub input_clock: Sig,
    pub output_clock: Sig,
    pub latch: Sig,
    /// `D_IN_0` and `D_IN_1`; a net that nobody reads is `None`.
    pub inputs: [Option<Net>; 2],
    /// The global net that the pad drives directly.
    pub global: Option<Net>,
    pub input_on: bool,
    /// Ohms of the pull-up.
    pub pull_up: Option<f64>,
    /// Compares its pad with that of the other block of the tile.
    pub differential: bool,
    /// It is the reference input of a PLL.
    pub feeds_pll: bool,
}

#[derive(Debug, Clone)]
pub struct Ram {
    pub x: u8,
    pub y: u8,
    /// 0 to 3 for 16, 8, 4 and 2 bits.
    pub read_mode: u8,
    pub write_mode: u8,
    pub read_falling: bool,
    pub write_falling: bool,
    pub read_address: [Sig; 11],
    pub write_address: [Sig; 11],
    pub mask: [Sig; 16],
    pub write_data: [Sig; 16],
    pub read_data: [Net; 16],
    /// Enable, clock enable, clock.
    pub read: [Sig; 3],
    pub write: [Sig; 3],
    pub words: Box<[u16; 256]>,
}

/// PLL, multiplier, oscillator and so on, with everything looked up.
#[derive(Debug, Clone)]
pub struct Special {
    pub kind: &'static str,
    pub x: u8,
    pub y: u8,
    /// Inputs by name; those that lead nowhere are missing.
    pub inputs: Vec<(&'static str, Sig)>,
    /// Outputs that somebody reads.
    pub outputs: Vec<(&'static str, Net)>,
    /// Configuration bits that are set.
    pub bits: Vec<&'static str>,
}

impl Special {
    pub fn input(&self, name: &str) -> Sig {
        self.inputs.iter().find(|i| i.0 == name).map_or(Sig::Low, |i| i.1)
    }
    /// For inputs that are active when nothing is connected.
    pub fn input_or(&self, name: &str, open: Sig) -> Sig {
        self.inputs.iter().find(|i| i.0 == name).map_or(open, |i| i.1)
    }
    pub fn output(&self, name: &str) -> Option<Net> {
        self.outputs.iter().find(|o| o.0 == name).map(|o| o.1)
    }
    pub fn is_set(&self, name: &str) -> bool {
        self.bits.contains(&name)
    }
    /// The number in the bits `name_0`, `name_1` and so on.
    pub fn number(&self, name: &str) -> u32 {
        let digit = |bit: &&str| bit.strip_prefix(name)?.strip_prefix('_')?.parse::<u32>().ok();
        self.bits.iter().filter_map(digit).filter(|d| *d < 32).fold(0, |value, digit| value | 1 << digit)
    }
}

#[derive(Debug, Clone)]
pub struct Netlist {
    pub device: &'static Device,
    pub logic: Vec<LogicCell>,
    pub pads: Vec<Pad>,
    pub rams: Vec<Ram>,
    pub specials: Vec<Special>,
    pub troubles: Vec<Trouble>,
}

struct Router<'a> {
    device: &'static Device,
    image: &'a Bitstream,
    rows: Vec<Rows>,
    /// The net that drives each net through a closed switch.
    driver: Vec<u32>,
    /// Somebody reads it through a closed switch or as a global net.
    read: Vec<bool>,
    troubles: Vec<Trouble>,
}

/// The order of the table's bits among the 20 bits of a logic cell (`get_lutff_lut_bits` in `icebox.py`), and the bits
/// that switch on carry, flip-flop, set instead of reset, and asynchronous reset.
const TABLE_BITS: [usize; 16] = [4, 14, 15, 5, 6, 16, 17, 7, 3, 13, 12, 2, 1, 11, 10, 0];
const CARRY_ON: usize = 8;
const FF_ON: usize = 9;
const SET: usize = 18;
const ASYNC: usize = 19;
const TABLE_IN: [[&str; 4]; 8] = [
    ["lutff_0/in_0", "lutff_0/in_1", "lutff_0/in_2", "lutff_0/in_3"],
    ["lutff_1/in_0", "lutff_1/in_1", "lutff_1/in_2", "lutff_1/in_3"],
    ["lutff_2/in_0", "lutff_2/in_1", "lutff_2/in_2", "lutff_2/in_3"],
    ["lutff_3/in_0", "lutff_3/in_1", "lutff_3/in_2", "lutff_3/in_3"],
    ["lutff_4/in_0", "lutff_4/in_1", "lutff_4/in_2", "lutff_4/in_3"],
    ["lutff_5/in_0", "lutff_5/in_1", "lutff_5/in_2", "lutff_5/in_3"],
    ["lutff_6/in_0", "lutff_6/in_1", "lutff_6/in_2", "lutff_6/in_3"],
    ["lutff_7/in_0", "lutff_7/in_1", "lutff_7/in_2", "lutff_7/in_3"],
];
const CELL_OUT: [[&str; 3]; 8] = [
    ["lutff_0/out", "lutff_0/lout", "lutff_0/cout"],
    ["lutff_1/out", "lutff_1/lout", "lutff_1/cout"],
    ["lutff_2/out", "lutff_2/lout", "lutff_2/cout"],
    ["lutff_3/out", "lutff_3/lout", "lutff_3/cout"],
    ["lutff_4/out", "lutff_4/lout", "lutff_4/cout"],
    ["lutff_5/out", "lutff_5/lout", "lutff_5/cout"],
    ["lutff_6/out", "lutff_6/lout", "lutff_6/cout"],
    ["lutff_7/out", "lutff_7/lout", "lutff_7/cout"],
];
/// The oscillators and the global nets they drive instead of the pad (FPGA-DS-02008, "Global Routing Resources"; the text
/// there has the two mixed up, the chip database and the tools have not).
const OSCILLATORS: [(&str, u8); 2] = [("HFOSC", 4), ("LFOSC", 5)];
const BUFFER_BITS: [&str; 8] = [
    "ColBufCtrl.glb_netwk_0",
    "ColBufCtrl.glb_netwk_1",
    "ColBufCtrl.glb_netwk_2",
    "ColBufCtrl.glb_netwk_3",
    "ColBufCtrl.glb_netwk_4",
    "ColBufCtrl.glb_netwk_5",
    "ColBufCtrl.glb_netwk_6",
    "ColBufCtrl.glb_netwk_7",
];
const CELLS: [&str; 8] = ["LC_0", "LC_1", "LC_2", "LC_3", "LC_4", "LC_5", "LC_6", "LC_7"];

impl Router<'_> {
    fn rows(&self, x: u8, y: u8) -> &Rows {
        &self.rows[usize::from(y) * usize::from(self.device.width) + usize::from(x)]
    }
    fn function(&self, x: u8, y: u8, name: &str) -> bool {
        let bits = self.device.kind(x, y).and_then(|k| k.function(name));
        bits.is_some_and(|f| f.bits.iter().all(|b| is_set(self.rows(x, y), *b)))
    }
    fn trouble(&mut self, kind: Kind, about: &'static str, message: String) {
        self.troubles.push(Trouble { kind, message, about });
    }

    fn close_switches(&mut self) {
        let device = self.device;
        let mut unknown = 0;
        let mut buffers_off = 0;
        for (x, y) in device.coordinates() {
            let rows = *self.rows(x, y);
            let Some(kind) = device.kind(x, y) else { continue };
            if rows.iter().all(|r| *r == 0) {
                continue;
            }
            let nets = device.tile_nets(x, y);
            for switch in &kind.switches {
                let pattern = switch.bits.iter().fold(0_u8, |p, bit| p << 1 | u8::from(is_set(&rows, *bit)));
                let Some((_, src)) = switch.options.iter().find(|o| o.0 == pattern) else {
                    unknown += u32::from(pattern != 0);
                    continue;
                };
                let global = kind.wires[usize::from(*src)].strip_prefix("glb_netwk_");
                if global.is_some_and(|global| !self.column_buffer_on(x, y, global)) {
                    buffers_off += 1;
                    continue;
                }
                self.connect(nets[usize::from(*src)], nets[usize::from(switch.dst)]);
            }
        }
        // `icepack` leaves the multiplexers of unused inputs open, so these are rare
        if unknown > 0 {
            self.trouble(Kind::Program, "routing", format!("{unknown} routing switches are set in a way that means nothing"));
        }
        if buffers_off > 0 {
            let message = format!("{buffers_off} clock or reset inputs hang on a column buffer that is switched off");
            self.trouble(Kind::Program, "column buffer", message);
        }
    }

    fn connect(&mut self, src: Net, dst: Net) {
        self.read[src as usize] = true;
        let driver = &mut self.driver[dst as usize];
        if *driver != NONE && *driver != src {
            self.trouble(
                Kind::Program,
                "short circuit",
                format!("two routing switches drive the same wire (net {dst} of the chip)"),
            );
        } else {
            *driver = src;
        }
    }

    /// Dies without column buffers have no entry for the tile.
    fn column_buffer_on(&self, x: u8, y: u8, global: &str) -> bool {
        let Some([bx, by, ..]) = self.device.colbuf.iter().find(|c| c[2] == x && c[3] == y) else { return true };
        global.parse::<usize>().ok().and_then(|g| BUFFER_BITS.get(g)).is_none_or(|name| self.function(*bx, *by, name))
    }

    /// The net where the chain of switches in front of this one starts.
    fn root(&self, mut net: Net) -> Net {
        // a loop of switches without a cell in it drives nothing
        for _ in 0..1000 {
            match self.driver[net as usize] {
                NONE => return net,
                driver => net = driver,
            }
        }
        net
    }
    fn net(&self, x: u8, y: u8, wire: &str) -> Option<Net> {
        self.device.net(x, y, wire)
    }
    fn is_routed(&self, x: u8, y: u8, wire: &str) -> bool {
        self.net(x, y, wire).is_some_and(|n| self.driver[n as usize] != NONE)
    }
    /// What an input of a cell gets; `open` when no switch leads to it.
    fn input(&self, x: u8, y: u8, wire: &str, open: Sig) -> Sig {
        match self.net(x, y, wire) {
            Some(net) if self.driver[net as usize] != NONE => Sig::Net(self.root(net)),
            _ => open,
        }
    }
    fn output(&self, x: u8, y: u8, wire: &str) -> Option<Net> {
        self.net(x, y, wire).filter(|n| self.read[*n as usize])
    }

    fn logic_tile(&self, x: u8, y: u8, cells: &mut Vec<LogicCell>) {
        let Some(kind) = self.device.kind(x, y) else { return };
        let rows = self.rows(x, y);
        let falling = self.function(x, y, "NegClk");
        let clock = self.input(x, y, "lutff_global/clk", Sig::Low);
        let enable = self.input(x, y, "lutff_global/cen", Sig::High);
        let reset = self.input(x, y, "lutff_global/s_r", Sig::Low);
        // the carry goes from cell to cell without a switch, and into the first one from below or as a constant
        let first = if self.function(x, y, "CarryInSet") { Sig::High } else { Sig::Low };
        let mut carry_in = self.input(x, y, "carry_in_mux", first);
        for z in 0..8 {
            let Some(function) = kind.function(CELLS[z]) else { continue };
            let bit = |i: usize| is_set(rows, function.bits[i]);
            let [out, table_out, carry_out] = CELL_OUT[z].map(|name| self.net(x, y, name));
            let table = TABLE_BITS.iter().enumerate().fold(0, |t, (i, b)| t | u16::from(bit(*b)) << i);
            let carry = bit(CARRY_ON).then(|| carry_out.map(|out| (carry_in, out))).flatten();
            carry_in = carry.map_or(Sig::Low, |(_, out)| Sig::Net(out));
            let ff = bit(FF_ON).then(|| FlipFlop { clock, falling, enable, reset, set: bit(SET), is_async: bit(ASYNC) });
            let (Some(out), true) = (out, table != 0 || carry.is_some() || ff.is_some()) else { continue };
            // the way of the carry into the table is a switch from the wire of the first carry
            let inputs = TABLE_IN[z].map(|name| match self.input(x, y, name, Sig::Low) {
                Sig::Net(net) if self.net(x, y, "carry_in_mux") == Some(net) => first,
                other => other,
            });
            cells.push(LogicCell { place: [x, y, z as u8], inputs, table, table_out, out, carry, ff });
        }
    }

    fn global_net(&self, global: u8) -> Option<Net> {
        let [x, y, _] = self.device.gbufin.first().copied()?;
        self.net(x, y, &format!("glb_netwk_{global}"))
    }
    /// The global net that the pad of this block drives past the fabric.
    fn pad_global(&self, pio: Pio) -> Option<Net> {
        let (_, global) = self.device.gbufpin.iter().find(|g| g.0 == pio)?;
        let name = format!("padin_glb_netwk.{global}");
        let bit = self.device.extra_bits.iter().find(|b| b.name == name)?;
        cram::extra(self.image, bit.bank, bit.x, bit.y).then(|| self.global_net(*global)).flatten()
    }
    /// Is this global net connected to its pad, or what takes the place of the pad, instead of the fabric?
    fn global_from_edge(&self, global: u8) -> bool {
        self.device.gbufpin.iter().any(|(pio, g)| *g == global && self.pad_global(*pio).is_some())
    }
    /// The global nets come from the fabric unless a configuration bit chooses the pad.
    fn drive_globals(&mut self) {
        for [x, y, global] in self.device.gbufin.clone() {
            let (Some(net), Some(fabric)) = (self.global_net(global), self.net(x, y, "fabout")) else { continue };
            if !self.global_from_edge(global) && self.is_routed(x, y, "fabout") {
                self.connect(fabric, net);
            }
        }
    }

    fn pad(&self, x: u8, y: u8, z: u8) -> Pad {
        let pio = Pio { x, y, z };
        let wire = |name: &str| format!("io_{z}/{name}");
        let kind = (0..6).fold(0, |k, i| k | u8::from(self.function(x, y, &format!("IOB_{z}.PINTYPE_{i}"))) << i);
        // the input enable and the pull-ups may be in the neighbouring block
        let control = self.device.ieren.iter().find(|i| i.0 == pio).map(|i| i.1);
        let control_bit = |name: &str| control.is_some_and(|c| self.function(c.x, c.y, name));
        let index = control.map_or(0, |c| usize::from(c.z & 1));
        let input_bit = control_bit(["IoCtrl.IE_0", "IoCtrl.IE_1"][index]);
        Pad {
            pio,
            kind,
            falling: self.function(x, y, "NegClk"),
            outputs: ["D_OUT_0", "D_OUT_1"].map(|name| self.input(x, y, &wire(name), Sig::Low)),
            output_enable: self.input(x, y, &wire("OUT_ENB"), Sig::High),
            clock_enable: self.input(x, y, "io_global/cen", Sig::High),
            input_clock: self.input(x, y, "io_global/inclk", Sig::Low),
            output_clock: self.input(x, y, "io_global/outclk", Sig::Low),
            latch: self.input(x, y, "io_global/latch", Sig::Low),
            inputs: ["D_IN_0", "D_IN_1"].map(|name| self.output(x, y, &wire(name))),
            global: self.pad_global(pio),
            // the 1k die has the bit the other way round (`nextpnr/ice40/bitstream.cc`)
            input_on: control.is_none() || input_bit != (self.device.name == "1k"),
            pull_up: control.and_then(|_| self.pull_up(index, &control_bit)),
            differential: self.function(x, y, "IoCtrl.LVDS"),
            feeds_pll: false,
        }
    }

    /// The pull-up of pad `index` of a control block. Typical current of the weak one is about 33 uA at 3.3 V
    /// (between the 11 and 128 uA of FPGA-DS-02008 table 4.5), hence its name, 100K. Only the `UltraPlus` has others.
    fn pull_up(&self, index: usize, bit: &dyn Fn(&str) -> bool) -> Option<f64> {
        if bit(["IoCtrl.REN_0", "IoCtrl.REN_1"][index]) {
            return None;
        }
        if self.device.name != "5k" {
            return Some(100e3);
        }
        let names = [
            ["IoCtrl.cf_bit_36", "IoCtrl.cf_bit_37", "IoCtrl.cf_bit_38"],
            ["IoCtrl.cf_bit_32", "IoCtrl.cf_bit_33", "IoCtrl.cf_bit_34"],
        ];
        let weak_off = bit(["IoCtrl.cf_bit_39", "IoCtrl.cf_bit_35"][index]);
        let strong = names[index].iter().zip([3.3e3, 6.8e3, 10e3]).find(|(name, _)| bit(name)).map(|s| s.1);
        strong.or((!weak_off).then_some(100e3))
    }

    /// The RAM of the tiles y and y + 1.
    fn ram(&mut self, x: u8, y: u8) -> Option<Ram> {
        // 1 switches the RAM off on the small dies and on on the others
        if self.function(x, y, "RamConfig.PowerUp") != matches!(self.device.name, "8k" | "5k" | "u4k") {
            return None;
        }
        if (4..8).any(|i| self.function(x, y + 1, &format!("RamCascade.CBIT_{i}"))) {
            let message = format!("the block RAM at {x},{y} takes its address from its neighbour, which is not simulated");
            self.trouble(Kind::Library, "block RAM", message);
        }
        // which half has which wire differs between the dies
        let half = |wire: &str| if self.net(x, y, wire).is_some() { y } else { y + 1 };
        let input = |wire: &str, open| self.input(x, half(wire), wire, open);
        let bus = |name: &str, i: usize| input(&format!("ram/{name}_{i}"), Sig::Low);
        let config = |i: u8| u8::from(self.function(x, y + 1, &format!("RamConfig.CBIT_{i}")));
        Some(Ram {
            x,
            y,
            write_mode: config(0) | config(1) << 1,
            read_mode: config(2) | config(3) << 1,
            read_falling: self.function(x, half("ram/RCLK"), "NegClk"),
            write_falling: self.function(x, half("ram/WCLK"), "NegClk"),
            read_address: std::array::from_fn(|i| bus("RADDR", i)),
            write_address: std::array::from_fn(|i| bus("WADDR", i)),
            mask: std::array::from_fn(|i| bus("MASK", i)),
            write_data: std::array::from_fn(|i| bus("WDATA", i)),
            read_data: std::array::from_fn(|i| {
                let wire = format!("ram/RDATA_{i}");
                self.net(x, half(&wire), &wire).unwrap_or(NONE)
            }),
            read: [input("ram/RE", Sig::Low), input("ram/RCLKE", Sig::High), input("ram/RCLK", Sig::Low)],
            write: [input("ram/WE", Sig::Low), input("ram/WCLKE", Sig::High), input("ram/WCLK", Sig::Low)],
            words: cram::ram_words(self.image, self.device, x, y),
        })
    }

    /// `None` when the design does not use it.
    fn special(&self, cell: &'static Cell) -> Option<Special> {
        let mut special =
            Special { kind: cell.kind, x: cell.x, y: cell.y, inputs: Vec::new(), outputs: Vec::new(), bits: Vec::new() };
        for port in &cell.ports {
            if self.net(port.x, port.y, port.at).is_some() {
                // the rule of `is_ec_output` in `nextpnr/ice40/chipdb.py`
                let is_output = ["O_", "slf_op_", "neigh_op_", "glb_netwk_"].iter().any(|p| port.at.contains(p));
                if is_output {
                    special.outputs.extend(self.output(port.x, port.y, port.at).map(|net| (port.name, net)));
                } else if self.is_routed(port.x, port.y, port.at) {
                    special.inputs.push((port.name, self.input(port.x, port.y, port.at, Sig::Low)));
                }
            } else if ["IpConfig.", "PLL."].iter().any(|p| self.function(port.x, port.y, &format!("{p}{}", port.at))) {
                special.bits.push(port.name);
            }
        }
        if cell.kind == "PLL" {
            self.pll_outputs(cell, &mut special);
        }
        if let Some((_, global)) = OSCILLATORS.iter().find(|o| o.0 == cell.kind)
            && !self.global_from_edge(*global)
        {
            // the fabric drives this global net; the oscillator may still be read past it
            special.outputs.retain(|o| !matches!(o.0, "CLKHF" | "CLKLF"));
        }
        let used = match cell.kind {
            "PLL" => special.number("PLLTYPE") != 0,
            // their global nets are read whoever drives them
            "HFOSC" | "LFOSC" => special.inputs.iter().any(|i| i.0.ends_with("PU")),
            // their bits are set by default or shared
            _ => !special.inputs.is_empty() || !special.outputs.is_empty(),
        };
        used.then_some(special)
    }

    /// The outputs of a PLL take the place of the pads next to it: `D_IN_0` and the way to a global net.
    fn pll_outputs(&self, cell: &'static Cell, special: &mut Special) {
        for (port, names) in [("PLLOUT_A", ["CORE_A", "GLOBAL_A"]), ("PLLOUT_B", ["CORE_B", "GLOBAL_B"])] {
            let Some((pio, _)) = cell.port(port).and_then(pio_of) else { continue };
            special.outputs.extend(self.output(pio.x, pio.y, &format!("io_{}/D_IN_0", pio.z)).map(|net| (names[0], net)));
            special.outputs.extend(self.pad_global(pio).map(|net| (names[1], net)));
        }
    }
}

/// Some ports of special cells are pads: the last field is the number of the block.
fn pio_of(port: &crate::chipdb::Port) -> Option<(Pio, &'static str)> {
    Some((Pio { x: port.x, y: port.y, z: port.at.parse().ok()? }, port.name))
}

impl Netlist {
    pub fn extract(image: &Bitstream, device: &'static Device) -> Self {
        let nets = device.net_count as usize;
        let places = (0..device.height).flat_map(|y| (0..device.width).map(move |x| (x, y)));
        let rows = places.map(|(x, y)| cram::tile(image, device, x, y)).collect();
        let mut router = Router { device, image, rows, driver: vec![NONE; nets], read: vec![false; nets], troubles: Vec::new() };
        router.close_switches();
        router.drive_globals();

        let specials: Vec<Special> = device.cells.iter().filter_map(|c| router.special(c)).collect();
        let (mut logic, mut pads, mut rams) = (Vec::new(), Vec::new(), Vec::new());
        for (x, y) in device.coordinates() {
            match device.kind(x, y).map(|k| k.class) {
                Some(Class::Logic) => router.logic_tile(x, y, &mut logic),
                Some(Class::Io) => pads.extend([0, 1].map(|z| router.pad(x, y, z))),
                Some(Class::RamB) => rams.extend(router.ram(x, y)),
                _ => {}
            }
        }
        for (index, _) in specials.iter().enumerate().filter(|(_, s)| s.kind == "PLL") {
            give_pads_to_pll(device, &specials[index], &mut pads);
        }
        for clock in specials.iter().filter(|s| OSCILLATORS.iter().any(|o| o.0 == s.kind)) {
            let nets = clock.outputs.iter().map(|o| o.1);
            nets.for_each(|net| pads.iter_mut().filter(|p| p.global == Some(net)).for_each(|p| p.global = None));
        }
        Self { device, logic, pads, rams, specials, troubles: router.troubles }
    }

    pub fn pad(&self, pio: Pio) -> Option<&Pad> {
        self.pads.iter().find(|p| p.pio == pio)
    }
}

/// The pad of a PLL output no longer reaches the fabric. Port B exists only in the types with two outputs.
fn give_pads_to_pll(device: &'static Device, pll: &Special, pads: &mut [Pad]) {
    let Some(cell) = device.cells.iter().find(|c| c.kind == "PLL" && (c.x, c.y) == (pll.x, pll.y)) else { return };
    let two = !matches!(pll.number("PLLTYPE"), 2 | 3);
    for name in if two { &["PLLOUT_A", "PLLOUT_B"][..] } else { &["PLLOUT_A"] } {
        let Some((pio, _)) = cell.port(name).and_then(pio_of) else { continue };
        if let Some(pad) = pads.iter_mut().find(|p| p.pio == pio) {
            pad.inputs[0] = None;
            pad.global = None;
            // the types with an even number take their reference from the pad of output A
            pad.feeds_pll = *name == "PLLOUT_A" && pll.number("PLLTYPE") & 1 == 0;
        }
    }
}
