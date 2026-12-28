//! The configuration logic: how a bitstream gets into the chip, from a flash as SPI master, over JTAG, or as SPI slave
//! (Lattice FPGA-TN-02039, "ECP5 and ECP5-5G sysCONFIG User Guide").
use crate::bitstream::{Fault, Image, Loader, Step, command};
use crate::database::Device;
use crate::figures::Figures;
use crate::jtag::{Request, Tap, UserPort};
use crate::pins::{Drive, Pins, Port};
use board::{Fabric, Level, Ns};

const SECOND: u64 = 1_000_000_000;
/// CSSPIN stays high so long between two reads.
const PAUSE: Ns = 500;
/// "tCSSPI: INITN HIGH to Chip Select LOW", 100 to 200 ns (FPGA-DS-02012, "sysCONFIG Port Timing").
const SELECT_DELAY: Ns = 150;
/// Bytes that the master reads before it gives up on finding the preamble. The guide gives no number.
const PREAMBLE_BYTES: usize = 65_536;
/// Clocks between the last command and the start of the design ("wake-up sequence", section 7).
const WAKING_CLOCKS: u64 = 8;
/// SPI mode of the master: "MCLK idles low, data are taken at the rising edge".
const MODE: u8 = 0;
/// CFGMDN: SPI slave and SPI master (table 4.6).
const SLAVE: u8 = 0b001;
const MASTER: u8 = 0b010;

/// What the chip has to know.
pub enum Event {
    /// The bitstream is complete; the design starts soon.
    Loaded(Box<Image>),
    /// The pads come alive.
    Awake,
    Failed(Failure),
    /// A tool over JTAG or the slave port takes the chip out of user mode.
    Stop,
}

/// What an image that the chip fetched itself came from.
pub const FLASH: &str = "its flash";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub fault: Fault,
    pub bytes: usize,
    pub from: &'static str,
    pub first: Vec<u8>,
}

enum Phase {
    /// PROGRAMN is low, or there is no power.
    Held,
    /// Clears its memory until this time; INITN is low.
    Clearing(Ns),
    Master(Reader),
    /// Waits for JTAG or for the slave port.
    Waiting,
    Waking(Ns),
    Done,
    /// The bitstream had a fault: INITN is low until the next start.
    Refused,
}

/// Reads the flash.
struct Reader {
    stage: Stage,
    /// Whole bytes are counted from here in cycles of MCLK, so that the pace does not drift.
    from: Ns,
    cycles: u64,
    hz: u32,
    /// How it reads: opcode, address and dummy cycles, and lines for address and data.
    mode: ReadMode,
    bytes: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Pause(Ns),
    /// Byte `n` of the command.
    Command(u8),
    Data,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadMode {
    /// 03h, "serial and slow read"
    Slow,
    /// 0Bh
    Fast,
}

pub struct Config {
    device: &'static Device,
    phase: Phase,
    loader: Loader,
    /// The first bytes, for messages.
    head: Vec<u8>,
    bytes: usize,
    address: u32,
    pub attempts: u32,
    figures: Figures,
    pub tap: Tap,
    /// A tool has opened the configuration memory.
    enabled: bool,
    /// The last command failed, and how: bits 13 and 25 to 23 of the status register.
    fault: Option<Fault>,
    done: bool,
    slave: Slave,
    usercode: u32,
}

/// The SPI port as slave.
#[derive(Default)]
struct Slave {
    shift: u32,
    bits: u32,
    bytes: Vec<u8>,
    /// What it sends, highest bit first.
    out: u32,
    burst: bool,
}

/// The frequencies that control register 0 can choose (table 4.7; the codes are in `libtrellis/src/Bitstream.cpp` of Project
/// Trellis).
fn mclk(code: u8, slowest: u32) -> u32 {
    match code {
        0x01 => 4_800_000,
        0x20 => 9_700_000,
        0x30 => 19_400_000,
        0x38 => 38_800_000,
        0x3B => 62_000_000,
        _ => slowest,
    }
}

impl Reader {
    fn new(now: Ns, hz: u32) -> Self {
        Self { stage: Stage::Pause(now + SELECT_DELAY), from: now, cycles: 0, hz, mode: ReadMode::Slow, bytes: 0 }
    }
    fn due(&self) -> Ns {
        match self.stage {
            Stage::Pause(until) => until,
            _ => self.from + self.cycles * SECOND / u64::from(self.hz),
        }
    }
}

impl Config {
    pub fn new(device: &'static Device, figures: &Figures) -> Self {
        Self {
            device,
            phase: Phase::Held,
            loader: Loader::new(device),
            head: Vec::new(),
            bytes: 0,
            address: 0,
            attempts: 0,
            figures: figures.clone(),
            tap: Tap::default(),
            enabled: false,
            fault: None,
            done: false,
            slave: Slave::default(),
            usercode: 0,
        }
    }

