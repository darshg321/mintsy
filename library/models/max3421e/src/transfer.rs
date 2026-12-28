//! Buffers and transfers of host mode, programming guide "Programming Host Transfers".
use super::registers as r;
use board::{UsbPacket, UsbReply, UsbToken};
use std::collections::VecDeque;

pub const PACKET: usize = 64;

/// The FIFOs. Those for data are double: while the bus works on one, the CPU has the other.
#[derive(Debug, Default)]
pub struct Buffers {
    setup: [u8; 8],
    setup_at: usize,
    send: [Vec<u8>; 2],
    /// The one the CPU writes, and where.
    writing: usize,
    write_at: usize,
    /// Buffers handed over with their byte counts, oldest first.
    queued: VecDeque<(usize, usize)>,
    received: VecDeque<Vec<u8>>,
    read_at: usize,
}

impl Buffers {
    pub fn new() -> Self {
        Self { send: [vec![0; PACKET], vec![0; PACKET]], ..Self::default() }
    }
    pub fn write_setup(&mut self, value: u8) {
        self.setup[self.setup_at % 8] = value;
        self.setup_at += 1;
    }
    pub fn write_send(&mut self, value: u8) {
        if let Some(place) = self.send[self.writing].get_mut(self.write_at) {
            *place = value;
            self.write_at += 1;
        }
    }
    /// SNDBC: the bytes written so far are a packet. A count of 0 takes back a packet that has not left, with its
    /// bytes still in place: drivers use that to send it once more after a NAK.
    pub fn commit(&mut self, count: usize) {
        self.write_at = 0;
        if count == 0
            && let Some((buffer, _)) = self.queued.pop_back()
        {
            self.writing = buffer;
            return;
        }
        if self.can_send() {
            self.queued.push_back((self.writing, count.min(PACKET)));
            self.writing ^= 1;
        }
    }
    /// SNDBAVIRQ
    pub fn can_send(&self) -> bool {
        self.queued.len() < 2
    }
    pub fn received_bytes(&self) -> usize {
        self.received.front().map_or(0, Vec::len)
    }
    /// RCVDAVIRQ
    pub fn has_data(&self) -> bool {
        !self.received.is_empty()
    }
    pub fn read(&mut self) -> u8 {
        let value = self.peek();
        self.read_at += 1;
        value
    }
    pub fn peek(&self) -> u8 {
        self.received.front().and_then(|data| data.get(self.read_at)).copied().unwrap_or(0)
    }
    /// The CPU is done with a received packet.
    pub fn release(&mut self) {
        self.received.pop_front();
        self.read_at = 0;
    }
}

/// What HXFR starts, table 7.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Setup,
    In,
    Out,
    StatusIn,
    StatusOut,
}

/// Data toggles for sending and receiving.
#[derive(Debug, Clone, Copy, Default)]
pub struct Toggles {
    pub send: bool,
    pub receive: bool,
}

/// `Err` for combinations of bits that mean nothing, `None` for isochronous transfers.
pub fn kind_of(value: u8) -> Result<Option<Kind>, ()> {
    Ok(Some(match value >> 4 {
        0b0001 => Kind::Setup,
        0b0000 => Kind::In,
        0b0010 => Kind::Out,
        0b1000 => Kind::StatusIn,
        0b1010 => Kind::StatusOut,
        0b0100 | 0b0110 => return Ok(None),
        _ => return Err(()),
    }))
}

pub fn packet(kind: Kind, buffers: &mut Buffers, toggles: Toggles, address: u8, endpoint: u8, low_speed: bool) -> UsbPacket {
    buffers.setup_at = 0; // the pointers go back after every transfer
    let (token, toggle, data) = match kind {
        Kind::Setup => (UsbToken::Setup, false, buffers.setup.to_vec()),
        Kind::In | Kind::StatusIn => (UsbToken::In, false, Vec::new()),
        Kind::Out => {
            let (buffer, count) = buffers.queued.front().copied().unwrap_or((0, 0));
            (UsbToken::Out, toggles.send, buffers.send[buffer][..count].to_vec())
        }
        Kind::StatusOut => (UsbToken::Out, true, Vec::new()),
    };
    UsbPacket { token, address, endpoint, toggle, data, low_speed }
}

/// The result code. Takes data in, frees what was sent and moves the toggles along.
pub fn conclude(kind: Kind, reply: UsbReply, buffers: &mut Buffers, toggles: &mut Toggles) -> u8 {
    match (kind, reply) {
        (_, UsbReply::Silence) => r::HR_TIMEOUT,
        (_, UsbReply::Nak) => r::HR_NAK,
        (_, UsbReply::Stall) => r::HR_STALL,
        (Kind::Setup | Kind::StatusOut, UsbReply::Ack) => r::HR_SUCCESS,
        (Kind::Out, UsbReply::Ack) => {
            buffers.queued.pop_front();
            toggles.send = !toggles.send;
            r::HR_SUCCESS
        }
        (Kind::In, UsbReply::Data { data, .. }) if data.len() > PACKET => r::HR_BABBLE,
        (Kind::In, UsbReply::Data { toggle, data }) => {
            // the host still acknowledges it, so that the device moves on
            if toggle != toggles.receive || buffers.received.len() == 2 {
                return r::HR_TOGGLE;
            }
            toggles.receive = !toggles.receive;
            buffers.received.push_back(data);
            r::HR_SUCCESS
        }
        (Kind::StatusIn, UsbReply::Data { data, .. }) if !data.is_empty() => r::HR_BAD_COUNT,
        (Kind::StatusIn, UsbReply::Data { toggle, .. }) => {
            if toggle {
                r::HR_SUCCESS
            } else {
                r::HR_TOGGLE
            }
        }
        _ => r::HR_WRONG_PID,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_packet_can_be_taken_back_after_a_nak() {
        let mut buffers = Buffers::new();
        let mut toggles = Toggles::default();
        for byte in 1..4 {
            buffers.write_send(byte);
        }
        buffers.commit(3);
        assert!(buffers.can_send(), "the second buffer is free");
        let sent = packet(Kind::Out, &mut buffers, toggles, 1, 2, false);
        assert_eq!((sent.data.as_slice(), sent.toggle), (&[1, 2, 3][..], false));
        assert_eq!(conclude(Kind::Out, UsbReply::Nak, &mut buffers, &mut toggles), r::HR_NAK);
        // Linux, max3421-hcd.c: count 0, the first byte again, the count again
        buffers.commit(0);
        buffers.write_send(1);
        buffers.commit(3);
        let sent = packet(Kind::Out, &mut buffers, toggles, 1, 2, false);
        assert_eq!(sent.data, [1, 2, 3]);
        assert_eq!(conclude(Kind::Out, UsbReply::Ack, &mut buffers, &mut toggles), r::HR_SUCCESS);
        assert!(toggles.send && buffers.queued.is_empty());
        buffers.commit(0);
        assert!(packet(Kind::Out, &mut buffers, toggles, 1, 2, false).data.is_empty(), "an empty packet");
    }
}
