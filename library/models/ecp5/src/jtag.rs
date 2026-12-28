//! The test access port (IEEE 1149.1) with Lattice's commands for the configuration memory and for the flash behind it
//! (FPGA-TN-02039, section 6 and appendix; the order in which openFPGALoader and ecpprog use them).
use crate::bitstream::command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Reset,
    Idle,
    SelectDr,
    CaptureDr,
    ShiftDr,
    Exit1Dr,
    PauseDr,
    Exit2Dr,
    UpdateDr,
    SelectIr,
    CaptureIr,
    ShiftIr,
    Exit1Ir,
    PauseIr,
    Exit2Ir,
    UpdateIr,
}

impl State {
    fn next(self, tms: bool) -> Self {
        let (low, high) = match self {
            Self::Reset => (Self::Idle, Self::Reset),
            Self::Idle | Self::UpdateDr | Self::UpdateIr => (Self::Idle, Self::SelectDr),
            Self::SelectDr => (Self::CaptureDr, Self::SelectIr),
            Self::CaptureDr | Self::ShiftDr => (Self::ShiftDr, Self::Exit1Dr),
            Self::Exit1Dr => (Self::PauseDr, Self::UpdateDr),
            Self::PauseDr => (Self::PauseDr, Self::Exit2Dr),
            Self::Exit2Dr => (Self::ShiftDr, Self::UpdateDr),
            Self::SelectIr => (Self::CaptureIr, Self::Reset),
            Self::CaptureIr | Self::ShiftIr => (Self::ShiftIr, Self::Exit1Ir),
            Self::Exit1Ir => (Self::PauseIr, Self::UpdateIr),
            Self::PauseIr => (Self::PauseIr, Self::Exit2Ir),
            Self::Exit2Ir => (Self::ShiftIr, Self::UpdateIr),
        };
        if tms { high } else { low }
    }
}

/// Instructions that are only for JTAG: the two registers of a design (`JTAGG`).
pub const USER1: u8 = 0x32;
pub const USER2: u8 = 0x38;
const BYPASS: u8 = 0xFF;
const INSTRUCTION_BITS: u32 = 8;

/// What the tap wants from the chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Request {
    /// An instruction took effect, or a register was written: its operand, lowest bit first.
    Command(u8),
    Operand(u8, u32),
    /// A byte of a bitstream, as it stands in the file.
    Byte(u8),
    /// The flash is selected, gets a bit, or is let go.
    FlashSelect(bool),
    FlashBit(bool),
}

/// Levels at the outputs of `JTAGG`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UserPort {
    pub shift: bool,
    pub update: bool,
    pub reset_n: bool,
    pub chosen: [bool; 2],
    pub idle: [bool; 2],
}

pub struct Tap {
    state: State,
    instruction: u8,
    shift: u64,
    count: u32,
    /// Bits for the bitstream or the flash.
    byte: u8,
    bits: u32,
    /// Register that comes out during a data scan.
    out: u32,
}

impl Default for Tap {
    fn default() -> Self {
        Self { state: State::Reset, instruction: command::READ_ID, shift: 0, count: 0, byte: 0, bits: 0, out: 0 }
    }
}

impl Tap {
    pub fn instruction(&self) -> u8 {
        self.instruction
    }
    pub fn is_active(&self) -> bool {
        !matches!(self.state, State::Reset | State::Idle)
    }
    fn is_flash(&self) -> bool {
        self.instruction == command::LSC_BACKGROUND_SPI
    }

