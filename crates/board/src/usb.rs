//! USB between two parts of a board: a host controller chip and whatever is plugged into its port, one transaction at a
//! time. (A computer talks to the devices on the board in whole transfers instead, see `UsbFunction`.)
use crate::bus::joined;
use crate::{Ctx, Fabric, Ns, PartId, PinId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsbToken {
    Setup,
    Out,
    In,
}

/// A token from the host, with its data packet for SETUP and OUT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsbPacket {
    pub token: UsbToken,
    pub address: u8,
    pub endpoint: u8,
    /// DATA1 rather than DATA0.
    pub toggle: bool,
    pub data: Vec<u8>,
    /// Sent at 1.5 Mbit/s. A device only understands its own speed.
    pub low_speed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsbReply {
    /// To an IN token. The host's ACK is taken for granted.
    Data {
        toggle: bool,
        data: Vec<u8>,
    },
    Ack,
    Nak,
    Stall,
    /// Nothing within the turn-around time.
    Silence,
}

/// A USB device that a host on the board can talk to. It shows itself and its speed by its pull-up resistor on D+ or D-.
pub trait UsbDevice {
    /// D+, D-. Packets arrive only if both reach the host's pins the right way round, and the part is powered.
    fn lines(&self) -> [PinId; 2];
    /// The host held both lines low for more than 10 ms.
    fn bus_reset(&mut self, ctx: &mut Ctx);
    fn transaction(&mut self, ctx: &mut Ctx, packet: &UsbPacket) -> UsbReply;
}

impl UsbPacket {
    /// Time on the wire: packets of figures 8-5 to 8-11 of the USB 2.0 specification with their gaps, or the 18 bit times
    /// a host waits for an answer (7.1.19). Stuffed bits are left out.
    pub fn duration(&self, reply: &UsbReply) -> Ns {
        const TOKEN: usize = 35;
        const DATA: usize = 35;
        const HANDSHAKE: usize = 19;
        const GAP: usize = 7;
        let out = if self.token == UsbToken::In { 0 } else { GAP + DATA + 8 * self.data.len() };
        let back = match reply {
            UsbReply::Data { data, .. } => GAP + DATA + 8 * data.len() + GAP + HANDSHAKE,
            UsbReply::Silence => 18,
            UsbReply::Ack | UsbReply::Nak | UsbReply::Stall => GAP + HANDSHAKE,
        };
        let bits = (TOKEN + out + back) as Ns;
        if self.low_speed { bits * 2_000 / 3 } else { bits * 1_000 / 12 }
    }
}

impl Fabric {
    /// The powered device whose D+ and D- are on these two lines of a host.
    fn usb_device_at(&mut self, lines: [PinId; 2]) -> Option<usize> {
        let [plus, minus] = lines.map(|pin| self.core.signal(pin));
        for index in self.core.paths.signal_pins.range(plus) {
            let part = self.core.pins[self.core.paths.signal_pins.at(index) as usize].part.0 as usize;
            if !self.core.part_info[part].powered {
                continue;
            }
            let device = self.parts[part].as_mut().and_then(|part| part.usb_device());
            let Some(own) = device.map(|device| device.lines().map(|pin| self.core.signal(pin))) else { continue };
            if joined(own[0], plus) && joined(own[1], minus) {
                return Some(part);
            }
        }
        None
    }
    /// One transaction of a USB host on this board, for processors with a host controller. Chips use `Ctx::usb_packet`.
    pub fn usb_transaction(&mut self, lines: [PinId; 2], packet: &UsbPacket) -> UsbReply {
        let mut reply = UsbReply::Silence;
        if let Some(index) = self.usb_device_at(lines) {
            let ctx = &mut Ctx { core: &mut self.core, part: PartId(index as u32) };
            if let Some(device) = self.parts[index].as_mut().and_then(|part| part.usb_device()) {
                reply = device.transaction(ctx, packet);
            }
        }
        reply
    }
    /// The bus reset of a USB host on these two lines is over.
    pub fn usb_reset(&mut self, lines: [PinId; 2]) {
        if let Some(index) = self.usb_device_at(lines) {
            let ctx = &mut Ctx { core: &mut self.core, part: PartId(index as u32) };
            if let Some(device) = self.parts[index].as_mut().and_then(|part| part.usb_device()) {
                device.bus_reset(ctx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transactions_take_their_time() {
        let packet =
            |token, bytes| UsbPacket { token, address: 0, endpoint: 0, toggle: false, data: vec![0; bytes], low_speed: false };
        // a SETUP at full speed: token, eight bytes of data and handshake are about 11 us
        let setup = packet(UsbToken::Setup, 8).duration(&UsbReply::Ack);
        assert!((10_000..15_000).contains(&setup), "{setup}");
        // table 5-9: at most 19 bulk packets of 64 bytes fit into a frame of 1 ms
        let bulk = packet(UsbToken::In, 0).duration(&UsbReply::Data { toggle: true, data: vec![0; 64] });
        assert!((18..=20).contains(&(1_000_000 / bulk)), "{bulk}");
        let slow = UsbPacket { low_speed: true, ..packet(UsbToken::In, 0) };
        assert!(slow.duration(&UsbReply::Nak).abs_diff(8 * packet(UsbToken::In, 0).duration(&UsbReply::Nak)) < 10);
    }
}
