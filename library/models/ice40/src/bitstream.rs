//! The configuration file as the chip reads it, command by command.
//!
//! The commands are those of `FPGA-TN-02001` and of `icepack` and `icemulti` of Project `IceStorm`: after the
//! synchronisation word 7E AA 99 7E every command is one byte, whose low four bits say how many bytes of payload follow.
use std::fmt;

pub const SYNC: [u8; 4] = [0x7E, 0xAA, 0x99, 0x7E];

/// Why the chip would not take a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// No synchronisation word.
    NoSync,
    /// It ends in the middle, at this offset.
    Short(usize),
    UnknownCommand {
        offset: usize,
        command: u8,
        payload: u32,
    },
    /// The checksum, whose command is at this offset, does not fit the data.
    Crc {
        offset: usize,
    },
    /// Data that is not followed by two zero bytes.
    Trailer {
        offset: usize,
    },
    /// The header of a multi-image file points to nowhere.
    BadJump {
        address: u32,
    },
    /// More bits than any iCE40 has.
    TooLarge {
        offset: usize,
    },
    /// The size of the configuration memory fits no known chip.
    UnknownSize {
        width: usize,
        height: usize,
    },
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::NoSync => write!(f, "it has no synchronisation word 7E AA 99 7E, so it is no iCE40 bitstream"),
            Self::Short(at) => write!(f, "it ends after {at} bytes, in the middle of the bitstream"),
            Self::UnknownCommand { offset, command, payload } => {
                write!(f, "unknown command {command:02X} with payload {payload:X} at offset {offset}")
            }
            Self::Crc { offset } => write!(f, "the checksum at offset {offset} does not fit the data: the file is damaged"),
            Self::Trailer { offset } => write!(f, "the data before offset {offset} does not end with two zero bytes"),
            Self::BadJump { address } => write!(f, "its boot header points to address {address:06X}, where no image is"),
            Self::TooLarge { offset } => write!(f, "the memory block at offset {offset} is larger than any iCE40"),
            Self::UnknownSize { width, height } => {
                write!(f, "a configuration memory of {width} x {height} bits belongs to no known iCE40")
            }
        }
    }
}

/// Speed of the clock with which the chip reads the rest of its flash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Speed {
    #[default]
    Low,
    Medium,
    High,
}

/// One of the four banks of configuration or block memory, bit by bit.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bank {
    pub width: usize,
    pub height: usize,
    /// Row after row without padding, most significant bit first.
    bits: Vec<u8>,
}

impl Bank {
    pub fn bit(&self, x: usize, y: usize) -> bool {
        let at = y * self.width + x;
        x < self.width && self.bits.get(at / 8).is_some_and(|b| b >> (7 - at % 8) & 1 == 1)
    }
    /// The coordinates of all ones.
    pub fn ones(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let bytes = self.bits.iter().enumerate().filter(|(_, byte)| **byte != 0);
        bytes
            .flat_map(|(i, byte)| (0..8).filter(move |b| byte >> (7 - b) & 1 == 1).map(move |b| i * 8 + b))
            .map(|at| (at % self.width, at / self.width))
    }
    fn make_room(&mut self, width: usize, height: usize) {
        if self.width != width {
            *self = Self { width, ..Self::default() };
        }
        self.height = self.height.max(height);
        // one byte more, for a last byte that does not start at a byte boundary
        self.bits.resize((self.width * self.height).div_ceil(8) + 1, 0);
    }
    fn put(&mut self, at: usize, byte: u8) {
        let (index, shift) = (at / 8, at % 8);
        if let Some([first, second]) = self.bits.get_mut(index..index + 2) {
            *first = *first & !(0xFF >> shift) | byte >> shift;
            if shift > 0 {
                *second = *second & 0xFF >> shift | byte << (8 - shift);
            }
        }
    }
}

/// What a complete bitstream puts into the chip.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Bitstream {
    /// Text in front of the synchronisation word: file names and dates by `icepack`, or whatever was there.
    pub comment: String,
    pub speed: Speed,
    /// Leave the flash awake afterwards instead of sending it to deep power-down.
    pub no_sleep: bool,
    pub warm_boot: bool,
    pub cram: [Bank; 4],
    pub bram: [Bank; 4],
    /// From the first byte to the end of the wake-up command.
    pub length: usize,
}

