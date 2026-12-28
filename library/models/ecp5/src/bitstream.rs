//! ECP5 bitstreams, as a file and as they arrive byte by byte at the configuration port.
//!
//! The commands and their operands are in Lattice FPGA-TN-02039 ("ECP5 and ECP5-5G sysCONFIG Usage Guide"), section 6 and
//! appendix; the layout of frames, compression and checksums follows `libtrellis/src/Bitstream.cpp` of Project Trellis.
use crate::cram::Cram;
use crate::database::{Device, database};

/// The bytes that end the comment and start the commands.
pub const PREAMBLE: u32 = 0xFFFF_BDB3;
/// x^16 + x^15 + x^2 + 1
const POLYNOMIAL: u16 = 0x8005;
/// Words of 9 bits in a block RAM.
pub const EBR_WORDS: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// No preamble in the file.
    NoPreamble,
    UnknownCommand(u8),
    /// The bitstream is for the chip with this IDCODE.
    WrongChip(u32),
    Checksum,
    /// Compressed frames without a dictionary, a start address that lies outside and the like.
    Malformed,
    Encrypted,
    /// It ends before the command that starts the design.
    Unfinished,
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPreamble => write!(f, "it is no bitstream for this chip: the bytes FF FF BD B3 are missing"),
            Self::UnknownCommand(command) => write!(f, "it has an unknown command {command:02X}"),
            Self::WrongChip(idcode) => match database().by_idcode(*idcode) {
                Some(device) => write!(f, "it is for an {}", device.name),
                None => write!(f, "it is for a chip with the IDCODE {idcode:08X}"),
            },
            Self::Checksum => write!(f, "a checksum is wrong"),
            Self::Malformed => write!(f, "it is malformed"),
            Self::Encrypted => write!(f, "it is encrypted"),
            Self::Unfinished => write!(f, "it ends too early"),
        }
    }
}

/// What a finished bitstream leaves in the chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub device: &'static str,
    pub cram: Cram,
    /// Contents of the block RAMs by their number: words of 9 bits.
    pub ebr: Vec<(u16, Box<[u16; EBR_WORDS]>)>,
    pub control: u32,
    pub usercode: u32,
}

/// Commands (FPGA-TN-02039, table "ECP5 sysCONFIG commands").
pub mod command {
    pub const READ_ID: u8 = 0xE0;
    pub const USERCODE: u8 = 0xC0;
    pub const LSC_READ_STATUS: u8 = 0x3C;
    pub const LSC_CHECK_BUSY: u8 = 0xF0;
    pub const LSC_REFRESH: u8 = 0x79;
    pub const LSC_ENABLE: u8 = 0xC6;
    pub const LSC_ENABLE_X: u8 = 0x74;
    pub const LSC_DISABLE: u8 = 0x26;
    pub const ISC_ERASE: u8 = 0x0E;
    pub const LSC_BITSTREAM_BURST: u8 = 0x7A;
    pub const LSC_BACKGROUND_SPI: u8 = 0x3A;
    pub const LSC_PRELOAD: u8 = 0x1C;
    pub const LSC_RESET_CRC: u8 = 0x3B;
    pub const VERIFY_ID: u8 = 0xE2;
    pub const LSC_WRITE_COMP_DIC: u8 = 0x02;
    pub const LSC_PROG_CNTRL0: u8 = 0x22;
    pub const LSC_INIT_ADDRESS: u8 = 0x46;
    pub const LSC_WRITE_ADDRESS: u8 = 0xB4;
    pub const LSC_PROG_INCR_CMP: u8 = 0xB8;
    pub const LSC_PROG_INCR_RTI: u8 = 0x82;
    pub const LSC_PROG_SED_CRC: u8 = 0xA2;
    pub const ISC_PROGRAM_SECURITY: u8 = 0xCE;
    pub const ISC_PROGRAM_USERCODE: u8 = 0xC2;
    pub const LSC_EBR_ADDRESS: u8 = 0xF6;
    pub const LSC_EBR_WRITE: u8 = 0xB2;
    pub const ISC_PROGRAM_DONE: u8 = 0x5E;
    /// In a bitstream: how to read on from the flash. As a command from outside the same byte starts over.
    pub const SPI_MODE: u8 = 0x79;
    pub const JUMP: u8 = 0x7E;
    pub const DUMMY: u8 = 0xFF;
}

