//! The USB controller as a device (4.1 of the datasheet). What the computer does is `otg::wire`, the same as for the other chips.
//! As a host it is not simulated, which is reported.
//!
//! The firmware puts packets into a memory of 4 KB and gives them to the controller with one control word per endpoint and
//! direction.
use crate::clocks;
use crate::soc::{Soc, slot};
use crate::time::NEVER;
use board::{Control, Kind, Level, Ns, Severity, UsbFunction};
use otg::wire::{FRAME_NS, Gadget, MAX_PACKET, Token, Wire};

/// 3 ms without traffic (USB 2.0, 7.1.7.6).
const SUSPEND_NS: Ns = 3 * FRAME_NS;
/// The pull-up in the pads (USB 2.0, 7.1.5).
const PULL_UP_OHMS: f64 = 1.5e3;

// MAIN_CTRL
const CONTROLLER_EN: u32 = 1;
const HOST_NDEVICE: u32 = 1 << 1;
// SIE_CTRL
const PULLUP_EN: u32 = 1 << 16;
// SIE_STATUS
const VBUS_DETECTED: u32 = 1;
const SUSPENDED: u32 = 1 << 4;
const RESUME: u32 = 1 << 11;
const CONNECTED: u32 = 1 << 16;
const SETUP_REC: u32 = 1 << 17;
const TRANS_COMPLETE: u32 = 1 << 18;
const BUS_RESET: u32 = 1 << 19;
const DATA_SEQ_ERROR: u32 = 1 << 31;
/// Bits that a write of one clears.
const STICKY: u32 = 0xFF0F_0810;
// buffer control, one half per buffer
const AVAILABLE: u32 = 1 << 10;
const STALL: u32 = 1 << 11;
const RESET: u32 = 1 << 12;
const DATA1: u32 = 1 << 13;
const FULL: u32 = 1 << 15;
// endpoint control
const EP_ENABLE: u32 = 1 << 31;
const EP_DOUBLE: u32 = 1 << 30;
const EP_INT_1BUF: u32 = 1 << 29;
const EP_INT_2BUF: u32 = 1 << 28;

pub(crate) struct Device {
    pub ram: Box<[u8; 4096]>,
    address: u32,
    main: u32,
    sie: u32,
    status: u32,
    /// Endpoints with a finished buffer: IN and OUT of endpoint 0, then of endpoint 1...
    buffers: u32,
    /// Which of two buffers that was; whether the other one is done too, which shows when the first is acknowledged; and which the
    /// controller uses next.
    second: u32,
    both: u32,
    next: u32,
    stall_arm: u32,
    stalled: u32,
    muxing: u32,
    power: u32,
    phy: [u32; 3],
    enable: u32,
    force: u32,
    blinked: bool,
    /// Since when the bus carries frames; how many the firmware has heard of.
    frames_from: Option<Ns>,
    frames_seen: u64,
    sof: bool,
    idle: bool,
    suspend_at: Option<Ns>,
    now: Ns,
    /// clk_usb runs at 48 MHz.
    clocked: bool,
}

pub(crate) struct Usb {
    pub device: Device,
    pub wire: Wire,
    pulls: bool,
    /// A computer has looked at the port, and may have done something to it.
    pub touched: bool,
}

impl Device {
    fn new() -> Self {
        Self {
            ram: Box::new([0; 4096]),
            address: 0,
            main: 0,
            sie: 0,
            status: 0,
            buffers: 0,
            second: 0,
            both: 0,
            next: 0,
            stall_arm: 0,
            stalled: 0,
            muxing: 0,
            power: 0,
            phy: [0; 3],
            enable: 0,
            force: 0,
            blinked: false,
            frames_from: None,
            frames_seen: 0,
            sof: false,
            idle: false,
            suspend_at: None,
            now: 0,
            clocked: false,
        }
    }