impl Bitstream {
    /// Reads a file as a chip in slave mode would. A file with several images counts as its first complete image.
    pub fn parse(data: &[u8]) -> Result<Self, Fault> {
        let mut loader = Loader::default();
        for (index, byte) in data.iter().enumerate() {
            match loader.push(*byte) {
                Step::More => {}
                Step::Done => return Ok(loader.finish(data)),
                Step::Fault(fault) => return Err(fault),
                // a header of `icemulti`: go where it points
                Step::Jump(jump) => {
                    let offset = jump.address as usize;
                    if offset <= index || offset >= data.len() {
                        return Err(Fault::BadJump { address: jump.address });
                    }
                    return Self::parse(&data[offset..]);
                }
            }
        }
        Err(if loader.synchronised() { Fault::Short(data.len()) } else { Fault::NoSync })
    }

    /// Name of the die that has a configuration memory of this size, see `icepack.cc`.
    pub fn die(&self) -> Result<&'static str, Fault> {
        let width = self.cram.iter().map(|b| b.width).max().unwrap_or(0);
        let height = self.cram.iter().map(|b| b.height).max().unwrap_or(0);
        Ok(match (width, height) {
            (182, 80) => "384",
            (332, 144) => "1k",
            (872, 272) => "8k",
            (692, 336) => "5k",
            (692, 176) => "u4k",
            (656, 176) => "lm4k",
            _ => return Err(Fault::UnknownSize { width, height }),
        })
    }
}

/// The boot image selection at the start of a multi-image file: `icemulti`, or the "applet" of the Lattice tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Jump {
    /// CBSEL0 and CBSEL1 choose the image instead of `address`.
    pub cold_boot: bool,
    pub address: u32,
}

