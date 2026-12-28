//! The one-wire interface: datagrams that begin with a byte from which the chip measures the speed, and end with a checksum.
use board::{Ctx, Level, Ns, PinId};
use std::collections::VecDeque;

const NIBBLE: u8 = 0x05;
/// Address of the answers.
pub const MASTER: u8 = 0xFF;
/// Section 4.1.1: a longer pause between the start bits of two bytes ends a datagram, and after an error the line has to be idle
/// for so long. In bits.
const PAUSE: u64 = 63;
const RECOVERY: u64 = 12;
/// The slowest speed that is permissible.
const SLOWEST_BIT: Ns = 1_000_000_000 / 9_000;
const EDGES: usize = 12;

/// CRC8-ATM over the bytes with the lowest bit first, section 4.2.
pub fn checksum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |crc, byte| {
        (0..8).fold(crc, |crc: u8, bit| {
            let feedback = crc >> 7 ^ (byte >> bit & 1);
            crc << 1 ^ if feedback == 1 { 0x07 } else { 0 }
        })
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Datagram {
    Read { address: u8, register: u8 },
    Write { address: u8, register: u8, value: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    Whole(Datagram),
    WrongChecksum,
    NotUnderstood,
}

/// Takes in the edges of the line.
#[derive(Default)]
pub struct Receiver {
    /// Length of a bit, 0 until the first byte has told it.
    pub bit: Ns,
    /// The start edge of the byte under way, and its later edges, as time since then.
    start: Option<Ns>,
    edges: [Ns; EDGES],
    count: usize,
    bytes: [u8; 8],
    got: usize,
    last_start: Ns,
    /// After an error it waits for silence.
    deaf: bool,
    last_edge: Ns,
}

impl Receiver {
    /// A level change. The answer is how long to wait until `byte` is due.
    pub fn edge(&mut self, ctx: &Ctx, level: Level) -> Option<Ns> {
        let at = ctx.at();
        let idle = at.saturating_sub(std::mem::replace(&mut self.last_edge, at));
        let falls = level == Level::Low;
        if let Some(start) = self.start {
            if self.count < EDGES {
                self.edges[self.count] = at.saturating_sub(start);
                self.count += 1;
            }
            // the third falling edge ends the sync nibble 1010
            if self.got == 0 && self.count == 4 {
                self.bit = (self.edges[3] / 4).max(1);
                return Some((start + self.bit * 19 / 2).saturating_sub(ctx.now()));
            }
            return None;
        }
        if !falls || self.deaf && idle < self.bit.max(1) * RECOVERY {
            return None;
        }
        self.deaf = false;
        if self.got > 0 && at.saturating_sub(self.last_start) > self.bit * PAUSE {
            self.got = 0;
        }
        (self.start, self.count, self.last_start) = (Some(at), 0, at);
        // of the first byte the length is not known yet: after so long something else must have come
        let bit = if self.got == 0 { SLOWEST_BIT } else { self.bit };
        Some((at + bit * 19 / 2).saturating_sub(ctx.now()))
    }
    /// The stop bit of a byte should have come.
    pub fn byte(&mut self, now: Ns) -> Option<Heard> {
        let start = self.start?;
        let synced = self.got > 0 || self.count >= 4;
        if now < start + if synced { self.bit } else { SLOWEST_BIT } * 19 / 2 {
            return None; // planned for another byte, or before the speed was known
        }
        let high = |half_bits: Ns| {
            let time = self.bit * half_bits / 2;
            self.edges[..self.count].iter().take_while(|edge| **edge <= time).count() % 2 == 1
        };
        let value = (0..8).fold(0, |value, bit| value | u8::from(high(2 * bit + 3)) << bit);
        let fits = synced && !high(1) && high(19);
        self.start = None;
        if !fits || self.got == 0 && value & 0x0F != NIBBLE {
            return Some(self.fail(Heard::NotUnderstood));
        }
        self.bytes[self.got] = value;
        self.got += 1;
        let length = if self.bytes[2] & 0x80 != 0 { 8 } else { 4 };
        if self.got < 4 || self.got < length {
            return None;
        }
        self.got = 0;
        if checksum(&self.bytes[..length - 1]) != self.bytes[length - 1] {
            return Some(self.fail(Heard::WrongChecksum));
        }
        let [_, address, register, a, b, c, d, _] = self.bytes;
        Some(Heard::Whole(if length == 8 {
            Datagram::Write { address, register: register & 0x7F, value: u32::from_be_bytes([a, b, c, d]) }
        } else {
            Datagram::Read { address, register }
        }))
    }
    fn fail(&mut self, why: Heard) -> Heard {
        (self.got, self.deaf) = (0, true);
        why
    }
}

/// Puts an answer on the wire, bit by bit, because whoever reads it may do so with a plain pin.
#[derive(Default)]
pub struct Answer {
    /// Level and duration in bits. The last one lets go.
    runs: VecDeque<(bool, Ns)>,
    bit: Ns,
}

impl Answer {
    pub fn is_sending(&self) -> bool {
        !self.runs.is_empty()
    }
    /// Returns how long to wait until the first call of `next`: section 5.1, SENDDELAY.
    pub fn start(&mut self, register: u8, value: u32, bit: Ns, send_delay: u32) -> Ns {
        let mut bytes = [NIBBLE, MASTER, register, 0, 0, 0, 0, 0];
        bytes[3..7].copy_from_slice(&value.to_be_bytes());
        bytes[7] = checksum(&bytes[..7]);
        (self.bit, self.runs) = (bit, VecDeque::new());
        let bits = bytes.iter().flat_map(|byte| {
            std::iter::once(false).chain((0..8).map(move |bit| byte >> bit & 1 == 1)).chain(std::iter::once(true))
        });
        for high in bits {
            match self.runs.back_mut() {
                Some((last, count)) if *last == high => *count += 1,
                _ => self.runs.push_back((high, 1)),
            }
        }
        // the output is switched off four bits after the last stop bit
        if let Some((_, count)) = self.runs.back_mut() {
            *count += 4;
        }
        bit * 8 * Ns::from(send_delay | 1)
    }
    /// The next stretch: its level, and for how long. `None` when all is over.
    pub fn next(&mut self) -> Option<(bool, Ns)> {
        self.runs.pop_front().map(|(high, bits)| (high, bits * self.bit))
    }
}

/// Lets the master's line rest high, as `PDN_UART` demands while nothing is sent.
pub fn is_idle(ctx: &Ctx, pin: Option<PinId>) -> bool {
    pin.is_none_or(|pin| ctx.level(pin) != Level::Low)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checksums of datagrams that Marlin's driver library sends and that the maker's calculation sheet gives.
    #[test]
    fn the_checksum_is_crc8_atm_with_the_low_bit_first() {
        // the check value of CRC-8 (polynomial 07, initial value 0) for "123456789" is F4, with the highest bit first
        let mirrored: Vec<u8> = b"123456789".iter().map(|byte| byte.reverse_bits()).collect();
        assert_eq!(checksum(&mirrored), 0xF4);
        assert_eq!(checksum(&[0x05, 0x00, 0x00]), 0x48);
    }

    #[test]
    fn an_answer_is_eight_bytes_long() {
        let mut answer = Answer::default();
        assert_eq!(answer.start(0x06, 0x2100_0040, 100, 0), 800, "section 5.1: 0 and 1 are 8 bits");
        assert_eq!(answer.start(0x06, 0x2100_0040, 100, 2), 2400, "2 and 3 are 3 * 8 bits");
        let bits: Ns = std::iter::from_fn(|| answer.next()).map(|(_, time)| time / 100).sum();
        assert_eq!(bits, 84);
    }
}