    fn word(&self, at: usize) -> u32 {
        let bytes = self.ram.get(at & 0xFFC..(at & 0xFFC) + 4);
        bytes.and_then(|bytes| bytes.try_into().ok()).map_or(0, u32::from_le_bytes)
    }
    fn set_word(&mut self, at: usize, value: u32) {
        self.ram[at & 0xFFC..(at & 0xFFC) + 4].copy_from_slice(&value.to_le_bytes());
    }
    /// Index in BUFF_STATUS.
    const fn line(n: usize, out: bool) -> usize {
        n * 2 + out as usize
    }
    fn control(&self, n: usize, out: bool) -> u32 {
        // endpoint 0 has no control word; its interrupts and the number of its buffers are at the same places in SIE_CTRL
        if n == 0 { EP_ENABLE | self.sie & (EP_DOUBLE | EP_INT_1BUF | EP_INT_2BUF) } else { self.word(Self::line(n, out) * 4) }
    }
    /// The half of the buffer control word that comes next, and the shift of that half.
    fn buffer(&self, n: usize, out: bool) -> (u32, u32) {
        let line = Self::line(n, out);
        let double = self.control(n, out) & EP_DOUBLE != 0;
        let shift = if double && (self.next >> line) & 1 != 0 { 16 } else { 0 };
        (self.word(0x80 + line * 4) >> shift & 0xFFFF, shift)
    }
    fn data_at(&self, n: usize, out: bool, shift: u32) -> usize {
        let first = if n == 0 { 0x100 } else { (self.control(n, out) & 0xFC0) as usize };
        // the second buffer lies 64 bytes behind the first, more for isochronous endpoints, which are not simulated
        first + if shift == 0 { 0 } else { 64 }
    }
    /// A buffer is done: back to the firmware.
    fn finish(&mut self, n: usize, out: bool, half: u32, shift: u32) {
        let line = Self::line(n, out);
        let word = self.word(0x80 + line * 4);
        self.set_word(0x80 + line * 4, word & !(0xFFFF << shift) | half << shift);
        let control = self.control(n, out);
        if control & EP_DOUBLE != 0 {
            self.next ^= 1 << line;
        }
        // "for every 2 transferred buffers (valid for double buffered only)"
        let both = control & EP_INT_2BUF != 0 && (control & EP_DOUBLE == 0 || shift != 0);
        if control & EP_INT_1BUF != 0 || both {
            if self.buffers >> line & 1 != 0 {
                self.both |= 1 << line;
            } else {
                self.buffers |= 1 << line;
                self.second = self.second & !(1 << line) | u32::from(shift != 0) << line;
            }
        }
        self.status |= TRANS_COMPLETE;
    }
    fn stalls(&self, n: usize, out: bool) -> bool {
        self.word(0x80 + Self::line(n, out) * 4) & STALL != 0 && (n != 0 || self.stall_arm >> u32::from(out) & 1 != 0)
    }

    fn raw(&self) -> u32 {
        let status = |bit: u32, at: u32| if self.status & bit != 0 { 1 << at } else { 0 };
        (u32::from(self.buffers != 0) << 4)
            | status(TRANS_COMPLETE, 3)
            | status(DATA_SEQ_ERROR, 5)
            | status(BUS_RESET, 12)
            | status(SUSPENDED, 14)
            | status(RESUME, 15)
            | status(SETUP_REC, 16)
            | u32::from(self.sof) << 17
            | u32::from(self.stalled != 0) << 19
    }
    pub fn irq(&self) -> bool {
        self.raw() & self.enable | self.force != 0
    }