/// Where the chip starts to read for warm boot image `select` (S1 S0) or cold boot image (CBSEL1 CBSEL0). The first
/// header is that of a normal start, the four of the images follow, 32 bytes each (`icemulti.cc`).
pub const fn vector(select: u8) -> u32 {
    32 * (1 + select as u32 % 4)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    More,
    /// The wake-up command came.
    Done,
    /// Start over at another address of the flash.
    Jump(Jump),
    Fault(Fault),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum State {
    #[default]
    Searching,
    Command,
    Payload {
        command: u8,
        left: u8,
    },
    /// Bytes of a data block, then its two zero bytes.
    Data {
        bram: bool,
        left: usize,
    },
    Trailer {
        left: u8,
    },
    /// After wake-up, or an error: the chip listens to nothing any more.
    Stopped,
}

/// Takes a bitstream byte by byte, as it comes in over the pins.
#[derive(Debug, Clone, Default)]
pub struct Loader {
    state: State,
    window: u32,
    offset: usize,
    crc: u16,
    payload: u32,
    bank: usize,
    width: usize,
    height: usize,
    row: usize,
    /// Bits of the current block that came in.
    filled: usize,
    address: u32,
    cold_boot: bool,
    image: Bitstream,
}

/// CRC-16-CCITT, most significant bit first, started with FFFF by command 01 05 (`update_crc16` in `icepack.cc`).
fn crc16(crc: u16, byte: u8) -> u16 {
    (0..8).rev().fold(crc, |crc, bit| {
        let flip = (crc >> 15) ^ u16::from(byte >> bit & 1) == 1;
        crc << 1 ^ if flip { 0x1021 } else { 0 }
    })
}

/// The largest banks there are: 872 columns, 336 rows.
const WIDTH_MAX: usize = 1024;
const HEIGHT_MAX: usize = 1024;

impl Loader {
    pub fn synchronised(&self) -> bool {
        self.state != State::Searching
    }
    /// The speed asked for so far; it holds from the moment the command was read.
    pub fn speed(&self) -> Speed {
        self.image.speed
    }
    pub fn no_sleep(&self) -> bool {
        self.image.no_sleep
    }

    /// The finished image. `data` is what was pushed, for the comment.
    pub fn finish(&mut self, data: &[u8]) -> Bitstream {
        let mut image = std::mem::take(&mut self.image);
        image.length = self.offset;
        let sync = data.windows(4).position(|w| w == SYNC).unwrap_or(0);
        let text = data[..sync].split(|b| *b == 0 || *b == 0xFF).filter(|line| !line.is_empty());
        image.comment = text.map(String::from_utf8_lossy).collect::<Vec<_>>().join("\n");
        image
    }

    pub fn push(&mut self, byte: u8) -> Step {
        self.offset += 1;
        self.crc = crc16(self.crc, byte);
        match self.state {
            State::Searching => {
                self.window = self.window << 8 | u32::from(byte);
                if self.window == u32::from_be_bytes(SYNC) {
                    self.state = State::Command;
                }
            }
            State::Command => {
                self.payload = 0;
                self.state = State::Payload { command: byte, left: byte & 0x0F };
                if byte.is_multiple_of(16) {
                    return self.run(byte);
                }
            }
            State::Payload { command, left } => {
                self.payload = self.payload << 8 | u32::from(byte);
                self.state = State::Payload { command, left: left - 1 };
                if left == 1 {
                    return self.run(command);
                }
            }
            State::Data { bram, left } => {
                self.store(bram, byte);
                self.state = if left == 1 { State::Trailer { left: 2 } } else { State::Data { bram, left: left - 1 } };
            }
            State::Trailer { left } => {
                if byte != 0 {
                    return self.fail(Fault::Trailer { offset: self.offset - 1 });
                }
                self.state = if left == 1 { State::Command } else { State::Trailer { left: left - 1 } };
            }
            State::Stopped => {}
        }
        Step::More
    }

    fn fail(&mut self, fault: Fault) -> Step {
        self.state = State::Stopped;
        Step::Fault(fault)
    }

    fn run(&mut self, command: u8) -> Step {
        let payload = self.payload;
        let start = self.offset - 1 - usize::from(command & 0x0F);
        self.state = State::Command;
        match (command & 0xF0, payload) {
            (0x00, 0x01 | 0x03) => return self.start_block(payload == 3, start),
            (0x00, 0x05) => self.crc = 0xFFFF,
            (0x00, 0x06) => {
                self.state = State::Stopped;
                return Step::Done;
            }
            (0x00, 0x08) => {
                self.state = State::Stopped;
                return Step::Jump(Jump { cold_boot: self.cold_boot, address: self.address });
            }
            (0x10, 0..4) => self.bank = payload as usize,
            // the checksum itself is in the CRC by now, which makes it zero
            (0x20, _) if self.crc != 0 => return self.fail(Fault::Crc { offset: start }),
            (0x20, _) => {}
            // 03 is the read command of the flash, then the address
            (0x40, _) => self.address = payload & 0xFF_FFFF,
            (0x50, 0) => self.image.speed = Speed::Low,
            (0x50, 1) => self.image.speed = Speed::Medium,
            (0x50, 2) => self.image.speed = Speed::High,
            (0x60, _) => self.width = payload as usize + 1,
            (0x70, _) => self.height = payload as usize,
            (0x80, _) => self.row = payload as usize,
            (0x90, _) if payload & !0x31 == 0 => {
                self.image.no_sleep = payload & 0x01 != 0;
                self.cold_boot = payload & 0x10 != 0;
                self.image.warm_boot = payload & 0x20 != 0;
            }
            _ => return self.fail(Fault::UnknownCommand { offset: start, command, payload }),
        }
        Step::More
    }

    fn start_block(&mut self, bram: bool, offset: usize) -> Step {
        let bits = self.width * self.height;
        if self.width > WIDTH_MAX || self.row + self.height > HEIGHT_MAX {
            return self.fail(Fault::TooLarge { offset });
        }
        let bank = if bram { &mut self.image.bram[self.bank] } else { &mut self.image.cram[self.bank] };
        bank.make_room(self.width, self.row + self.height);
        self.filled = 0;
        self.state = if bits < 8 { State::Trailer { left: 2 } } else { State::Data { bram, left: bits / 8 } };
        Step::More
    }

    fn store(&mut self, bram: bool, byte: u8) {
        let bank = if bram { &mut self.image.bram[self.bank] } else { &mut self.image.cram[self.bank] };
        bank.put(self.row * self.width + self.filled, byte);
        self.filled += 8;
    }
}