/// What the bitstream asks of whoever feeds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    More,
    /// Read on in this mode: the byte of the SPI mode command.
    SpiMode(u8),
    /// Go on at this address of the flash.
    Jump(u32),
    /// The frequency of MCLK that control register 0 asks for, as its code.
    Clock(u8),
    /// The design may start.
    Done,
    Fault(Fault),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Looks for the preamble in the bytes that went by.
    Preamble,
    Command,
    /// Collects the operands of a command.
    Operands(u8),
    /// Collects the frames, or the dummy bytes behind one.
    Frames,
    Ebr,
    /// Two bytes of checksum follow; then the state after them.
    Checksum(After),
    /// So many bytes without meaning.
    Skip(u32),
    Over,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum After {
    Command,
    Frame,
}

/// Takes a bitstream byte by byte, as the configuration logic of the chip does.
pub struct Loader {
    device: &'static Device,
    state: State,
    last: u32,
    crc: u16,
    operands: Vec<u8>,
    dictionary: Option<[u8; 8]>,
    image: Image,
    id_seen: bool,
    frames: Frames,
    ebr: Ebr,
}

#[derive(Default)]
struct Frames {
    compressed: bool,
    /// Checksum behind every frame, or only behind the last.
    check: bool,
    check_each: bool,
    dummies: u32,
    left: u32,
    /// Counts down: the last frame comes first.
    next: usize,
    /// The bytes of the present frame, and how many it takes.
    bytes: Vec<u8>,
    length: usize,
    unpacker: Unpacker,
}

/// Bits of compressed data that do not make a byte yet.
#[derive(Default)]
struct Unpacker {
    bits: u32,
    count: u32,
}

#[derive(Default)]
struct Ebr {
    number: u16,
    word: usize,
    left: u32,
    check: bool,
    bytes: Vec<u8>,
}

impl Loader {
    pub fn new(device: &'static Device) -> Self {
        let image =
            Image { device: device.name, cram: Cram::new(device), ebr: Vec::new(), control: 0, usercode: 0 };
        Self {
            device,
            state: State::Preamble,
            last: 0,
            crc: 0,
            operands: Vec::new(),
            dictionary: None,
            image,
            id_seen: false,
            frames: Frames::default(),
            ebr: Ebr::default(),
        }
    }
    /// The design as far as it has come.
    pub fn finish(self) -> Image {
        self.image
    }
    pub fn has_started(&self) -> bool {
        self.state != State::Preamble
    }
    /// The frequency code of MCLK in the control register.
    pub fn control(&self) -> u32 {
        self.image.control
    }

    fn sum(&mut self, byte: u8) {
        for bit in (0..8).rev() {
            let flag = self.crc >> 15 == 1;
            self.crc = self.crc << 1 | u16::from(byte >> bit & 1);
            if flag {
                self.crc ^= POLYNOMIAL;
            }
        }
    }
    /// The sum over everything so far, as the two bytes behind it should have it.
    fn finished_sum(&self) -> u16 {
        let mut crc = self.crc;
        for _ in 0..16 {
            crc = if crc >> 15 == 1 { crc << 1 ^ POLYNOMIAL } else { crc << 1 };
        }
        crc
    }

    pub fn take(&mut self, byte: u8) -> Step {
        match self.state {
            State::Preamble => {
                self.last = self.last << 8 | u32::from(byte);
                if self.last == PREAMBLE {
                    (self.state, self.crc) = (State::Command, 0);
                }
                Step::More
            }
            State::Command => self.command(byte),
            State::Operands(command) => {
                self.sum(byte);
                self.operands.push(byte);
                if self.operands.len() < operands(command) { Step::More } else { self.carry_out(command) }
            }
            State::Frames => {
                self.sum(byte);
                self.frame_byte(byte)
            }
            State::Ebr => {
                self.sum(byte);
                self.ebr_byte(byte)
            }
            State::Checksum(after) => {
                self.operands.push(byte);
                if self.operands.len() < 2 {
                    return Step::More;
                }
                let expected = u16::from(self.operands[0]) << 8 | u16::from(self.operands[1]);
                if expected != self.finished_sum() {
                    return self.fail(Fault::Checksum);
                }
                self.crc = 0;
                self.state = State::Command;
                if after == After::Frame { self.next_frame() } else { Step::More }
            }
            State::Skip(left) => {
                self.sum(byte);
                if left > 1 {
                    self.state = State::Skip(left - 1);
                    return Step::More;
                }
                self.state = if self.frames.left > 0 { State::Frames } else { State::Command };
                Step::More
            }
            State::Over => Step::More,
        }
    }