    /// A rising edge of TCK. `register` is what a data scan reads.
    pub fn rise(&mut self, tms: bool, tdi: bool, register: impl Fn(u8) -> u32) -> Option<Request> {
        let before = self.state;
        self.state = before.next(tms);
        let mut request = None;
        match before {
            State::ShiftIr => self.shift = self.shift >> 1 | u64::from(tdi) << (INSTRUCTION_BITS - 1),
            State::ShiftDr => {
                match self.instruction {
                    command::LSC_BITSTREAM_BURST => {
                        // the highest bit of each byte comes first
                        self.byte = self.byte << 1 | u8::from(tdi);
                        self.bits += 1;
                        if self.bits == 8 {
                            self.bits = 0;
                            request = Some(Request::Byte(self.byte));
                        }
                    }
                    command::LSC_BACKGROUND_SPI => request = Some(Request::FlashBit(tdi)),
                    _ => {}
                }
                if self.count < 32 {
                    self.shift |= u64::from(tdi) << self.count;
                }
                self.count += 1;
                self.out = self.out >> 1 | u32::from(tdi) << 31;
            }
            _ => {}
        }
        match self.state {
            State::Reset => self.instruction = command::READ_ID,
            // "captures 01 in the lowest bits" (IEEE 1149.1, section 7.1.1)
            State::CaptureIr => self.shift = 1,
            State::CaptureDr => {
                (self.shift, self.count, self.bits) = (0, 0, 0);
                self.out = register(self.instruction);
                if self.is_flash() {
                    return Some(Request::FlashSelect(true));
                }
            }
            State::UpdateIr => {
                self.instruction = self.shift as u8;
                return Some(Request::Command(self.instruction));
            }
            State::UpdateDr if self.is_flash() => return Some(Request::FlashSelect(false)),
            State::UpdateDr => return Some(Request::Operand(self.instruction, self.shift as u32)),
            _ => {}
        }
        request
    }
    /// The level of TDO after a falling edge of TCK, `None` when it is released. `flash` is the data output of the flash,
    /// `user` those of the design's registers.
    pub fn output(&self, flash: bool, user: [bool; 2]) -> Option<bool> {
        match self.state {
            State::ShiftIr => Some(self.shift & 1 == 1),
            State::ShiftDr => Some(match self.instruction {
                command::LSC_BACKGROUND_SPI => flash,
                USER1 => user[0],
                USER2 => user[1],
                // one bit of delay
                BYPASS => self.out >> 31 & 1 == 1 && self.count > 0,
                _ => self.out & 1 == 1,
            }),
            _ => None,
        }
    }
    pub fn user(&self) -> UserPort {
        let chosen = [self.instruction == USER1, self.instruction == USER2];
        let is = |state: State| self.state == state;
        UserPort {
            shift: is(State::ShiftDr),
            update: is(State::UpdateDr),
            reset_n: !is(State::Reset),
            chosen: chosen.map(|chosen| chosen && (is(State::CaptureDr) || is(State::ShiftDr))),
            idle: chosen.map(|chosen| chosen && is(State::Idle)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shifts bits through TDI and gives what came out of TDO, as a programming tool does.
    fn scan(tap: &mut Tap, bits: &[bool], requests: &mut Vec<Request>) -> Vec<bool> {
        let mut out = Vec::new();
        for (index, bit) in bits.iter().enumerate() {
            out.push(tap.output(false, [false; 2]).unwrap());
            requests.extend(tap.rise(index + 1 == bits.len(), *bit, |_| 0x4111_1043));
        }
        out
    }
    fn walk(tap: &mut Tap, path: &[u8], requests: &mut Vec<Request>) {
        for tms in path {
            requests.extend(tap.rise(*tms == 1, false, |_| 0x4111_1043));
        }
    }

    #[test]
    fn reads_the_idcode_after_a_reset_and_takes_an_instruction() {
        let (mut tap, mut requests) = (Tap::default(), Vec::new());
        walk(&mut tap, &[1, 1, 1, 1, 1, 0, 1, 0, 0], &mut requests);
        let bits = scan(&mut tap, &[false; 32], &mut requests);
        assert_eq!(bits.iter().rev().fold(0_u32, |word, bit| word << 1 | u32::from(*bit)), 0x4111_1043);
        requests.clear();
        // Exit1-DR to Shift-IR
        walk(&mut tap, &[1, 1, 1, 0, 0], &mut requests);
        requests.clear();
        let command: Vec<bool> = (0..8).map(|bit| 0xC6 >> bit & 1 == 1).collect();
        let bits = scan(&mut tap, &command, &mut requests);
        assert!(bits[0] && !bits[1]);
        walk(&mut tap, &[1, 0], &mut requests);
        assert_eq!(requests, [Request::Command(0xC6)]);
        assert_eq!(tap.instruction(), 0xC6);
    }
}