    // ---- reset ---------------------------------------------------------------------------------------------
    /// PROGRAMN is low or the supplies are gone.
    pub fn hold(&mut self) {
        self.phase = Phase::Held;
        (self.attempts, self.enabled, self.done, self.fault) = (0, false, false, None);
    }
    pub fn is_held(&self) -> bool {
        matches!(self.phase, Phase::Held)
    }
    /// Starts over. `cold`: after the power-on reset, which takes longer.
    pub fn begin(&mut self, now: Ns, cold: bool) {
        self.phase = Phase::Clearing(now + self.figures.clear[usize::from(!cold)]);
        self.address = 0;
        (self.enabled, self.done, self.fault) = (false, false, None);
        self.forget();
    }
    fn forget(&mut self) {
        self.loader = Loader::new(self.device);
        self.head.clear();
        self.bytes = 0;
    }

    /// When something happens next by itself.
    pub fn due(&self) -> Option<Ns> {
        match &self.phase {
            Phase::Clearing(until) | Phase::Waking(until) => Some(*until),
            Phase::Master(reader) => Some(reader.due()),
            _ => None,
        }
    }

    pub fn step(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) -> Option<Event> {
        if self.due().is_none_or(|due| due > now) {
            return None;
        }
        match &mut self.phase {
            Phase::Clearing(_) => {
                pins.set_port(board, Port::Init, Drive::UP);
                // "The CFGMDN pins are sampled at the rising edge of INITN"
                self.phase = if pins.mode(board) == MASTER {
                    pins.set_port(board, Port::Clock, Drive::output(false, None));
                    pins.set_port(board, Port::Output, Drive::output(true, None));
                    pins.set_port(board, Port::Select, Drive::output(true, None));
                    Phase::Master(Reader::new(now, self.figures.flash_hz))
                } else {
                    Phase::Waiting
                };
                None
            }
            Phase::Master(_) => self.read(now, pins, board),
            Phase::Waking(_) => {
                self.phase = Phase::Done;
                Some(Event::Awake)
            }
            _ => None,
        }
    }

