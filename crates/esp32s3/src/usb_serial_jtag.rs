//! USB serial/JTAG controller (TRM chapter 33): a serial port made of hardware, on the pads GPIO19 and GPIO20. Owner: espio.
//!
//! The computer at the other end of the cable sees a serial port as soon as D+ and D- reach it through the netlist. It
//! keeps the port open and takes whatever the firmware sends. One packet of up to 64 bytes is one event. Start-of-frame
//! and IN tokens come once per millisecond and cost nothing unless their interrupt is on. The JTAG half has no model. A real
//! driver on the computer takes the place of that simple one: see `usb_device.rs`.
use crate::clock::{TICK_HZ, Ticks};
use crate::console::Outlet;
use crate::events::{NEVER, slot};
use crate::gpio::{Pad, USB_PADS};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::Soc;
use board::{Kind, Level, Line, SerialPort, Severity};
use std::collections::VecDeque;

// Interrupts
const SOF: u32 = 1 << 1;
const SERIAL_OUT_RECV_PKT: u32 = 1 << 2;
pub(crate) const SERIAL_IN_EMPTY: u32 = 1 << 3;
pub(crate) const IN_TOKEN_REC_IN_EP1: u32 = 1 << 8;
pub(crate) const USB_BUS_RESET: u32 = 1 << 9;

// CONF0
const PHY_SEL: u32 = 1;
const EXCHG_PINS_OVERRIDE: u32 = 1 << 1;
const EXCHG_PINS: u32 = 1 << 2;
const PAD_PULL_OVERRIDE: u32 = 1 << 8;
const DP_PULLUP: u32 = 1 << 9;
const PULLUP_VALUE: u32 = 1 << 13;
const USB_PAD_ENABLE: u32 = 1 << 14;

pub(crate) const PACKET: usize = 64;
const FRAME: Ticks = TICK_HZ / 1000;
/// A computer debounces a new device for 100 ms before it resets the bus (USB 2.0, 7.1.7.3), then reads descriptors.
const DEBOUNCE: Ticks = TICK_HZ / 10;
const ENUMERATION: Ticks = TICK_HZ / 50;
/// From one packet to the next: the host is not the fastest.
const HOST_GAP: Ticks = TICK_HZ / 1_000_000 * 15;

/// Time on the bus: 12 Mbit/s, and 13 bytes of token, header, checksum and handshake around the data.
fn bus_time(bytes: usize) -> Ticks {
    (bytes as u64 + 13) * 8 * (TICK_HZ / 12_000_000) + HOST_GAP
}

pub(crate) struct UsbSerialJtag {
    conf0: u32,
    /// `TEST`, `MISC_CONF`, `MEM_CONF`.
    others: [u32; 3],
    pub raw: u32,
    ena: u32,
    pub tx: Vec<u8>,
    /// The packet in `tx` is complete, and when the host will have it.
    pub flushed: bool,
    pub tx_at: Ticks,
    pub rx: VecDeque<u8>,
    /// Length of the packet in `rx`.
    received: usize,
    rx_at: Ticks,
    /// The host resets the bus and frames begin; the serial port is there. `NEVER` without a cable.
    pub frames_from: Ticks,
    ready_at: Ticks,
    /// Frames seen when the firmware last cleared `SOF` and `IN_TOKEN_REC_IN_EP1`.
    seen: [u64; 2],
    /// RTC control gives the transceiver to USB OTG (`RTC_CNTL_SW_USB_PHY_SEL`).
    otg_has_phy: bool,

    // the computer
    name: String,
    pub mac: [u8; 6],
    pub ready: bool,
    /// It is a real driver, which asks for what it wants.
    pub has_driver: bool,
    pub configuration: u8,
    /// The driver did something that the chip has not looked at yet.
    pub touched: bool,
    pub outgoing: VecDeque<u8>,
    incoming: Vec<u8>,
    /// Line states it has set since the chip last looked: RTS, DTR.
    pub lines: VecDeque<[bool; 2]>,
    download: bool,
    reset: Option<bool>,
}

impl UsbSerialJtag {
    pub fn new(chip: &str, mac: [u8; 6]) -> Self {
        Self {
            conf0: USB_PAD_ENABLE | DP_PULLUP,
            others: [0, 0, 2],
            raw: SERIAL_IN_EMPTY,
            ena: 0,
            tx: Vec::new(),
            flushed: false,
            tx_at: NEVER,
            rx: VecDeque::new(),
            received: 0,
            rx_at: NEVER,
            frames_from: NEVER,
            ready_at: NEVER,
            seen: [0; 2],
            otg_has_phy: false,
            name: format!("{chip} USB"),
            mac,
            ready: false,
            has_driver: false,
            configuration: 0,
            touched: false,
            outgoing: VecDeque::new(),
            incoming: Vec::new(),
            lines: VecDeque::new(),
            download: false,
            reset: None,
        }
    }