    fn fail(&mut self, fault: Fault) -> Step {
        self.state = State::Over;
        Step::Fault(fault)
    }
    fn command(&mut self, byte: u8) -> Step {
        // "dummy commands do not change the checksum"
        if byte == command::DUMMY {
            return Step::More;
        }
        self.sum(byte);
        if operands(byte) == 0 {
            return self.fail(Fault::UnknownCommand(byte));
        }
        self.operands.clear();
        self.state = State::Operands(byte);
        Step::More
    }
    fn check(&mut self, after: After) {
        self.operands.clear();
        self.state = State::Checksum(after);
    }

    fn carry_out(&mut self, command: u8) -> Step {
        let word = |at: usize| self.operands[at..].iter().take(4).fold(0, |word, byte| word << 8 | u32::from(*byte));
        // "CRC check" is the highest bit of the first operand
        let check = self.operands[0] & 0x80 != 0;
        self.state = State::Command;
        match command {
            command::LSC_RESET_CRC => self.crc = 0,
            command::VERIFY_ID => {
                let idcode = word(3);
                if idcode != self.device.idcode {
                    return self.fail(Fault::WrongChip(idcode));
                }
                self.id_seen = true;
            }
            command::LSC_WRITE_COMP_DIC => {
                // pattern 7 comes first
                self.dictionary = Some(std::array::from_fn(|i| self.operands[3 + 7 - i]));
            }
            command::LSC_PROG_CNTRL0 => {
                self.image.control = word(3);
                return Step::Clock((self.image.control & 0x3F) as u8);
            }
            command::ISC_PROGRAM_USERCODE => {
                self.image.usercode = word(3);
                if check {
                    self.check(After::Command);
                }
            }
            command::LSC_PROG_INCR_CMP | command::LSC_PROG_INCR_RTI => return self.start_frames(command),
            command::LSC_EBR_ADDRESS => {
                let address = word(3);
                (self.ebr.number, self.ebr.word) = ((address >> 11 & 0x3FF) as u16, (address & 0x7FF) as usize);
            }
            command::LSC_EBR_WRITE => {
                self.ebr.left = u32::from(self.operands[1]) << 8 | u32::from(self.operands[2]);
                self.ebr.check = check;
                self.ebr.bytes.clear();
                if self.ebr.left > 0 {
                    self.state = State::Ebr;
                }
            }
            command::ISC_PROGRAM_DONE => {
                self.state = State::Over;
                return Step::Done;
            }
            command::SPI_MODE => return Step::SpiMode(self.operands[0]),
            // the operand behind the three bytes is an address of 24 bits
            command::JUMP => {
                let address = word(3);
                *self = Self::new(self.device);
                return Step::Jump(address);
            }
            _ => {}
        }
        Step::More
    }

    fn start_frames(&mut self, command: u8) -> Step {
        let compressed = command == command::LSC_PROG_INCR_CMP;
        if !self.id_seen || compressed && self.dictionary.is_none() {
            return self.fail(Fault::Malformed);
        }
        let settings = self.operands[0];
        let count = u32::from(self.operands[1]) << 8 | u32::from(self.operands[2]);
        if count as usize != self.device.frames {
            return self.fail(Fault::Malformed);
        }
        let length = (self.device.bits + self.device.pad_before + self.device.pad_after) / 8;
        self.frames = Frames {
            compressed,
            check: settings & 0x80 != 0,
            check_each: settings & 0x80 != 0 && settings & 0x40 == 0,
            dummies: u32::from(settings & 0x0F),
            left: count,
            next: self.device.frames,
            bytes: Vec::new(),
            // "0 bits are added to make it 64 bit bounded"
            length: if compressed { length.next_multiple_of(8) } else { length },
            unpacker: Unpacker::default(),
        };
        self.state = State::Frames;
        Step::More
    }
    fn frame_byte(&mut self, byte: u8) -> Step {
        let frames = &mut self.frames;
        if frames.compressed {
            let Some(dictionary) = &self.dictionary else { return Step::More };
            frames.unpacker.feed(byte, dictionary, frames.length, &mut frames.bytes);
        } else {
            frames.bytes.push(byte);
        }
        if frames.bytes.len() < frames.length {
            return Step::More;
        }
        frames.next = frames.next.saturating_sub(1);
        frames.left -= 1;
        let (frame, last) = (frames.next, frames.length - 1);
        for bit in 0..self.device.bits {
            let at = bit + self.device.pad_after;
            let level = self.frames.bytes[last - at / 8] >> (at % 8) & 1 == 1;
            if level {
                self.image.cram.set(frame, bit, true);
            }
        }
        self.frames.bytes.clear();
        // what is left of the last byte fills it up
        self.frames.unpacker = Unpacker::default();
        if self.frames.check_each || self.frames.check && self.frames.left == 0 {
            self.check(After::Frame);
            return Step::More;
        }
        self.next_frame()
    }
    fn next_frame(&mut self) -> Step {
        self.state = match self.frames.dummies {
            0 if self.frames.left > 0 => State::Frames,
            0 => State::Command,
            dummies => State::Skip(dummies),
        };
        Step::More
    }