    /// The computer drives the bus, or stopped doing so.
    fn follow_bus(&mut self, now: Ns, driven: bool) {
        if !driven {
            self.frames_from = None;
        }
        let idle = !driven && self.pulled_up();
        if idle != self.idle {
            self.idle = idle;
            self.suspend_at = idle.then_some(now + SUSPEND_NS);
            if !idle && self.status & SUSPENDED != 0 {
                self.status = self.status & !SUSPENDED | RESUME;
            }
        }
    }
    fn next_event(&self) -> Option<Ns> {
        // frames only cost time while the firmware wants to hear about them
        let listening = self.enable & (1 << 17) != 0 && !self.sof;
        let frame = self.frames_from.filter(|_| listening).map(|from| from + (self.frames_seen + 1) * FRAME_NS);
        [frame, self.suspend_at].into_iter().flatten().min()
    }
    fn tick(&mut self, now: Ns) {
        if let Some(from) = self.frames_from {
            let frame = now.saturating_sub(from) / FRAME_NS;
            if frame > self.frames_seen {
                (self.frames_seen, self.sof) = (frame, true);
            }
        }
        if self.suspend_at.is_some_and(|at| at <= now) {
            self.suspend_at = None;
            self.status |= SUSPENDED;
        }
    }
    fn vbus(&self) -> bool {
        self.power & 0b1100 == 0b1100
    }
}

impl Gadget for Device {
    fn pulled_up(&self) -> bool {
        // TO_PHY, and the pads belong to the controller; USBPHY_DIRECT is not simulated
        self.clocked
            && self.main & (CONTROLLER_EN | HOST_NDEVICE) == CONTROLLER_EN
            && self.sie & PULLUP_EN != 0
            && self.muxing & 1 != 0
    }
    fn take_blink(&mut self) -> bool {
        std::mem::take(&mut self.blinked)
    }
    fn address(&self) -> u8 {
        (self.address & 0x7F) as u8
    }
    fn bus_reset(&mut self) {
        self.status |= BUS_RESET;
    }
    fn enumerated(&mut self, now: Ns) {
        self.status |= CONNECTED;
        (self.frames_from, self.frames_seen) = (Some(now), 0);
    }
    fn setup_fits(&self) -> bool {
        true
    }
    fn give_setup(&mut self, packet: [u8; 8]) {
        self.ram[..8].copy_from_slice(&packet);
        self.status |= SETUP_REC;
        self.stall_arm = 0; // 4.1.2.6.1: the firmware has to arm it again
        self.next &= !3;
    }
    fn in_token(&self, n: usize) -> Token {
        if self.control(n, false) & EP_ENABLE == 0 {
            return Token::Silent;
        }
        if self.stalls(n, false) {
            return Token::Stall;
        }
        let (half, _) = self.buffer(n, false);
        if half & (AVAILABLE | FULL) == AVAILABLE | FULL { Token::Data((half & 0x3FF) as usize) } else { Token::Nak }
    }
    fn take_in(&mut self, n: usize, into: &mut Vec<u8>) -> (usize, bool) {
        let Token::Data(len) = self.in_token(n) else { return (0, false) };
        let (half, shift) = self.buffer(n, false);
        let from = self.data_at(n, false, shift);
        into.extend_from_slice(self.ram.get(from..from + len).unwrap_or_default());
        self.finish(n, false, half & !(AVAILABLE | FULL), shift);
        (len, half & DATA1 != 0)
    }
    fn out_token(&self, n: usize, len: usize) -> Token {
        if self.control(n, true) & EP_ENABLE == 0 {
            return Token::Silent;
        }
        if self.stalls(n, true) {
            return Token::Stall;
        }
        let (half, _) = self.buffer(n, true);
        if half & (AVAILABLE | FULL) == AVAILABLE { Token::Data(len) } else { Token::Nak }
    }
    fn give_out(&mut self, n: usize, packet: &[u8], odd: bool) {
        let (half, shift) = self.buffer(n, true);
        if n != 0 && odd != (half & DATA1 != 0) {
            // acknowledged, because the computer sends it again otherwise, but not stored
            self.status |= DATA_SEQ_ERROR;
            return;
        }
        let to = self.data_at(n, true, shift);
        if let Some(room) = self.ram.get_mut(to..to + packet.len()) {
            room.copy_from_slice(packet);
        }
        let pid = if odd { DATA1 } else { 0 };
        self.finish(n, true, half & !(AVAILABLE | DATA1 | 0x3FF) | FULL | pid | packet.len() as u32, shift);
    }
    fn out_size(&self, _: usize) -> usize {
        MAX_PACKET
    }
    fn expects_odd(&self, n: usize) -> bool {
        self.buffer(n, true).0 & DATA1 != 0
    }
}

