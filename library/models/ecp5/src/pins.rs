//! The pads of the die as pins on the board: which is which, what feeds them, and what each of them does right now.
use crate::database::{Device, Pio, database};
use board::{Fabric, Level, PartId, PinId};
use fpga::pins::Supplies;

/// Output resistance times the drive setting: 0.4 V at 8 mA would be 50 ohms and is the worst case (FPGA-DS-02012, "sysI/O
/// Single-Ended DC Electrical Characteristics"); typical drivers do better.
const OHMS_AT_1_MA: f64 = 240.0;
/// Without a setting it is 8 mA (FPGA-TN-02032, table "Programmable Drive").
const DRIVE_MA: f64 = 8.0;
/// The weak pulls: 30 to 150 uA (FPGA-DS-02012, "DC Electrical Characteristics", IPU and IPD).
pub const WEAK_OHMS: f64 = 45e3;

/// What the chip does to a pad.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Drive {
    Open,
    /// With this many ohms.
    High(f64),
    Low(f64),
    /// It passes this clock on.
    Clock(board::Clock),
    /// Bits leave it in pieces, see `Fabric::send_stream`. For everybody else it stays as it was.
    Stream,
}

impl Drive {
    /// An output with a drive setting in milliamperes.
    pub fn output(level: bool, milliamperes: Option<u8>) -> Self {
        let ohms = OHMS_AT_1_MA / milliamperes.map_or(DRIVE_MA, f64::from);
        if level { Self::High(ohms) } else { Self::Low(ohms) }
    }
    pub const UP: Self = Self::High(WEAK_OHMS);
    pub const DOWN: Self = Self::Low(WEAK_OHMS);
}

/// The supplies, as the roles of the library call them. The number of a bank is its place here.
pub const SUPPLIES: [&str; 11] =
    ["VCCIO0", "VCCIO1", "VCCIO2", "VCCIO3", "VCCIO4", "VCCIO5", "VCCIO6", "VCCIO7", "VCCIO8", "VCC", "VCCAUX"];
pub const BANK_8: usize = 8;
pub const VCC: usize = 9;
pub const AUX: usize = 10;

/// The pins that the configuration logic uses. The first ones have no other use, the others are pads of bank 8.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Port {
    /// `CCLK` or `MCLK`.
    Clock,
    Program,
    Init,
    Done,
    Tck,
    Tms,
    Tdi,
    Tdo,
    /// CSSPIN, MOSI, MISO; SN of the slave port.
    Select,
    Output,
    Input,
    SlaveSelect,
}
const PORTS: usize = 12;
const ROLES: [&str; 8] = ["CCLK", "PROGRAMN", "INITN", "DONE", "TCK", "TMS", "TDI", "TDO"];
/// Names in the pin list of the maker, after which the pads of bank 8 are known.
const FUNCTIONS: [&str; 4] = ["CSSPIN", "MOSI", "MISO", "SN"];

pub struct Pad {
    pub pio: Pio,
    pub pin: PinId,
    bank: usize,
    now: Drive,
    /// What the board says, brought up to date by its events one after the other.
    pub level: Level,
}

impl Pad {
    pub fn now(&self) -> Drive {
        self.now
    }
}

pub struct Pins {
    pub pads: Vec<Pad>,
    /// Pad behind each pin of the part, counted from its first one.
    pad_of: Vec<Option<u32>>,
    first: u32,
    ports: [Option<PinId>; PORTS],
    now: [Drive; PORTS],
    /// CFG_0 to CFG_2.
    modes: [Option<PinId>; 3],
    pub supplies: Supplies,
}

impl Pins {
    pub fn new(
        board: &mut Fabric,
        part: PartId,
        device: &'static Device,
        package: &str,
        survives: [f64; 2],
    ) -> Result<Self, String> {
        let table = device.package(package).ok_or_else(|| format!("the chip database has no package {package} of this ECP5"))?;
        let all: Vec<(PinId, String)> = board.pins(part).map(|(pin, role)| (pin, role.to_owned())).collect();
        let first = all.iter().map(|(pin, _)| pin.0).min().unwrap_or(0);
        let mut pads: Vec<Pad> = Vec::new();
        let mut pad_of = vec![None; all.len()];
        let mut ports = [None; PORTS];
        for (pin, role) in &all {
            let Some(pio) = table.get(role.as_str()) else { continue };
            pad_of[(pin.0 - first) as usize] = Some(pads.len() as u32);
            let Some(pad) = device.pad(*pio) else { continue };
            let bank = usize::from(pad.bank).min(BANK_8);
            let functions = database().name(pad.function);
            for (index, name) in FUNCTIONS.iter().enumerate() {
                if functions.split('/').any(|function| function == *name) {
                    ports[ROLES.len() + index] = Some(*pin);
                }
            }
            pads.push(Pad { pio: *pio, pin: *pin, bank, now: Drive::Open, level: board.level(*pin) });
        }
        for (index, role) in ROLES.iter().enumerate() {
            ports[index] = board.pin_of(part, role);
        }
        let supplies = Supplies::new(board, part, &SUPPLIES);
        for (pin, role) in &all {
            let (low, high) = match role.as_str() {
                "VCC" => (-0.5, survives[0]),
                "VCCAUX" => (-0.5, 2.75),
                role if role.contains("GND") => (-0.3, 0.3),
                _ => (-0.5, survives[1]),
            };
            board.limit_volts(*pin, low, high);
        }
        let modes = ["CFG_0", "CFG_1", "CFG_2"].map(|role| board.pin_of(part, role));
        Ok(Self { pads, pad_of, first, ports, now: [Drive::Open; PORTS], modes, supplies })
    }