    fn frames(&self, now: Ticks) -> u64 {
        now.checked_sub(self.frames_from).map_or(0, |time| time / FRAME)
    }
    fn raw_at(&self, now: Ticks) -> u32 {
        let frames = self.frames(now);
        let sof = if frames > self.seen[0] { SOF } else { 0 };
        let token = if self.ready && frames > self.seen[1] { IN_TOKEN_REC_IN_EP1 } else { 0 };
        self.raw | sof | token
    }

    /// A reset of the chip by the serial port: `Some(true)` for one into download mode (TRM table 33.3-2). The reset has
    /// the cause 0x15 (`RESET_REASON_CORE_USB_UART`) and leaves this controller running.
    pub fn take_reset(&mut self) -> Option<bool> {
        self.reset.take()
    }
    pub fn wants_reset(&self) -> bool {
        self.reset.is_some()
    }
    /// The computer did something that the chip has not looked at yet: call `Soc::usb_poke`.
    pub fn is_waiting(&self) -> bool {
        self.touched || !self.lines.is_empty() || !self.outgoing.is_empty() && self.rx_at == NEVER && self.rx.is_empty()
    }
}

impl SerialPort for UsbSerialJtag {
    fn name(&self) -> String {
        self.name.clone()
    }
    fn ready(&self) -> bool {
        self.ready
    }
    fn send(&mut self, data: &[u8]) {
        self.outgoing.extend(data);
    }
    fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.incoming)
    }
    fn configure(&mut self, line: Line) {
        self.lines.push_back([line.rts, line.dtr]);
    }
}

impl Soc {
    /// Registers and buffers. The cable stays in, and the computer keeps its serial port.
    pub(crate) fn usb_reset(&mut self, mem: &mut Memory) {
        let new = UsbSerialJtag::new("", [0; 6]);
        let u = &mut self.usb;
        (u.conf0, u.others, u.raw, u.ena) = (new.conf0, new.others, new.raw, new.ena);
        u.tx.clear();
        u.rx.clear();
        (u.flushed, u.tx_at, u.rx_at, u.received) = (false, NEVER, NEVER, 0);
        self.usb_pads(mem);
        self.usb_schedule();
    }

    /// `RTC_CNTL_USB_CONF`: software has given the transceiver to USB OTG, or takes it back.
    pub(crate) fn usb_select_phy(&mut self, mem: &mut Memory, otg: bool) {
        self.usb.otg_has_phy = otg;
        self.usb_pads(mem);
    }

    /// What the transceiver does to the two pads. Its pull-up tells the computer that there is a device.
    fn usb_pads(&mut self, mem: &mut Memory) {
        let u = &self.usb;
        if u.conf0 & USB_PAD_ENABLE == 0 {
            self.gpio_usb(mem, None);
        } else {
            let ours = u.conf0 & PHY_SEL == 0 && !u.otg_has_phy;
            let pull_up = ours && u.conf0 & (PAD_PULL_OVERRIDE | DP_PULLUP) != PAD_PULL_OVERRIDE;
            let ohms = if u.conf0 & PULLUP_VALUE != 0 { 1.1e3 } else { 2.2e3 };
            let plus = if pull_up { Pad::Drives(3.3, ohms) } else { Pad::Floats };
            let swapped = u.conf0 & (EXCHG_PINS_OVERRIDE | EXCHG_PINS) == EXCHG_PINS_OVERRIDE | EXCHG_PINS;
            self.gpio_usb(mem, Some(if swapped { [plus, Pad::Floats] } else { [Pad::Floats, plus] }));
        }
        self.usb_wires();
    }

