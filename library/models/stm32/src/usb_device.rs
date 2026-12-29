//! The full-speed USB device controller with a packet memory of its own (F1: RM0008 chapter 23). What happens on the bus is `otg::wire`,
//! as for the other controller. The pull-up at D+ is a part of the board here, not of the chip.
//!
//! Left out: double-buffered and isochronous endpoints.
use crate::chip::line;
use crate::events::{NEVER, slot};
use crate::soc::Soc;
use board::{Ns, UsbFunction};
use otg::Port;
use otg::wire::{FRAME_NS, Gadget, Token};

const ENDPOINTS: usize = 8;

// EPnR
const CTR_RX: u32 = 1 << 15;
const DTOG_RX: u32 = 1 << 14;
const SETUP: u32 = 1 << 11;
const EP_TYPE: u32 = 3 << 9;
const EP_KIND: u32 = 1 << 8;
const CTR_TX: u32 = 1 << 7;
const DTOG_TX: u32 = 1 << 6;
const EA: u32 = 15;
/// Bits that change when a one is written: both STAT fields and the data toggles.
const TOGGLES: u32 = 0x7070;
const STALL: u32 = 1;
const NAK: u32 = 2;
const VALID: u32 = 3;

// CNTR and ISTR
const FRES: u32 = 1;
const PDWN: u32 = 1 << 1;
const DIR: u32 = 1 << 4;
const SOF: u32 = 1 << 9;
const RESET: u32 = 1 << 10;
const PMAOVR: u32 = 1 << 14;
const CTR: u32 = 1 << 15;
/// DADDR
const EF: u32 = 1 << 7;

/// The registers and the packet memory.
struct Device {
    endpoints: [u32; ENDPOINTS],
    cntr: u32,
    /// Everything but CTR, EP_ID and DIR, which follow from the endpoints.
    istr: u32,
    daddr: u32,
    btable: u32,
    /// 512 bytes, in halfwords.
    memory: [u16; 256],
    /// D+ is pulled up on the board and reaches a computer.
    is_pulled: bool,
    /// The computer sends frames since then.
    frames_from: Option<Ns>,
    frames_seen: u64,
}

pub(crate) struct UsbDevice {
    port: Port<Device>,
}

/// Where a transfer direction has its two bits of state.
#[derive(Clone, Copy)]
enum Side {
    Tx = 4,
    Rx = 12,
}

impl Device {
    fn new() -> Self {
        Self {
            endpoints: [0; ENDPOINTS],
            cntr: FRES | PDWN,
            istr: 0,
            daddr: 0,
            btable: 0,
            memory: [0; 256],
            is_pulled: false,
            frames_from: None,
            frames_seen: 0,
        }
    }
    fn state(&self, index: usize, side: Side) -> u32 {
        self.endpoints[index] >> side as u32 & 3
    }
    fn set_state(&mut self, index: usize, side: Side, state: u32) {
        let shift = side as u32;
        self.endpoints[index] = self.endpoints[index] & !(3 << shift) | state << shift;
    }
    /// The register that answers for endpoint `n` in this direction.
    fn find(&self, n: usize, side: Side) -> Option<usize> {
        (0..ENDPOINTS).find(|i| (self.endpoints[*i] & EA) as usize == n && self.state(*i, side) != 0)
    }
    /// A halfword of the buffer table: start and count for sending, start and count for receiving.
    fn table(&self, index: usize, field: u32) -> usize {
        ((self.btable / 2 + index as u32 * 4 + field) % 256) as usize
    }
    fn is_listening(&self) -> bool {
        self.cntr & (FRES | PDWN) == 0 && self.daddr & EF != 0
    }
    fn token(&self, n: usize, side: Side, len: usize) -> Token {
        let Some(index) = self.find(n, side).filter(|_| self.is_listening()) else { return Token::Silent };
        match self.state(index, side) {
            STALL => Token::Stall,
            VALID => Token::Data(len),
            _ => Token::Nak,
        }
    }
    /// Bytes that fit into the receive buffer (BL_SIZE and NUM_BLOCK, RM0008 table 177).
    fn room(&self, index: usize) -> usize {
        let count = usize::from(self.memory[self.table(index, 3)]);
        let blocks = count >> 10 & 31;
        if count >> 15 != 0 { (blocks + 1) * 32 } else { blocks * 2 }
    }
    fn store(&mut self, index: usize, packet: &[u8]) {
        let start = usize::from(self.memory[self.table(index, 2)]) / 2;
        let room = self.room(index);
        if packet.len() > room {
            self.istr |= PMAOVR;
        }
        for (n, pair) in packet[..packet.len().min(room)].chunks(2).enumerate() {
            self.memory[(start + n) % 256] = u16::from(pair[0]) | u16::from(pair.get(1).copied().unwrap_or(0)) << 8;
        }
        let count = self.table(index, 3);
        self.memory[count] = self.memory[count] & 0xFC00 | packet.len().min(room) as u16;
    }
    fn status(&self) -> u32 {
        let done = (0..ENDPOINTS).find(|i| self.endpoints[*i] & (CTR_RX | CTR_TX) != 0);
        self.istr | done.map_or(0, |index| CTR | index as u32 | if self.endpoints[index] & CTR_RX != 0 { DIR } else { 0 })
    }
    fn frame(&self, now: Ns) -> u64 {
        self.frames_from.map_or(0, |from| now.saturating_sub(from) / FRAME_NS)
    }
}

