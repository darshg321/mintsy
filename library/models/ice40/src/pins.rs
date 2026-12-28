//! The pads of the die as pins on the board: which is which, what feeds them, and what each of them does right now.
use crate::chipdb::{Device, Pio};
use board::{Fabric, Level, PartId, PinId};

/// Output resistance. The data sheet promises 0.4 V at 8 mA (FPGA-DS-02008 table 4.13), which is 50 ohms; typical
/// drivers do better.
const OUTPUT_OHMS: f64 = 30.0;
/// The weak pull-up of pads and CDONE: about 33 uA at 3.3 V, see `netlist`.
pub const WEAK_OHMS: f64 = 100e3;

/// What the chip does to a pad.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pull {
    Open,
    High,
    Low,
    /// A pull-up of so many ohms.
    Up(f64),
    /// An LED driver lets so many amperes in.
    Sink(f64),
}

/// The supplies, as the roles of the library call them. The first four are those of the I/O banks.
pub const SUPPLIES: [&str; 9] = ["VCCIO_0", "VCCIO_1", "VCCIO_2", "VCCIO_3", "SPI_VCC", "VCC", "VPP_2V5", "VCCPLL0", "VCCPLL1"];
/// Where a supply is in `SUPPLIES`.
pub const BANK_2: usize = 2;
pub const SPI_VCC: usize = 4;
pub const VCC: usize = 5;
pub const VPP: usize = 6;
pub const PLL: usize = 7;

/// The pads that the configuration logic uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Port {
    Clock,
    /// `SPI_SI`: data into the chip, as master and as slave.
    Input,
    /// `SPI_SO`
    Output,
    Select,
}

pub struct Pad {
    pub pio: Pio,
    pub pin: PinId,
    /// Name of the pin on the package.
    pub name: &'static str,
    /// Its supply in `SUPPLIES`.
    bank: usize,
    /// The LED pads cannot drive high.
    open_drain: bool,
    now: Pull,
    /// What the board says, brought up to date by its events one after the other.
    pub level: Level,
    /// Resistance that let the wanted current of an LED through the last time.
    sink_ohms: f64,
}

pub struct Pins {
    pub pads: Vec<Pad>,
    /// Pad behind each pin of the part, counted from its first one.
    pad_of: Vec<Option<u32>>,
    first: u32,
    pub creset: Option<PinId>,
    pub cdone: Option<PinId>,
    feeds: Vec<(usize, PinId)>,
    volts: [f64; SUPPLIES.len()],
    ports: [Option<usize>; 4],
    /// Pins that choose the image of a cold boot.
    selectors: [Option<usize>; 2],
}

/// `SPI_SO`, `SPI_SI`, `SPI_SCK` and `SPI_SS` are two tiles next to each other at the bottom edge, and on the dies that
/// have them the `CBSEL` pins the tile before. (Pin tables of the packages, e.g. pads 63 to 71 of the TQ144.)
fn first_port(die: &str) -> u8 {
    match die {
        "384" => 5,
        "1k" => 11,
        "8k" => 30,
        _ => 23,
    }
}

/// The supply of a pad.
fn bank(device: &Device, pio: Pio) -> usize {
    let ports = first_port(device.name)..first_port(device.name) + 2;
    // FPGA-DS-02008 section 5.1: IOB_0 to IOB_9 are bank 2, the other pads at the bottom bank 1 with the SPI port
    let ultra = matches!(device.name, "5k" | "u4k" | "lm4k");
    match (pio.x, pio.y) {
        (_, 0) if ultra => {
            if pio.x < 12 {
                2
            } else {
                SPI_VCC
            }
        }
        (x, 0) if ports.contains(&x) => SPI_VCC,
        (_, 0) => 2,
        (0, _) => 3,
        (_, y) if y == device.height - 1 => 0,
        _ => 1,
    }
}