    // ---- SPI master ----------------------------------------------------------------------------------------
    /// A byte of the exchange with the flash is over, or a pause.
    fn read(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) -> Option<Event> {
        let Phase::Master(reader) = &mut self.phase else { return None };
        let [clock, output, input] = [Port::Clock, Port::Output, Port::Input].map(|port| pins.port(port));
        let hz = reader.hz;
        let exchange = |board: &mut Fabric, value: u8| board.spi_transfer(clock, output, input, value, hz, MODE);
        match reader.stage {
            Stage::Pause(_) => {
                pins.set_port(board, Port::Select, Drive::output(false, None));
                (reader.from, reader.cycles, reader.stage) = (now, 8, Stage::Command(0));
                None
            }
            Stage::Command(at) => {
                let [_, high, middle, low] = self.address.to_be_bytes();
                let (opcode, last) = if reader.mode == ReadMode::Slow { (0x03, 3) } else { (0x0B, 4) };
                exchange(board, [opcode, high, middle, low, 0][usize::from(at.min(4))]);
                reader.cycles += 8;
                reader.stage = if at >= last { Stage::Data } else { Stage::Command(at + 1) };
                None
            }
            Stage::Data => {
                let byte = exchange(board, 0xFF);
                reader.cycles += 8;
                reader.bytes += 1;
                self.take_from_flash(now, byte, pins, board)
            }
        }
    }
    fn take_from_flash(&mut self, now: Ns, byte: u8, pins: &mut Pins, board: &mut Fabric) -> Option<Event> {
        let step = self.push(byte);
        let Phase::Master(reader) = &mut self.phase else { return None };
        let restart = |reader: &mut Reader, pins: &mut Pins, board: &mut Fabric| {
            pins.set_port(board, Port::Select, Drive::output(true, None));
            (reader.stage, reader.bytes) = (Stage::Pause(now + PAUSE), 0);
        };
        let fault = match step {
            Step::More if self.loader.has_started() || reader.bytes < PREAMBLE_BYTES => return None,
            Step::More => Fault::NoPreamble,
            Step::Clock(code) => {
                let hz = mclk(code, self.figures.flash_hz);
                (reader.hz, reader.from, reader.cycles) = (hz, now, 8);
                return None;
            }
            // It reads the image again in the other way. Wider ways give the same bytes, so they are read on one line, at
            // the pace that they would have.
            Step::SpiMode(mode) => {
                if reader.mode == ReadMode::Slow && mode != 0 {
                    reader.mode = ReadMode::Fast;
                    restart(reader, pins, board);
                    self.forget();
                }
                return None;
            }
            Step::Jump(address) => {
                self.address = address & 0x00FF_FFFF;
                reader.hz = self.figures.flash_hz;
                restart(reader, pins, board);
                self.forget();
                return None;
            }
            Step::Done => {
                let hz = reader.hz;
                self.release_flash(pins, board);
                return Some(self.finish(now, hz));
            }
            Step::Fault(fault) => fault,
        };
        self.attempts = self.attempts.saturating_add(1);
        let failure = self.failure(fault, FLASH);
        self.release_flash(pins, board);
        self.refuse(fault, pins, board);
        Some(Event::Failed(failure))
    }
    fn release_flash(&mut self, pins: &mut Pins, board: &mut Fabric) {
        for port in [Port::Clock, Port::Output, Port::Select] {
            pins.set_port(board, port, Drive::UP);
        }
    }
    fn refuse(&mut self, fault: Fault, pins: &mut Pins, board: &mut Fabric) {
        // "INITN low: an error was found"
        pins.set_port(board, Port::Init, Drive::output(false, None));
        self.fault = Some(fault);
        self.phase = Phase::Refused;
    }
    fn failure(&self, fault: Fault, from: &'static str) -> Failure {
        Failure { fault, bytes: self.bytes, from, first: self.head.iter().copied().take(4).collect() }
    }
    fn push(&mut self, byte: u8) -> Step {
        self.bytes += 1;
        if self.head.len() < 4 {
            self.head.push(byte);
        }
        self.loader.take(byte)
    }
    fn finish(&mut self, now: Ns, hz: u32) -> Event {
        self.done = true;
        self.phase = Phase::Waking(now + WAKING_CLOCKS * SECOND / u64::from(hz.max(1)));
        let image = std::mem::replace(&mut self.loader, Loader::new(self.device)).finish();
        self.usercode = image.usercode;
        Event::Loaded(Box::new(image))
    }