impl Gadget for Device {
    fn pulled_up(&self) -> bool {
        self.is_pulled && self.cntr & (FRES | PDWN) == 0
    }
    fn take_blink(&mut self) -> bool {
        false
    }
    fn address(&self) -> u8 {
        (self.daddr & 0x7F) as u8
    }
    /// The endpoint registers and the address go back to zero (RM0008 23.5.1), the firmware does the rest.
    fn bus_reset(&mut self) {
        self.istr |= RESET;
        (self.endpoints, self.daddr) = ([0; ENDPOINTS], 0);
        self.frames_from = None;
    }
    fn enumerated(&mut self, now: Ns) {
        (self.frames_from, self.frames_seen) = (Some(now), 0);
    }
    /// SETUP packets are taken whatever the state is, but not on top of one that nobody has read yet.
    fn setup_fits(&self) -> bool {
        self.is_listening() && self.find(0, Side::Rx).is_some_and(|index| self.endpoints[index] & CTR_RX == 0)
    }
    fn give_setup(&mut self, packet: [u8; 8]) {
        let Some(index) = self.find(0, Side::Rx) else { return };
        self.store(index, &packet);
        self.set_state(index, Side::Rx, NAK);
        self.set_state(index, Side::Tx, NAK);
        self.endpoints[index] |= CTR_RX | SETUP | DTOG_RX | DTOG_TX;
    }
    fn in_token(&self, n: usize) -> Token {
        let len = self.find(n, Side::Tx).map_or(0, |index| self.memory[self.table(index, 1)] & 0x3FF);
        self.token(n, Side::Tx, usize::from(len))
    }
    fn take_in(&mut self, n: usize, into: &mut Vec<u8>) -> (usize, bool) {
        let (Token::Data(len), Some(index)) = (self.in_token(n), self.find(n, Side::Tx)) else { return (0, false) };
        let start = usize::from(self.memory[self.table(index, 0)]);
        into.extend((start..start + len).map(|at| (self.memory[at / 2 % 256] >> (at % 2 * 8)) as u8));
        let odd = self.endpoints[index] & DTOG_TX != 0;
        self.set_state(index, Side::Tx, NAK);
        self.endpoints[index] = (self.endpoints[index] ^ DTOG_TX) | CTR_TX;
        (len, odd)
    }
    fn out_size(&self, n: usize) -> usize {
        self.find(n, Side::Rx).map_or(64, |index| self.room(index)).clamp(1, 64)
    }
    fn expects_odd(&self, n: usize) -> bool {
        self.find(n, Side::Rx).is_some_and(|index| self.endpoints[index] & DTOG_RX != 0)
    }
    fn out_token(&self, n: usize, len: usize) -> Token {
        self.token(n, Side::Rx, len)
    }
    fn give_out(&mut self, n: usize, packet: &[u8], odd: bool) {
        let Some(index) = self.find(n, Side::Rx) else { return };
        if n != 0 && odd != self.expects_odd(n) {
            return; // the device has this packet already
        }
        self.store(index, packet);
        self.set_state(index, Side::Rx, NAK);
        self.endpoints[index] = (self.endpoints[index] & !SETUP ^ DTOG_RX) | CTR_RX;
    }
    fn follow_bus(&mut self, now: Ns, _driven: bool) {
        let frame = self.frame(now);
        if frame != self.frames_seen {
            self.frames_seen = frame;
            self.istr |= SOF;
        }
    }
    fn next_event(&self) -> Option<Ns> {
        self.frames_from.filter(|_| self.cntr & SOF != 0).map(|from| from + (self.frames_seen + 1) * FRAME_NS)
    }
}