impl Usb {
    pub fn new() -> Self {
        Self { device: Device::new(), wire: Wire::new(), pulls: false, touched: false }
    }
    /// The pull-up says that there is a device.
    pub fn is_up(&self) -> bool {
        self.pulls
    }
    pub fn status(&self) -> serde_json::Value {
        serde_json::json!({ "attached": self.wire.is_attached(), "configured": self.wire.is_configured() })
    }
    fn settle(&mut self) {
        self.wire.follow(self.device.now, &mut self.device);
        self.device.follow_bus(self.device.now, self.wire.is_driven());
    }
    /// The port for a computer that looks at it now.
    pub fn at(&mut self, now: Ns) -> &mut dyn UsbFunction {
        self.device.now = self.device.now.max(now);
        self.touched = true;
        self
    }
}

/// `at` sets the time for these. Afterwards `usb_changed` has to be called.
impl UsbFunction for Usb {
    fn attached(&self) -> bool {
        self.wire.is_attached()
    }
    fn control(&mut self, setup: [u8; 8], data: &[u8]) -> Control {
        let answer = self.wire.control(self.device.now, &mut self.device, setup, data);
        self.settle();
        answer
    }
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize {
        let count = self.wire.bulk_out(self.device.now, &mut self.device, endpoint, data);
        self.settle();
        count
    }
    fn bulk_in(&mut self, endpoint: u8, _limit: usize) -> Option<Vec<u8>> {
        let packet = self.wire.bulk_in(self.device.now, &mut self.device, endpoint);
        self.settle();
        packet
    }
    fn is_halted(&self, endpoint: u8) -> bool {
        self.wire.is_halted(&self.device, endpoint)
    }
}

impl Soc {
    /// Registers, the wire or the clock changed.
    pub(crate) fn usb_changed(&mut self) {
        let now = self.line.ns(self.now);
        self.usb.device.now = now;
        self.usb.device.clocked = (self.clocks.hz(clocks::USB) - 48e6).abs() < 0.0025 * 48e6;
        self.usb.settle();
        let pulls = self.usb.device.pulled_up();
        if std::mem::replace(&mut self.usb.pulls, pulls) != pulls {
            self.usb_pads();
        }
        self.usb_schedule();
    }
    fn usb_schedule(&mut self) {
        let next = [self.usb.device.next_event(), self.usb.wire.next_event()].into_iter().flatten().min();
        self.set_due(slot::USB, next.map_or(NEVER, |at| self.line.cycle(at)));
        self.irq_changed();
    }
    pub(crate) fn usb_event(&mut self) {
        let now = self.line.ns(self.now);
        self.usb.device.now = now;
        self.usb.device.tick(now);
        self.usb.wire.tick(now, &mut self.usb.device);
        self.usb_changed();
    }

    /// D+ goes up with the pull-up.
    pub(crate) fn usb_pads(&mut self) {
        self.at_board();
        if let Some(plus) = self.usb_pins[1] {
            if self.usb.pulls && self.gpio.vdd > 0.0 {
                self.fabric.drive(plus, self.gpio.vdd, PULL_UP_OHMS);
            } else {
                self.fabric.release(plus);
            }
        }
        self.pump();
        self.usb_wires();
    }
    /// Is there a computer? Its pull-downs tell a plugged cable from an open one.
    pub(crate) fn usb_wires(&mut self) {
        let mut attached = false;
        if let ([Some(minus), Some(plus)], true) = (self.usb_pins, self.usb.pulls) {
            let board = &self.fabric;
            let reaches = |pin, role: &str| board.linked_pin(pin, "UsbHost", role).is_some();
            let live = board.level(plus) == Level::High && board.level(minus) == Level::Low;
            attached = live && reaches(plus, "DP") && reaches(minus, "DM");
            if live && reaches(plus, "DM") && reaches(minus, "DP") {
                let name = self.name.clone();
                self.fabric.report(Severity::Error, Kind::Silent, &[&name], || {
                    format!(
                        "the USB lines of {name} do not reach the same lines of the computer, which does not recognise the board"
                    )
                });
            }
        }
        if self.usb.wire.set_cable(attached) {
            self.usb.settle();
            self.usb_schedule();
        }
    }