    fn ebr_byte(&mut self, byte: u8) -> Step {
        self.ebr.bytes.push(byte);
        if self.ebr.bytes.len() < 9 {
            return Step::More;
        }
        // 72 bits are eight words of nine, the first one highest
        let bits = self.ebr.bytes.drain(..).fold(0_u128, |bits, byte| bits << 8 | u128::from(byte));
        if self.ebr.word >= EBR_WORDS {
            (self.ebr.number, self.ebr.word) = (self.ebr.number + 1, 0);
        }
        let number = self.ebr.number;
        let at = match self.image.ebr.iter().position(|ebr| ebr.0 == number) {
            Some(at) => at,
            None => {
                self.image.ebr.push((number, Box::new([0; EBR_WORDS])));
                self.image.ebr.len() - 1
            }
        };
        for index in 0..8 {
            if let Some(word) = self.image.ebr[at].1.get_mut(self.ebr.word + index) {
                *word = (bits >> (9 * (7 - index)) & 0x1FF) as u16;
            }
        }
        self.ebr.word += 8;
        self.ebr.left -= 1;
        if self.ebr.left == 0 {
            self.state = State::Command;
            if self.ebr.check {
                self.check(After::Command);
            }
        }
        Step::More
    }
}

impl Unpacker {
    /// A byte is `0` for a zero, `100xxx` for a byte with the single bit `xxx`, `101xxx` for one of the dictionary, or
    /// `11xxxxxxxx` for any other.
    fn feed(&mut self, byte: u8, dictionary: &[u8; 8], limit: usize, out: &mut Vec<u8>) {
        self.bits = self.bits << 8 | u32::from(byte);
        self.count += 8;
        while self.count > 0 && out.len() < limit {
            let top = |bits: u32, count: u32, take: u32| bits >> (count - take) & ((1 << take) - 1);
            let (value, used) = if top(self.bits, self.count, 1) == 0 {
                (0, 1)
            } else if self.count < 2 {
                return;
            } else if top(self.bits, self.count, 2) == 0b11 {
                if self.count < 10 {
                    return;
                }
                ((top(self.bits, self.count, 10) & 0xFF) as u8, 10)
            } else {
                if self.count < 6 {
                    return;
                }
                let index = top(self.bits, self.count, 6);
                (if index & 8 == 0 { 1 << (index & 7) } else { dictionary[(index & 7) as usize] }, 6)
            };
            self.count -= used;
            out.push(value);
        }
    }
}

/// Bytes behind a command of a bitstream, 0 for a command that does not belong there.
fn operands(command: u8) -> usize {
    match command {
        command::LSC_RESET_CRC
        | command::LSC_INIT_ADDRESS
        | command::LSC_PROG_INCR_CMP
        | command::LSC_PROG_INCR_RTI
        | command::ISC_PROGRAM_SECURITY
        | command::LSC_EBR_WRITE
        | command::ISC_PROGRAM_DONE
        | command::SPI_MODE => 3,
        command::VERIFY_ID
        | command::LSC_PROG_CNTRL0
        | command::LSC_WRITE_ADDRESS
        | command::LSC_PROG_SED_CRC
        | command::ISC_PROGRAM_USERCODE
        | command::LSC_EBR_ADDRESS
        | command::JUMP => 7,
        command::LSC_WRITE_COMP_DIC => 11,
        _ => 0,
    }
}

impl Image {
    /// Reads a `.bit` file for whichever chip it is made.
    pub fn read(file: &[u8]) -> Result<Self, Fault> {
        let start = file.windows(4).position(|bytes| bytes == PREAMBLE.to_be_bytes()).ok_or(Fault::NoPreamble)?;
        let id = file[start..].windows(8).take(64).find(|bytes| bytes[..4] == [command::VERIFY_ID, 0, 0, 0]);
        let idcode = id.map_or(0, |bytes| u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]));
        let device = database().by_idcode(idcode).ok_or(Fault::WrongChip(idcode))?;
        let mut loader = Loader::new(device);
        for byte in &file[start..] {
            match loader.take(*byte) {
                Step::Done => return Ok(loader.finish()),
                Step::Fault(fault) => return Err(fault),
                _ => {}
            }
        }
        Err(Fault::Unfinished)
    }
}