impl UsbDevice {
    pub fn new() -> Self {
        Self { port: Port::new(Device::new()) }
    }
    pub fn reset(&mut self) {
        let device = &mut self.port.device;
        *device = Device { memory: device.memory, is_pulled: device.is_pulled, ..Device::new() };
        self.port.settle();
    }
    /// D+ is pulled up on the board, and both lines reach a computer.
    pub fn set_cable(&mut self, connected: bool) {
        self.port.device.is_pulled = connected;
        self.port.set_cable(connected);
        self.port.wake();
    }
    pub fn is_pulled(&self) -> bool {
        self.port.device.pulled_up()
    }
    pub fn is_configured(&self) -> bool {
        self.port.is_configured()
    }
    pub fn at(&mut self, now: Ns) -> &mut dyn UsbFunction {
        self.port.at(now)
    }
    fn irq(&self) -> bool {
        self.port.device.status() & self.port.device.cntr & 0xFF00 != 0 && self.port.device.cntr & FRES == 0
    }

    /// On the F1 the memory is 16 bits wide and shows up in every other halfword.
    pub fn memory_read(&self, address: u32) -> u32 {
        u32::from(self.port.device.memory[(address >> 2 & 0xFF) as usize])
    }
    pub fn memory_write(&mut self, address: u32, value: u32) {
        self.port.device.memory[(address >> 2 & 0xFF) as usize] = value as u16;
    }
}

impl Soc {
    pub(crate) fn usb_device_event(&mut self) {
        let now = self.ns();
        self.usb_device.port.tick(now);
    }

    /// Next event and interrupt of this controller.
    pub(crate) fn usb_device_schedule(&mut self) {
        let at = self.usb_device.port.next_event().map_or(NEVER, |ns| self.clock.cycles_at(ns));
        self.events.set(slot::USB, at);
        let on = self.usb_device.irq();
        self.set_irq(line::USB, on);
    }

    pub(crate) fn usb_device_read(&mut self, offset: u32) -> u32 {
        let now = self.ns();
        let d = &self.usb_device.port.device;
        match offset {
            0x00..=0x1C => d.endpoints[(offset / 4) as usize],
            0x40 => d.cntr,
            0x44 => d.status(),
            // both lines rest as in J state: D+ high
            0x48 => (d.frame(now) as u32 & 0x7FF) | 1 << 15,
            0x4C => d.daddr,
            0x50 => d.btable,
            _ => 0,
        }
    }

    pub(crate) fn usb_device_write(&mut self, offset: u32, value: u32) {
        let now = self.ns();
        let d = &mut self.usb_device.port.at(now).device;
        match offset {
            0x00..=0x1C => {
                let endpoint = &mut d.endpoints[(offset / 4) as usize];
                let flags = *endpoint & value & (CTR_RX | CTR_TX); // cleared by writing zero
                let plain = value & (EP_TYPE | EP_KIND | EA);
                *endpoint = flags | *endpoint & SETUP | (*endpoint ^ value) & TOGGLES | plain;
                let is_bulk = value & EP_TYPE == 0;
                if is_bulk && value & EP_KIND != 0 || value & EP_TYPE == 2 << 9 {
                    self.report_feature(crate::chip::Unit::UsbDevice, "double-buffered and isochronous endpoints");
                }
            }
            0x40 => {
                d.cntr = value & 0xFF1F;
                if value & FRES != 0 {
                    // the reset of the block shows up as a reset of the bus as well (RM0008 23.5.2)
                    (d.endpoints, d.daddr, d.istr) = ([0; ENDPOINTS], 0, RESET);
                }
            }
            0x44 => d.istr &= value,
            0x4C => d.daddr = value & 0xFF,
            0x50 => d.btable = value & 0xFFF8,
            _ => {}
        }
        self.usb_device.port.settle();
        self.schedule_usb();
    }
}