    pub(crate) fn usb_ram_read(&self, offset: u32) -> u32 {
        self.usb.device.word(offset as usize)
    }
    pub(crate) fn usb_ram_write(&mut self, offset: u32, value: u32, mask: u32) {
        let device = &mut self.usb.device;
        let at = (offset & 0xFFC) as usize;
        let mut word = device.word(at) & !mask | value & mask;
        if (0x80..0x100).contains(&at) {
            // RESET starts again with the first buffer and clears itself (4.1.2.5.2)
            let line = (at - 0x80) / 4;
            if word & RESET != 0 {
                device.next &= !(1 << line);
                word &= !RESET;
            }
            device.set_word(at, word);
            self.usb_changed();
        } else {
            device.set_word(at, word);
        }
    }

    pub(crate) fn usb_read(&mut self, offset: u32) -> u32 {
        let now = self.line.ns(self.now);
        let device = &mut self.usb.device;
        match offset {
            0x00 => device.address,
            0x40 => device.main,
            0x48 => {
                device.sof = false;
                let frame = device.frames_from.map_or(0, |from| now.saturating_sub(from) / FRAME_NS);
                self.usb_schedule();
                frame as u32 & 0x7FF
            }
            0x4C => device.sie,
            0x50 => {
                let vbus = if device.vbus() { VBUS_DETECTED } else { 0 };
                let connected = if self.usb.wire.is_driven() { CONNECTED } else { 0 };
                device.status & !CONNECTED | vbus | connected
            }
            0x58 => device.buffers,
            0x5C => device.second,
            0x64 => u32::MAX, // aborts are over at once
            0x68 => device.stall_arm,
            0x70 => device.stalled,
            0x74 => device.muxing,
            0x78 => device.power,
            0x7C..=0x84 => device.phy[(offset as usize - 0x7C) / 4],
            0x8C => device.raw(),
            0x90 => device.enable,
            0x94 => device.force,
            0x98 => device.raw() & device.enable | device.force,
            _ => 0,
        }
    }
    pub(crate) fn usb_write(&mut self, offset: u32, value: u32) {
        let device = &mut self.usb.device;
        match offset {
            0x00 => device.address = value,
            0x40 => {
                device.main = value & 0x8000_0003;
                if value & 3 == 3 {
                    self.complain("its USB controller is a host, which is not simulated: it finds no devices");
                }
            }
            0x4C => {
                if device.sie & !value & PULLUP_EN != 0 {
                    device.blinked = true;
                }
                device.sie = value;
            }
            0x50 => device.status &= !(value & STICKY),
            // "clearing the buffer status bit may instantly re set it" (BUFF_STATUS)
            0x58 => {
                let again = value & device.buffers & device.both;
                device.buffers &= !value | again;
                device.both &= !again;
                device.second ^= again;
            }
            0x68 => device.stall_arm = value & 3,
            0x70 => device.stalled &= !value,
            0x74 => device.muxing = value & 15,
            0x78 => device.power = value & 0x3F,
            0x7C..=0x84 => device.phy[(offset as usize - 0x7C) / 4] = value,
            0x90 => device.enable = value & 0xF_FFFF,
            0x94 => device.force = value & 0xF_FFFF,
            _ => {}
        }
        self.usb_changed();
    }

    pub(crate) fn usb_reset(&mut self) {
        let ram = std::mem::replace(&mut self.usb.device, Device::new()).ram;
        self.usb.device.ram = ram;
        self.usb.wire.lose_device();
        self.usb_changed();
    }
}
