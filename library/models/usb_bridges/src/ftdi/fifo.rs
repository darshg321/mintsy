//! The buffers between USB and a channel, and when a packet goes to the computer: as soon as it is full, when the
//! latency timer runs out, or when the channel asks for it. Every packet starts with two status bytes.
use board::{Ctx, Ns};
use std::collections::VecDeque;

const MS: Ns = 1_000_000;
/// FT2232H datasheet, 4.1: "The default is 16ms".
const LATENCY: u8 = 16;
/// Status bytes in front of the data of every packet.
const STATUS: usize = 2;

pub(super) struct Fifo {
    pub to_chip: VecDeque<u8>,
    pub to_host: VecDeque<u8>,
    chip_size: usize,
    host_size: usize,
    /// Of a USB packet: 512 at high speed, 64 at full speed.
    packet: usize,
    pub latency: u8,
    /// Send what is there, even if it is nothing but status.
    pub flush: bool,
    /// When the last packet left, for the latency timer.
    since: Ns,
    /// The computer took a packet, or asked in vain, since the part last had its turn.
    sent: bool,
    asked: bool,
    armed: bool,
}

impl Fifo {
    pub fn new(chip_size: usize, host_size: usize, packet: usize) -> Self {
        Self {
            to_chip: VecDeque::with_capacity(chip_size),
            to_host: VecDeque::with_capacity(host_size),
            chip_size,
            host_size,
            packet: packet.max(8),
            latency: LATENCY,
            flush: false,
            since: 0,
            sent: false,
            asked: false,
            armed: false,
        }
    }
    /// After a USB reset or a power cut.
    pub fn reset(&mut self) {
        *self = Self::new(self.chip_size, self.host_size, self.packet);
    }

    pub fn room(&self) -> usize {
        self.host_size.saturating_sub(self.to_host.len())
    }
    /// Data for the computer. False when there is no room.
    pub fn push(&mut self, byte: u8) -> bool {
        let fits = self.room() > 0;
        if fits {
            self.to_host.push_back(byte);
        }
        fits
    }
    /// Payload of a full packet.
    pub fn payload(&self) -> usize {
        self.packet - STATUS
    }

    /// Whole packets are taken or refused, as on the bus.
    pub fn bulk_out(&mut self, data: &[u8]) -> usize {
        let room = self.chip_size.saturating_sub(self.to_chip.len());
        let taken = if data.len() <= room { data.len() } else { room - room % self.packet };
        self.to_chip.extend(&data[..taken]);
        taken
    }

    /// There is a packet to take.
    pub fn is_due(&self) -> bool {
        self.flush || self.to_host.len() >= self.payload()
    }
    pub fn asked_in_vain(&mut self) {
        self.asked = true;
    }

    /// Packets, one after the other, until a short one ends the transfer or the computer has what it asked for.
    pub fn bulk_in(&mut self, limit: usize, status: [u8; 2]) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        while self.is_due() {
            let space = (limit - out.len()).min(self.packet);
            if space < STATUS || (space < self.packet && !out.is_empty()) {
                break;
            }
            let count = self.to_host.len().min(space - STATUS);
            out.extend(status);
            out.extend(self.to_host.drain(..count));
            if count < self.payload() {
                self.flush = self.flush && !self.to_host.is_empty();
                break;
            }
        }
        self.sent |= !out.is_empty();
        (!out.is_empty()).then_some(out)
    }

    /// The computer was here: look after the latency timer, which has this token.
    pub fn follow_host(&mut self, ctx: &mut Ctx, token: u32) {
        let now = ctx.now();
        if std::mem::take(&mut self.sent) {
            self.since = now;
            if std::mem::take(&mut self.armed) {
                ctx.cancel(token);
            }
        }
        if std::mem::take(&mut self.asked) && !self.armed && !self.flush {
            let due = self.since + Ns::from(self.latency.max(1)) * MS;
            if due <= now {
                self.flush = true;
            } else {
                self.armed = true;
                ctx.after(due - now, token);
            }
        }
    }
    pub fn on_latency(&mut self) {
        (self.armed, self.flush) = (false, true);
    }
}