    /// Is there a computer? Its 15 k pull-downs (USB 2.0, 7.1.5) tell a plugged cable from an open one.
    pub(crate) fn usb_wires(&mut self) {
        let [minus, plus] = USB_PADS.map(|pad| self.gpio.pin(pad));
        let ours = self.usb.conf0 & (USB_PAD_ENABLE | PHY_SEL) == USB_PAD_ENABLE && !self.usb.otg_has_phy;
        let mut attached = false;
        if let (true, Some(minus), Some(plus)) = (ours, minus, plus) {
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
        if attached == (self.usb.frames_from != NEVER) {
            return;
        }
        let u = &mut self.usb;
        if attached {
            u.frames_from = self.now + DEBOUNCE;
            u.ready_at = u.frames_from + ENUMERATION;
        } else {
            (u.frames_from, u.ready_at, u.tx_at, u.rx_at, u.ready) = (NEVER, NEVER, NEVER, NEVER, false);
            (u.has_driver, u.configuration) = (false, 0);
        }
        u.seen = [0; 2];
        self.usb_schedule();
    }

    /// The computer used the serial port. Call it before the chip runs on when `is_waiting` says so.
    pub(crate) fn usb_poke(&mut self) {
        self.usb.touched = false;
        while let Some([rts, dtr]) = self.usb.lines.pop_front() {
            match (rts, dtr) {
                (false, set) => self.usb.download = set,
                (true, false) if self.usb.ready => self.usb.reset = Some(self.usb.download),
                (true, _) => {}
            }
        }
        self.usb_schedule();
    }

    pub(crate) fn usb_event(&mut self, _mem: &mut Memory) {
        let u = &mut self.usb;
        if u.ready_at != NEVER && !u.ready && !u.has_driver && u.ready_at <= self.now {
            u.ready = true;
            u.raw |= USB_BUS_RESET;
            u.seen[1] = u.frames(self.now);
        }
        if u.tx_at <= self.now {
            u.tx_at = NEVER;
            u.incoming.append(&mut u.tx);
            u.flushed = false;
            u.raw |= SERIAL_IN_EMPTY | IN_TOKEN_REC_IN_EP1;
        }
        if u.rx_at <= self.now {
            u.rx_at = NEVER;
            u.received = u.outgoing.len().min(PACKET);
            u.rx.extend(u.outgoing.drain(..u.received));
            u.raw |= SERIAL_OUT_RECV_PKT;
        }
        self.usb_schedule();
    }

    fn usb_schedule(&mut self) {
        let u = &mut self.usb;
        if u.ready {
            if u.flushed && u.tx_at == NEVER && !u.has_driver {
                u.tx_at = self.now + bus_time(u.tx.len());
            }
            if u.rx.is_empty() && !u.outgoing.is_empty() && u.rx_at == NEVER {
                u.rx_at = self.now + bus_time(u.outgoing.len().min(PACKET));
            }
        }
        let mut at = u.tx_at.min(u.rx_at);
        if !u.ready && !u.has_driver {
            at = at.min(u.ready_at);
        }
        let raw = u.raw_at(self.now);
        // the interrupts that come with each frame need an event only when somebody waits for them
        if u.ena & !raw & (SOF | IN_TOKEN_REC_IN_EP1) != 0 && u.frames_from != NEVER {
            at = at.min(if self.now < u.frames_from { u.frames_from } else { self.now } + FRAME - self.usb_phase());
        }
        self.events.set(slot::USB, at);
        self.set_source(source::USB_SERIAL_JTAG, raw & self.usb.ena != 0);
    }
    /// Time since the last frame began.
    fn usb_phase(&self) -> Ticks {
        self.now.checked_sub(self.usb.frames_from).map_or(0, |time| time % FRAME)
    }

    pub(crate) fn usb_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        let u = &mut self.usb;
        match offset {
            0x00 => {
                let value = u.rx.pop_front();
                if value.is_some() && u.rx.is_empty() {
                    self.usb_schedule(); // room for the next packet
                }
                u32::from(value.unwrap_or(0))
            }
            0x04 => u32::from(!u.flushed) << 1 | u32::from(!u.rx.is_empty()) << 2,
            0x08 => u.raw_at(self.now),
            0x0C => u.raw_at(self.now) & u.ena,
            0x10 => u.ena,
            0x18 => u.conf0,
            0x1C => u.others[0],
            0x20 => 0x44,
            0x24 => (u.frames(self.now) & 0x7FF) as u32,
            0x2C => 1 | (u.tx.len() as u32 + 2) << 2 | 2 << 9,
            0x3C => {
                let read = u.received - u.rx.len().min(u.received);
                (u.received as u32) << 16 | (read as u32 + 2) << 9 | (u.received as u32 + 2) << 2 | 1
            }
            0x28 | 0x30..=0x40 => 1,
            0x44 => u.others[1],
            0x48 => u.others[2],
            0x80 => 0x210_1200,
            _ => 0,
        }
    }

    pub(crate) fn usb_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let u = &mut self.usb;
        match offset {
            0x00 => {
                self.print(Outlet::Usb, value as u8);
                let u = &mut self.usb;
                if !u.flushed {
                    u.tx.push(value as u8);
                    u.flushed = u.tx.len() == PACKET;
                    if u.flushed {
                        self.usb_schedule();
                    }
                }
            }
            // WR_DONE: also with nothing in the buffer, which sends an empty packet
            0x04 if value & 1 != 0 && !u.flushed => {
                u.flushed = true;
                self.usb_schedule();
            }
            0x10 => {
                u.ena = value & 0xFFF;
                self.usb_schedule();
            }
            0x14 => {
                let frames = u.frames(self.now);
                u.raw &= !value;
                for (index, bit) in [SOF, IN_TOKEN_REC_IN_EP1].into_iter().enumerate() {
                    if value & bit != 0 {
                        u.seen[index] = frames;
                    }
                }
                self.usb_schedule();
            }
            0x18 => {
                u.conf0 = value;
                self.usb_pads(mem);
            }
            0x1C => u.others[0] = value,
            0x44 => u.others[1] = value,
            0x48 => u.others[2] = value,
            _ => {}
        }
    }
}