impl Pins {
    pub fn new(
        board: &mut Fabric,
        part: PartId,
        device: &'static Device,
        package: &str,
        survives: [f64; 2],
    ) -> Result<Self, String> {
        let table = device.package(package).ok_or_else(|| format!("the chip database has no package {package} of this iCE40"))?;
        let all: Vec<(PinId, String)> = board.pins(part).map(|(pin, role)| (pin, role.to_owned())).collect();
        let first = all.iter().map(|(pin, _)| pin.0).min().unwrap_or(0);
        let mut pads: Vec<Pad> = Vec::new();
        let mut pad_of = vec![None; all.len()];
        for (name, pio) in table {
            // two balls on one pad: the first is as good as the other
            let Some((pin, _)) = all.iter().find(|(_, role)| role == name) else { continue };
            let slot = &mut pad_of[(pin.0 - first) as usize];
            *slot = Some(pads.len() as u32);
            let ultra = matches!(device.name, "5k" | "u4k");
            let open_drain = ultra && pio.y == device.height - 1 && (4..=6).contains(&pio.x) && pio.z == 0;
            pads.push(Pad {
                pio: *pio,
                pin: *pin,
                name,
                bank: bank(device, *pio),
                open_drain,
                now: Pull::Open,
                level: board.level(*pin),
                sink_ohms: 200.0,
            });
        }
        let at = |x: u8, z: u8| pads.iter().position(|p| p.pio == Pio { x, y: 0, z });
        let x = first_port(device.name);
        let ports = [at(x + 1, 0), at(x, 1), at(x, 0), at(x + 1, 1)];
        let selectors = if matches!(device.name, "1k" | "8k") { [at(x - 1, 0), at(x - 1, 1)] } else { [None; 2] };
        let feeds: Vec<(usize, PinId)> = SUPPLIES
            .iter()
            .enumerate()
            .flat_map(|(index, role)| board.pins_of(part, role).into_iter().map(move |pin| (index, pin)))
            .collect();
        for (pin, role) in &all {
            let (low, high) = if matches!(role.as_str(), "VCC" | "VCCPLL0" | "VCCPLL1") {
                (-0.5, survives[0])
            } else if role.contains("GND") {
                (-0.3, 0.3)
            } else {
                (-0.5, survives[1])
            };
            board.limit_volts(*pin, low, high);
        }
        let [creset, cdone] = ["CRESET", "CDONE"].map(|role| board.pin_of(part, role));
        // what an output drives high comes from the supply of its bank
        for bank in 0..SUPPLIES.len() {
            let supply = feeds
                .iter()
                .map(|(index, pin)| (*index, *pin))
                .find(|(index, pin)| *index == bank && board.net_of(*pin).is_some());
            let done = cdone.filter(|_| bank == SPI_VCC);
            let outputs: Vec<PinId> =
                pads.iter().filter(|pad| pad.bank == bank && !pad.open_drain).map(|pad| pad.pin).chain(done).collect();
            if let Some((_, supply)) = supply {
                board.feed(&outputs, supply);
            }
        }
        Ok(Self { pads, pad_of, first, creset, cdone, feeds, volts: [0.0; SUPPLIES.len()], ports, selectors })
    }

    /// The pad behind a pin.
    pub fn pad_at(&self, pin: PinId) -> Option<usize> {
        self.pad_of.get(pin.0.checked_sub(self.first)? as usize).copied().flatten().map(|pad| pad as usize)
    }
    pub fn find(&self, pio: Pio) -> Option<usize> {
        self.pads.iter().position(|p| p.pio == pio)
    }
    pub fn port(&self, port: Port) -> Option<PinId> {
        self.ports[port as usize].map(|pad| self.pads[pad].pin)
    }
    pub fn port_level(&self, port: Port) -> Level {
        self.ports[port as usize].map_or(Level::Floating, |pad| self.pads[pad].level)
    }
    /// What an input makes of a voltage between low and high. The data sheet leaves that open, but the buffer does choose, near
    /// the middle of its limits (0.8 V and 2.0 V at 3.3 V, table 4.13). A wire that two outputs fight over ends up there. One
    /// that really floats has no voltage and stays undecided.
    pub fn decide(&self, board: &Fabric, place: usize, level: Level) -> Level {
        if level != Level::Floating {
            return level;
        }
        let pad = &self.pads[place];
        let middle = (self.volts[pad.bank] / 2.0).min(1.4);
        match board.volts(pad.pin) {
            Some(volts) if volts > middle => Level::High,
            Some(_) => Level::Low,
            None => Level::Floating,
        }
    }
    /// The present levels, whatever is still on its way as an event.
    pub fn refresh(&mut self, board: &Fabric) {
        for place in 0..self.pads.len() {
            self.pads[place].level = self.decide(board, place, board.level(self.pads[place].pin));
        }
    }
    /// The number that the `CBSEL` pins spell, `None` when this chip is not known to have them.
    pub fn cold_boot_image(&self) -> Option<u8> {
        let [low, high] = self.selectors;
        let level = |pad: usize| u8::from(self.pads[pad].level == Level::High);
        Some(level(low?) | level(high?) << 1)
    }

