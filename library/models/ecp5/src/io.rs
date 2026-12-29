//! IO pads with the registers and double data rate cells beside them.
//!
//! Where the settings of a pad are follows `get_pio_tile` and `get_pic_tile` in `ecp5/bitstream.cc` of nextpnr. The cells are
//! those of Lattice FPGA-TN-02035 ("ECP5 and ECP5-5G High-Speed I/O Interface").
use crate::circuit::{Builder, Flop, IoOut};
use crate::cram::Group;
use crate::database::Pio;
use board::Kind;
use fpga::circuit::{HIGH, LOW, Signal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pull {
    None,
    Up,
    Down,
}

/// A pad as the board sees it.
#[derive(Debug, Clone)]
pub struct PadPort {
    pub pio: Pio,
    /// Carries what the board puts on the pad; `LOW` when nobody listens.
    pub input: Signal,
    pub output: Signal,
    pub enable: Signal,
    /// LVCMOS33 and the like for an output, else empty: what an input is made for says nothing here.
    pub standard: &'static str,
    pub pull: Pull,
    pub open_drain: bool,
    /// Milliamperes, if set.
    pub drive: Option<u8>,
    /// The second pad of a pair: it only shows the opposite of the first.
    pub is_complement: bool,
}

impl<'a> Builder<'a> {
    /// The tiles with the settings of a pad, and those with the settings of its registers.
    fn pad_tiles(&self, pio: Pio) -> [Group<'a>; 2] {
        let (last_row, last_column) = (self.device.rows - 1, self.device.columns - 1);
        let second = pio.letter % 2;
        let place = |down: u8, right: u8| self.group(pio.row + down, pio.column + right, 1);
        if pio.row == 0 {
            [place(0, second), place(1, second)]
        } else if pio.row == last_row {
            [place(0, second), place(0, second)]
        } else {
            debug_assert!(pio.column == 0 || pio.column == last_column);
            [place(1, 0), place(if pio.letter < 2 { 0 } else { 2 }, 0)]
        }
    }
    /// The pads on the left and right have the larger IO cells.
    fn io_kind(&self, pio: Pio) -> &'static str {
        if pio.row == 0 || pio.row == self.device.rows - 1 { "SIOLOGIC" } else { "IOLOGIC" }
    }

    pub(crate) fn pads(&mut self) {
        let device = self.device;
        for pad in &device.pads {
            self.pad(pad.pio);
        }
    }
    fn pad(&mut self, pio: Pio) {
        let letter = char::from(b'A' + pio.letter);
        let database = self.database;
        let [pad, cell] = self.pad_tiles(pio);
        let setting = |name: &str| pad.choice(database, &format!("PIO{letter}.{name}")).unwrap_or_default();
        // The tile with the registers has bits that switch the output on, alone or as a pair. Those of the pad itself share
        // bits with its other settings. Several standards have the same bits; the common ones say more.
        let apart = ["PULLMODE", "HYSTERESIS", "SLEWRATE", "DRIVE", "CLAMP", "OPENDRAIN"];
        let bases =
            cell.choices(database, &format!("PIO{letter}.BASE_TYPE"), &apart.map(|setting| format!("PIO{letter}.{setting}")));
        // an option without bits fits every pad
        let is_output = !bases.contains(&"NONE") && bases.iter().any(|base| !base.starts_with("INPUT_"));
        let standard = bases
            .iter()
            .filter_map(|base| base.split_once('_'))
            .map(|(_, standard)| standard)
            .min_by_key(|standard| (!standard.starts_with("LVCMOS33"), !standard.starts_with("LVCMOS")))
            .filter(|_| is_output)
            .unwrap_or("");
        let port = PadPort {
            pio,
            input: LOW,
            output: LOW,
            enable: LOW,
            standard,
            pull: match setting("PULLMODE") {
                "UP" => Pull::Up,
                "NONE" => Pull::None,
                _ => Pull::Down,
            },
            open_drain: setting("OPENDRAIN") == "ON",
            drive: setting("DRIVE").parse().ok(),
            is_complement: false,
        };
        let from_cell = |name: &str| cell.choice(database, &format!("PIO{letter}.{name}"));
        let registered = ["DATAMUX_ODDR", "DATAMUX_OREG", "DATAMUX_MDDR"].map(|name| from_cell(name) == Some("IOLDO"));
        let tristate = from_cell("TRIMUX_TSREG") == Some("IOLTO");
        if !is_output {
            self.circuit.pads.push(port);
            return;
        }
        let wire = |builder: &mut Self, name: &str| builder.wire(pio.row, pio.column, &format!("{name}{letter}_PIO"));
        let output = if registered.contains(&true) { self.io_output(pio) } else { wire(self, "PADDO") };
        let off = if tristate { self.io_tristate(pio) } else { wire(self, "PADDT") };
        let enable = self.not(off);
        if is_pair(standard) {
            let partner = Pio { letter: pio.letter ^ 1, ..pio };
            let output = self.not(output);
            let other = PadPort { pio: partner, output, enable, is_complement: true, ..port.clone() };
            self.circuit.pads.retain(|pad| pad.pio != partner);
            self.circuit.pads.push(other);
        }
        // the first of a pair at the top has its settings for both
        self.circuit.pads.retain(|pad| pad.pio != pio || pad.is_complement);
        if !self.circuit.pads.iter().any(|pad| pad.pio == pio) {
            self.circuit.pads.push(PadPort { output, enable, ..port });
        }
    }
    /// The design listens to a pad.
    pub(crate) fn pad_input(&mut self, pio: Pio, out: Signal) {
        let input = self.pad_level(pio);
        self.alias(input, out);
    }
    fn pad_level(&mut self, pio: Pio) -> Signal {
        let logic = &mut self.circuit.logic;
        let Some(pad) = self.circuit.pads.iter_mut().find(|pad| pad.pio == pio) else { return LOW };
        if pad.input == LOW {
            pad.input = logic.new_signal();
        }
        pad.input
    }

    // ---- registers -----------------------------------------------------------------------------------------
    fn io_setting(&self, pio: Pio, name: &str) -> &'static str {
        let letter = char::from(b'A' + pio.letter);
        let database = crate::database::database();
        let [_, cell] = self.pad_tiles(pio);
        cell.choice(database, &format!("IOLOGIC{letter}.{name}")).unwrap_or_default()
    }
    fn io_wire(&mut self, pio: Pio, name: &str) -> Signal {
        let letter = char::from(b'A' + pio.letter);
        let kind = self.io_kind(pio);
        self.wire(pio.row, pio.column, &format!("{name}{letter}_{kind}"))
    }
    /// A flip-flop of a pad with the clock, enable and reset of its input or output side.
    fn io_flop(&mut self, pio: Pio, side: &str, set: bool, d: Signal, falling: bool) -> Signal {
        let clock = self.io_clock(pio, side);
        let enable = if self.io_setting(pio, &format!("CE{side}MUX")) == "CEMUX" {
            let enable = self.io_wire(pio, "JCE");
            let is_inverted = self.io_setting(pio, "CEMUX") == "INV";
            self.inverted_if(is_inverted, enable)
        } else {
            HIGH
        };
        let reset = self.io_reset(pio, side);
        let is_async = self.io_setting(pio, "SRMODE") == "ASYNC";
        let is_global = self.io_setting(pio, "GSR") == "ENABLED";
        let q = self.circuit.logic.new_signal();
        let clock = (clock.0, clock.1 != falling);
        self.flop(Flop { d, q, clock, enable, reset, set, is_async, is_global });
        q
    }
    fn io_clock(&mut self, pio: Pio, side: &str) -> (Signal, bool) {
        match self.io_setting(pio, &format!("CLK{side}MUX")) {
            "CLK" => (self.io_wire(pio, "JCLK"), false),
            "INV" => (self.io_wire(pio, "JCLK"), true),
            _ => (LOW, false),
        }
    }
    fn io_reset(&mut self, pio: Pio, side: &str) -> Signal {
        if self.io_setting(pio, &format!("LSR{side}MUX")) != "LSRMUX" {
            return LOW;
        }
        let reset = self.io_wire(pio, "JLSR");
        let is_inverted = self.io_setting(pio, "LSRMUX") == "INV";
        self.inverted_if(is_inverted, reset)
    }
    /// The clock as a level, for a mux that shows one bit in each half of it.
    fn io_phase(&mut self, pio: Pio, side: &str) -> Signal {
        let (clock, falling) = self.io_clock(pio, side);
        self.inverted_if(falling, clock)
    }

    fn io_output(&mut self, pio: Pio) -> Signal {
        let mode = self.io_setting(pio, "MODE");
        let gearing = self.io_setting(pio, "ODDRXN.MODE");
        let data = |builder: &mut Self, bit: usize| builder.io_wire(pio, &format!("JTXDATA{bit}"));
        match mode {
            "IDDRX1_ODDRX1" => {
                // both bits are taken in at the rising edge; the first one shows while the clock is high
                let [first, second] = [0, 1].map(|bit| {
                    let d = data(self, bit);
                    self.io_flop(pio, "O", false, d, false)
                });
                let clock = self.io_phase(pio, "O");
                self.gate(&[second, first, clock], 0b1100_1010)
            }
            "ODDRXN" if gearing == "ODDRX2" => {
                let taken = [0, 1, 2, 3].map(|bit| {
                    let d = data(self, bit);
                    self.io_flop(pio, "O", false, d, false)
                });
                self.serialise(pio, taken)
            }
            "ODDRXN" | "MIDDRX_MODDRX" => {
                self.trouble(
                    Kind::Library,
                    "output cell",
                    "the design uses an output cell for DDR memory or 7:1 video, which is not simulated",
                );
                LOW
            }
            _ => {
                let d = data(self, 0);
                let set = self.io_setting(pio, "OUTREG.REGSET") == "SET";
                if self.io_setting(pio, "OUTREG.OUTREGMODE") == "LATCH" {
                    self.trouble(Kind::Library, "latch", "the design uses a latch at a pad, which is simulated as a flip-flop");
                }
                self.io_flop(pio, "O", set, d, false)
            }
        }
    }
    /// `ODDRX2F`: four bits per system clock, two per edge clock, which is twice as fast. A pair goes out with the edge clock at
    /// which the system clock rises, the other with the one after it.
    fn serialise(&mut self, pio: Pio, taken: [Signal; 4]) -> Signal {
        let edge_clock = self.io_wire(pio, "ECLK");
        let system = self.io_phase(pio, "O");
        // before its rising edge the system clock is low
        let mut pair = |first: Signal, second: Signal| {
            let next = self.gate(&[first, second, system], 0b1100_1010);
            self.circuit.logic.ff(next, edge_clock, false, HIGH)
        };
        let (early, late) = (pair(taken[0], taken[2]), pair(taken[1], taken[3]));
        self.gate(&[late, early, edge_clock], 0b1100_1010)
    }
    fn io_tristate(&mut self, pio: Pio) -> Signal {
        if self.io_setting(pio, "IOLTOMUX") == "TDDR" {
            self.trouble(
                Kind::Library,
                "tristate cell",
                "the design uses a tristate cell for DDR memory, which is not simulated",
            );
        }
        let d = self.io_wire(pio, "JTSDATA0");
        let set = self.io_setting(pio, "TSREG.REGSET") == "SET";
        self.io_flop(pio, "O", set, d, false)
    }

    pub(crate) fn io_input(&mut self, pio: Pio, which: IoOut, out: Signal) {
        let level = self.pad_level(pio);
        let mode = self.io_setting(pio, "MODE");
        let IoOut::Data(bit) = which else {
            let set = self.io_setting(pio, "FF.REGSET") == "SET";
            if self.io_setting(pio, "FF.INREGMODE") == "LATCH" {
                self.trouble(Kind::Library, "latch", "the design uses a latch at a pad, which is simulated as a flip-flop");
            }
            let q = self.io_flop(pio, "I", set, level, false);
            self.alias(q, out);
            return;
        };
        let gearing = self.io_setting(pio, "IDDRXN.MODE");
        let q = if mode == "IDDRX1_ODDRX1" && bit < 2 {
            // Q0 is what was there at the rising edge, Q1 at the falling edge after it; both come with the next rising edge
            let sample = self.io_flop(pio, "I", false, level, bit == 1);
            self.io_flop(pio, "I", false, sample, false)
        } else if mode == "IDDRXN" && gearing == "IDDRX2" && bit < 4 {
            let edge_clock = self.io_wire(pio, "ECLK");
            // the same as above with the edge clock, and the last two pairs of it for each system clock
            let logic = &mut self.circuit.logic;
            let sample = logic.ff(level, edge_clock, bit % 2 == 1, HIGH);
            let mut pair = logic.ff(sample, edge_clock, false, HIGH);
            if bit < 2 {
                pair = logic.ff(pair, edge_clock, false, HIGH);
            }
            self.io_flop(pio, "I", false, pair, false)
        } else {
            self.trouble(
                Kind::Library,
                "input cell",
                "the design uses an input cell for DDR memory or 7:1 video, which is not simulated",
            );
            LOW
        };
        self.alias(q, out);
    }
}

/// A standard that drives two pads against each other.
pub fn is_pair(standard: &str) -> bool {
    let standard = standard.trim_end_matches("_II").trim_end_matches("_I");
    standard.contains("LVDS") || standard.contains("LVPECL") || standard.contains("SLVS") || standard.ends_with('D')
}