    pub fn pad_at(&self, pin: PinId) -> Option<usize> {
        self.pad_of.get(pin.0.checked_sub(self.first)? as usize).copied().flatten().map(|pad| pad as usize)
    }
    pub fn find(&self, pio: Pio) -> Option<usize> {
        self.pads.iter().position(|pad| pad.pio == pio)
    }
    pub fn port(&self, port: Port) -> Option<PinId> {
        self.ports[port as usize]
    }
    /// Which of the ports with a pin of their own this is.
    pub fn port_at(&self, pin: PinId) -> Option<Port> {
        const OWN: [Port; 8] = [Port::Clock, Port::Program, Port::Init, Port::Done, Port::Tck, Port::Tms, Port::Tdi, Port::Tdo];
        OWN.into_iter().find(|port| self.port(*port) == Some(pin))
    }
    /// The three mode pins as a number. "CFGMDN has weak pull-ups" (FPGA-TN-02039, section 4.6.1).
    pub fn mode(&self, board: &Fabric) -> u8 {
        let is_high = |pin: Option<PinId>| pin.is_none_or(|pin| board.level(pin) != Level::Low);
        self.modes.iter().enumerate().fold(0, |mode, (bit, pin)| mode | u8::from(is_high(*pin)) << bit)
    }
    /// See `Supplies::decide`.
    pub fn decide(&self, board: &Fabric, place: usize, level: Level) -> Level {
        self.supplies.decide(board, self.pads[place].pin, self.pads[place].bank, level)
    }
    /// The present levels, whatever is still on its way as an event.
    pub fn refresh(&mut self, board: &Fabric) {
        for place in 0..self.pads.len() {
            self.pads[place].level = self.decide(board, place, board.level(self.pads[place].pin));
        }
    }

    // ---- supplies ------------------------------------------------------------------------------------------
    /// Measures the supplies. Pads whose bank has changed follow.
    pub fn measure(&mut self, board: &mut Fabric) {
        let has_changed = self.supplies.measure(board);
        for index in 0..self.pads.len() {
            if has_changed[self.pads[index].bank] {
                let drive = std::mem::replace(&mut self.pads[index].now, Drive::Open);
                self.set(board, index, drive);
            }
        }
        if has_changed[BANK_8] {
            for index in 0..PORTS {
                if let Some(pin) = self.ports[index] {
                    apply(board, pin, self.now[index], self.supplies.volts(BANK_8));
                }
            }
        }
    }
    pub fn is_fed(&self, pad: usize) -> bool {
        self.supplies.volts(self.pads[pad].bank) > 1.0
    }
    pub fn bank_name(&self, pad: usize) -> &'static str {
        SUPPLIES[self.pads[pad].bank]
    }

    // ---- outputs -------------------------------------------------------------------------------------------
    pub fn set(&mut self, board: &mut Fabric, index: usize, drive: Drive) {
        let pad = &mut self.pads[index];
        if pad.now != drive {
            pad.now = drive;
            apply(board, pad.pin, drive, self.supplies.volts(pad.bank));
        }
    }
    pub fn set_port(&mut self, board: &mut Fabric, port: Port, drive: Drive) {
        let Some(pin) = self.port(port) else { return };
        if let Some(pad) = self.pad_at(pin) {
            self.set(board, pad, drive);
        } else if self.now[port as usize] != drive {
            self.now[port as usize] = drive;
            apply(board, pin, drive, self.supplies.volts(BANK_8));
        }
    }
    /// All pads open with a weak pull, as an erased chip has them: down ("sysCONFIG Port", unused IO), those of the SPI port up.
    pub fn rest(&mut self, board: &mut Fabric) {
        for index in 0..self.pads.len() {
            self.set(board, index, Drive::DOWN);
        }
        for port in [Port::Clock, Port::Select, Port::SlaveSelect, Port::Output, Port::Input, Port::Tms, Port::Tdi, Port::Program]
        {
            self.set_port(board, port, Drive::UP);
        }
    }
    /// Without power nothing is driven.
    pub fn release(&mut self, board: &mut Fabric) {
        for index in 0..self.pads.len() {
            self.set(board, index, Drive::Open);
        }
        for port in [Port::Clock, Port::Program, Port::Init, Port::Done, Port::Tck, Port::Tms, Port::Tdi, Port::Tdo] {
            self.set_port(board, port, Drive::Open);
        }
    }
}

fn apply(board: &mut Fabric, pin: PinId, drive: Drive, volts: f64) {
    match drive {
        Drive::Low(ohms) => board.drive(pin, 0.0, ohms),
        Drive::High(ohms) if volts > 0.0 => board.drive(pin, volts, ohms),
        Drive::Clock(clock) if volts > 0.0 => board.send_clock(pin, volts, clock),
        Drive::High(_) | Drive::Open | Drive::Clock(_) => board.release(pin),
        Drive::Stream => {}
    }
}