    // ---- commands from outside -----------------------------------------------------------------------------
    /// The status register (table 4.2).
    fn status(&self) -> u32 {
        let bits = [
            (4, self.tap.is_active()),
            (8, self.done),
            (9, self.enabled),
            (10, self.enabled),
            (11, true),
            (12, matches!(self.phase, Phase::Clearing(_))),
            (13, self.fault.is_some()),
            (21, self.loader.has_started()),
        ];
        let error = match self.fault {
            None => 0,
            Some(Fault::WrongChip(_)) => 1,
            Some(Fault::UnknownCommand(_) | Fault::Malformed | Fault::Encrypted) => 2,
            Some(Fault::Checksum) => 3,
            Some(Fault::NoPreamble) => 4,
            Some(Fault::Unfinished) => 5,
        };
        bits.iter().fold(error << 23, |status, (bit, is_set)| status | u32::from(*is_set) << bit)
    }
    /// What a read command answers.
    fn register(&self, instruction: u8) -> u32 {
        match instruction {
            command::READ_ID => self.device.idcode,
            command::LSC_READ_STATUS => self.status(),
            command::USERCODE => self.usercode,
            // "1: busy" in the lowest bit
            command::LSC_CHECK_BUSY => u32::from(matches!(self.phase, Phase::Clearing(_))),
            _ => 0,
        }
    }
    /// Carries out a command that came over JTAG or the slave port.
    fn carry_out(&mut self, now: Ns, instruction: u8, pins: &mut Pins, board: &mut Fabric) -> Option<Event> {
        match instruction {
            command::LSC_ENABLE | command::LSC_ENABLE_X => {
                self.enabled = true;
                self.fault = None;
                if let Phase::Master(_) = self.phase {
                    self.release_flash(pins, board);
                }
                // the offline mode ends the design
                if instruction == command::LSC_ENABLE {
                    self.phase = Phase::Waiting;
                    self.done = false;
                    self.forget();
                    pins.set_port(board, Port::Init, Drive::UP);
                    return Some(Event::Stop);
                }
            }
            command::ISC_ERASE if self.enabled => {
                (self.done, self.fault) = (false, None);
                self.phase = Phase::Waiting;
                self.forget();
                return Some(Event::Stop);
            }
            command::LSC_INIT_ADDRESS | command::LSC_RESET_CRC | command::LSC_BITSTREAM_BURST if self.enabled => self.forget(),
            command::LSC_DISABLE => self.enabled = false,
            command::LSC_REFRESH => {
                self.begin(now, false);
                pins.set_port(board, Port::Init, Drive::output(false, None));
                return Some(Event::Stop);
            }
            _ => {}
        }
        None
    }
    /// A byte of a bitstream that a tool sends.
    fn burst(&mut self, now: Ns, byte: u8, from: &'static str, pins: &mut Pins, board: &mut Fabric) -> Option<Event> {
        if !self.enabled || !matches!(self.phase, Phase::Waiting) {
            return None;
        }
        match self.push(byte) {
            Step::Done => Some(self.finish(now, self.figures.flash_hz)),
            Step::Fault(fault) => {
                let failure = self.failure(fault, from);
                self.refuse(fault, pins, board);
                Some(Event::Failed(failure))
            }
            // there is no flash to go elsewhere in
            _ => None,
        }
    }