    // ---- supplies ------------------------------------------------------------------------------------------
    /// Volts at a supply; the lowest when it has several pins. 0 when it is not there.
    pub fn supply(&self, supply: usize) -> f64 {
        self.volts[supply]
    }
    pub fn is_supply(&self, pin: PinId) -> bool {
        self.feeds.iter().any(|(_, p)| *p == pin)
    }
    pub fn supply_pin(&self, supply: usize) -> Option<PinId> {
        self.feeds.iter().find(|(index, _)| *index == supply).map(|(_, pin)| *pin)
    }
    pub fn has_supply(&self, supply: usize) -> bool {
        self.feeds.iter().any(|(index, _)| *index == supply)
    }
    /// Measures the supplies. Pads whose bank has changed follow.
    pub fn measure(&mut self, board: &mut Fabric) {
        let mut volts = [f64::INFINITY; SUPPLIES.len()];
        for (index, pin) in &self.feeds {
            volts[*index] = volts[*index].min(board.volts(*pin).unwrap_or(0.0));
        }
        let volts = volts.map(|v| if v.is_finite() { v } else { 0.0 });
        let old = std::mem::replace(&mut self.volts, volts);
        for index in 0..self.pads.len() {
            let bank = self.pads[index].bank;
            if (old[bank] - volts[bank]).abs() > 0.02 {
                let pull = std::mem::replace(&mut self.pads[index].now, Pull::Open);
                self.set(board, index, pull);
            }
        }
    }
    /// The pads whose bank has no supply worth the name.
    pub fn is_fed(&self, pad: usize) -> bool {
        self.pads[pad].open_drain || self.volts[self.pads[pad].bank] > 1.0
    }
    pub fn bank_name(&self, pad: usize) -> &'static str {
        SUPPLIES[self.pads[pad].bank]
    }

    // ---- outputs -------------------------------------------------------------------------------------------
    pub fn set(&mut self, board: &mut Fabric, index: usize, pull: Pull) {
        let pad = &mut self.pads[index];
        let pull = if pad.open_drain && matches!(pull, Pull::High | Pull::Up(_)) { Pull::Open } else { pull };
        if pad.now == pull {
            return;
        }
        pad.now = pull;
        let volts = self.volts[pad.bank];
        match pull {
            Pull::Low => board.drive(pad.pin, 0.0, OUTPUT_OHMS),
            Pull::High if volts > 0.0 => board.drive(pad.pin, volts, OUTPUT_OHMS),
            Pull::Up(ohms) if volts > 0.0 => board.drive(pad.pin, volts, ohms),
            Pull::Sink(amps) => sink(board, pad, amps),
            Pull::Open | Pull::High | Pull::Up(_) => board.release(pad.pin),
        }
    }
    pub fn set_port(&mut self, board: &mut Fabric, port: Port, pull: Pull) {
        if let Some(pad) = self.ports[port as usize] {
            self.set(board, pad, pull);
        }
    }
    /// All pads open with the weak pull-up, as before and during configuration.
    pub fn rest(&mut self, board: &mut Fabric) {
        for index in 0..self.pads.len() {
            self.set(board, index, Pull::Up(WEAK_OHMS));
        }
    }
    pub fn release(&mut self, board: &mut Fabric) {
        for index in 0..self.pads.len() {
            self.set(board, index, Pull::Open);
        }
    }
}

/// The LED drivers are current sinks. A resistance that lets the wanted current through does the same to a board whose
/// voltages stand still, and unlike a current source it does not pull a wire below ground.
fn sink(board: &mut Fabric, pad: &mut Pad, amps: f64) {
    // the output cannot go lower than about this; table 4.25 promises the current down to 0.5 V
    const LOWEST_OHMS: f64 = 10.0;
    for _ in 0..8 {
        board.drive(pad.pin, 0.0, pad.sink_ohms);
        let volts = board.volts(pad.pin).unwrap_or(0.0);
        let wanted = (volts / amps).max(LOWEST_OHMS);
        if (wanted / pad.sink_ohms - 1.0).abs() < 0.03 {
            break;
        }
        pad.sink_ohms = wanted;
    }
}