    // ---- JTAG ----------------------------------------------------------------------------------------------
    /// An edge of TCK. `user` are the answers of the design to its own two instructions.
    pub fn tck(&mut self, now: Ns, up: bool, user: [bool; 2], pins: &mut Pins, board: &mut Fabric) -> Option<Event> {
        let level = |pins: &Pins, port: Port| {
            // an open input has its pull-up
            pins.port(port).is_none_or(|pin| board.level(pin) != Level::Low)
        };
        if !up {
            let flash = pins.port(Port::Input).is_some_and(|pin| board.level(pin) == Level::High);
            let drive = self.tap.output(flash, user).map_or(Drive::Open, |level| Drive::output(level, None));
            pins.set_port(board, Port::Tdo, drive);
            // the flash gets its clock from TCK
            if self.is_bridge() {
                pins.set_port(board, Port::Clock, Drive::output(false, None));
            }
            return None;
        }
        let (tms, tdi) = (level(pins, Port::Tms), level(pins, Port::Tdi));
        let answers = [command::READ_ID, command::LSC_READ_STATUS, command::USERCODE, command::LSC_CHECK_BUSY];
        let answers = answers.map(|instruction| (instruction, self.register(instruction)));
        let register = |instruction: u8| answers.iter().find(|(own, _)| *own == instruction).map_or(0, |(_, value)| *value);
        match self.tap.rise(tms, tdi, register)? {
            Request::Command(instruction) => self.carry_out(now, instruction, pins, board),
            Request::Operand(..) => None,
            Request::Byte(byte) => self.burst(now, byte, "the JTAG port", pins, board),
            Request::FlashSelect(selected) => {
                pins.set_port(board, Port::Output, Drive::output(true, None));
                pins.set_port(board, Port::Select, Drive::output(!selected, None));
                if !selected {
                    self.release_flash(pins, board);
                }
                None
            }
            Request::FlashBit(bit) => {
                pins.set_port(board, Port::Output, Drive::output(bit, None));
                pins.set_port(board, Port::Clock, Drive::output(true, None));
                None
            }
        }
    }
    /// JTAG is the way to the flash at present.
    pub fn is_bridge(&self) -> bool {
        self.tap.instruction() == command::LSC_BACKGROUND_SPI && self.tap.is_active()
    }
    pub fn user_port(&self) -> UserPort {
        self.tap.user()
    }

    // ---- SPI slave -----------------------------------------------------------------------------------------
    fn is_slave(&self, pins: &Pins, board: &Fabric) -> bool {
        !matches!(self.phase, Phase::Held | Phase::Clearing(_) | Phase::Master(_)) && pins.mode(board) == SLAVE
    }
    /// An edge of CCLK while SN is low.
    pub fn cclk(&mut self, now: Ns, up: bool, pins: &mut Pins, board: &mut Fabric) -> Option<Event> {
        let is_low = |port: Port| pins.port(port).is_some_and(|pin| board.level(pin) == Level::Low);
        if !is_low(Port::SlaveSelect) || !self.is_slave(pins, board) {
            return None;
        }
        if !up {
            let level = self.slave.out >> 31 == 1;
            pins.set_port(board, Port::Input, Drive::output(level, None));
            self.slave.out <<= 1;
            return None;
        }
        self.slave.shift = self.slave.shift << 1 | u32::from(!is_low(Port::Output));
        self.slave.bits += 1;
        if !self.slave.bits.is_multiple_of(8) {
            return None;
        }
        let byte = self.slave.shift as u8;
        if self.slave.burst {
            return self.burst(now, byte, "the SPI slave port", pins, board);
        }
        self.slave.bytes.push(byte);
        if self.slave.bytes.len() == 4 {
            let instruction = self.slave.bytes[0];
            self.slave.out = self.register(instruction);
            self.slave.burst = instruction == command::LSC_BITSTREAM_BURST;
            return self.carry_out(now, instruction, pins, board);
        }
        None
    }
    /// SN went high.
    pub fn deselected(&mut self, pins: &mut Pins, board: &mut Fabric) {
        if std::mem::take(&mut self.slave).bits > 0 {
            pins.set_port(board, Port::Input, Drive::UP);
        }
    }

    pub fn state(&self) -> &'static str {
        match self.phase {
            Phase::Held => "held in reset",
            Phase::Clearing(_) => "clearing its memory",
            Phase::Master(_) => "reading the flash",
            Phase::Waiting => "waiting for a bitstream",
            Phase::Waking(_) => "configured, starting",
            Phase::Done => "configured",
            Phase::Refused => "refused the bitstream",
        }
    }
    pub fn is_done(&self) -> bool {
        self.done
    }
}
