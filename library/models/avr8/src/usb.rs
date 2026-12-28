//! The USB device controller of the ATmega16U4 and 32U4 (Atmel-7766 chapters 21 and 22) and the ATmega8U2 to 32U2 (doc7799 chapters 20 and 21): the registers, the FIFOs of the seven endpoints,
//! and what the bus sees of them. The computer's side of the bus is `otg::wire`.
use crate::chip::Chip;
use crate::events::{NEVER, slot};
use crate::soc::Soc;
use board::{Control, Kind, Ns, Severity, UsbFunction};
use otg::wire::{Gadget, Token, Wire};
use std::collections::VecDeque;

const ENDPOINTS: usize = 7;
const FRAME_NS: Ns = 1_000_000;
/// "After a period of 3ms during which the USB line was inactive".
const SUSPEND_NS: Ns = 3_000_000;

/// Names of the registers, in the order of `Kind::Usb`.
pub(crate) const REGISTERS: [&str; 24] = [
    "UHWCON", "USBCON", "USBSTA", "USBINT", "UDCON", "UDINT", "UDIEN", "UDADDR", "UDFNUML", "UDFNUMH", "UDMFN", "UEINTX",
    "UENUM", "UERST", "UECONX", "UECFG0X", "UECFG1X", "UESTA0X", "UESTA1X", "UEIENX", "UEDATX", "UEBCLX", "UEBCHX", "UEINT",
];
mod register {
    pub const USBCON: usize = 1;
    pub const USBSTA: usize = 2;
    pub const USBINT: usize = 3;
    pub const UDCON: usize = 4;
    pub const UDINT: usize = 5;
    pub const UDIEN: usize = 6;
    pub const UDADDR: usize = 7;
    pub const UDFNUML: usize = 8;
    pub const UDFNUMH: usize = 9;
    pub const UEINTX: usize = 11;
    pub const UENUM: usize = 12;
    pub const UERST: usize = 13;
    pub const UECONX: usize = 14;
    pub const UECFG0X: usize = 15;
    pub const UECFG1X: usize = 16;
    pub const UESTA0X: usize = 17;
    pub const UESTA1X: usize = 18;
    pub const UEIENX: usize = 19;
    pub const UEDATX: usize = 20;
    pub const UEBCLX: usize = 21;
    pub const UEBCHX: usize = 22;
    pub const UEINT: usize = 23;
}
#[allow(clippy::wildcard_imports)] // a list of numbers
use register::*;

// USBCON
const USBE: u8 = 0x80;
const FRZCLK: u8 = 0x20;
const VBUSTE: u8 = 0x01;
// UDCON
const DETACH: u8 = 0x01;
// UDINT
const WAKEUPI: u8 = 0x10;
const EORSTI: u8 = 0x08;
const SOFI: u8 = 0x04;
const SUSPI: u8 = 0x01;
const ADDEN: u8 = 0x80;
// UEINTX and UEIENX
const FIFOCON: u8 = 0x80;
const RWAL: u8 = 0x20;
const RXSTPI: u8 = 0x08;
const RXOUTI: u8 = 0x04;

const TXINI: u8 = 0x01;
// UECONX
const STALLRQ: u8 = 0x20;
const STALLRQC: u8 = 0x10;
const RSTDT: u8 = 0x08;
const EPEN: u8 = 0x01;
const ALLOC: u8 = 0x02;

#[derive(Debug, Default, Clone)]
struct Endpoint {
    on: bool,
    config: [u8; 2],
    /// CFGOK.
    ready: bool,
    /// Kept in reset by UERST.
    held: bool,
    flags: u8,
    enable: u8,
    stall: bool,
    /// Data toggles of the next packet, from the chip and to it.
    odd: [bool; 2],
    /// The bank that the program fills, those that wait for the computer, and those from the computer with the place of the next
    /// byte to be read.
    fill: Vec<u8>,
    filled: VecDeque<Vec<u8>>,
    received: VecDeque<Vec<u8>>,
    at: usize,
    /// FIFOCON of an IN endpoint: a bank is there to be filled.
    open: bool,
}

impl Endpoint {
    fn size(&self) -> usize {
        8 << (self.config[1] >> 4 & 7)
    }
    fn banks(&self) -> usize {
        if self.config[1] >> 2 & 3 == 0 { 1 } else { 2 }
    }
    fn is_control(&self) -> bool {
        self.config[0] >> 6 == 0
    }
    fn is_in(&self) -> bool {
        self.config[0] & 1 != 0
    }
    fn is_usable(&self) -> bool {
        self.on && self.ready && !self.held
    }
    /// Empties the banks. What the endpoint is set up for stays.
    fn clear(&mut self) {
        self.fill.clear();
        self.filled.clear();
        self.received.clear();
        (self.at, self.flags, self.stall) = (0, 0, false);
        self.open = self.is_usable() && self.is_in();
        if self.is_usable() && (self.is_in() || self.is_control()) {
            self.flags = TXINI;
        }
    }
    fn left(&self) -> usize {
        self.received.front().map_or(0, |bank| bank.len() - self.at)
    }
    fn interrupts(&self) -> u8 {
        let mut value = self.flags;
        if !self.is_control() && self.on {
            if self.is_in() {
                value |= u8::from(self.open) * FIFOCON | u8::from(self.open && self.fill.len() < self.size()) * RWAL;
            } else {
                value |= u8::from(!self.received.is_empty()) * FIFOCON | u8::from(self.left() > 0) * RWAL;
            }
        }
        value
    }
    /// Flags are cleared by writing a zero.
    fn acknowledge(&mut self, value: u8) {
        let cleared = self.flags & !value;
        self.flags &= value;
        if self.is_control() {
            if cleared & (RXSTPI | RXOUTI) != 0 {
                self.received.pop_front();
                self.at = 0;
            }
            if cleared & RXSTPI != 0 {
                self.flags |= TXINI;
            } else if cleared & TXINI != 0 {
                self.filled.push_back(std::mem::take(&mut self.fill));
            }
            return;
        }
        if value & FIFOCON != 0 {
            return;
        }
        if self.is_in() {
            if self.open {
                self.filled.push_back(std::mem::take(&mut self.fill));
                self.open = false;
                self.next_bank();
            }
        } else if self.received.pop_front().is_some() {
            self.at = 0;
            self.flags |= u8::from(!self.received.is_empty()) * RXOUTI;
        }
    }
    /// An IN endpoint with a free bank offers it to the program.
    fn next_bank(&mut self) {
        if !self.open && self.filled.len() < self.banks() {
            self.open = true;
            self.flags |= TXINI;
        }
    }
}

/// The registers and FIFOs.
#[derive(Debug)]
struct Device {
    /// RSTCPU in UDCON, and OTGPADE in USBCON, which the smaller chips do not have.
    reset_cpu: u8,
    pad: u8,
    registers: [u8; REGISTERS.len()],
    endpoints: [Endpoint; ENDPOINTS],
    vbus: bool,
    /// The pull-up was let go for a moment.
    blinked: bool,
    was_up: bool,
    frame: u16,
    next_frame: Option<Ns>,
    /// The bus has been silent since then.
    silent: Option<Ns>,
    /// A bus reset with RSTCPU set.
    resets_cpu: bool,
}

impl Device {
    fn new(reset_cpu: u8, pad: u8, vbus: bool) -> Self {
        let mut registers = [0; REGISTERS.len()];
        registers[USBCON] = FRZCLK;
        registers[UDCON] = DETACH;
        Self {
            reset_cpu,
            pad,
            registers,
            endpoints: Default::default(),
            vbus,
            blinked: false,
            was_up: false,
            frame: 0,
            next_frame: None,
            silent: None,
            resets_cpu: false,
        }
    }
    fn selected(&mut self) -> &mut Endpoint {
        &mut self.endpoints[usize::from(self.registers[UENUM]).min(ENDPOINTS - 1)]
    }
    fn is_clocked(&self) -> bool {
        self.registers[USBCON] & (USBE | FRZCLK) == USBE
    }

    fn read(&mut self, register: usize) -> u8 {
        let stored = self.registers[register];
        let frame = self.frame.to_le_bytes();
        let waiting = (0..ENDPOINTS).fold(0, |bits, n| {
            let endpoint = &self.endpoints[n];
            bits | u8::from(endpoint.flags & endpoint.enable != 0) << n
        });
        let vbus = self.vbus && self.registers[USBCON] & self.pad == self.pad;
        let endpoint = self.selected();
        match register {
            USBSTA => 2 | u8::from(vbus),
            UDFNUML => frame[0],
            UDFNUMH => frame[1],
            UEINT => waiting,
            UEINTX => endpoint.interrupts(),
            UEIENX => endpoint.enable,
            UECONX => u8::from(endpoint.stall) * STALLRQ | u8::from(endpoint.on) * EPEN,
            UECFG0X => endpoint.config[0],
            UECFG1X => endpoint.config[1],
            UESTA0X => u8::from(endpoint.ready) << 7 | endpoint.filled.len().max(endpoint.received.len()).min(3) as u8,
            UESTA1X => 0,
            UEBCHX => 0,
            UEBCLX if endpoint.is_control() && endpoint.received.is_empty() || !endpoint.is_control() && endpoint.is_in() => {
                endpoint.fill.len() as u8
            }
            UEBCLX => endpoint.left() as u8,
            UEDATX => {
                let value = endpoint.received.front().and_then(|bank| bank.get(endpoint.at)).copied();
                endpoint.at += usize::from(value.is_some());
                value.unwrap_or(0)
            }
            _ => stored,
        }
    }

    fn write(&mut self, register: usize, value: u8) {
        match register {
            // flags cleared by writing a zero
            USBINT | UDINT => self.registers[register] &= value,
            USBCON => {
                let old = std::mem::replace(&mut self.registers[register], value);
                if (old ^ value) & self.pad != 0 && self.vbus {
                    // the pin starts to be looked at, or stops: a change of the flag VBUS like any other, which LUFA waits for
                    self.registers[USBINT] |= 1;
                }
                if old & !value & USBE != 0 {
                    // "all the registers are reset to their default value"
                    let changed = self.registers[USBINT];
                    *self = Self { blinked: self.was_up, ..Self::new(self.reset_cpu, self.pad, self.vbus) };
                    (self.registers[USBCON], self.registers[USBINT]) = (value, changed);
                }
            }
            UERST => {
                self.registers[register] = value;
                for (n, endpoint) in self.endpoints.iter_mut().enumerate() {
                    let held = value >> n & 1 != 0;
                    if held != endpoint.held {
                        endpoint.held = held;
                        endpoint.clear();
                    }
                }
            }
            UECONX => {
                let endpoint = self.selected();
                if value & STALLRQ != 0 {
                    endpoint.stall = true;
                }
                if value & STALLRQC != 0 {
                    endpoint.stall = false;
                }
                if value & RSTDT != 0 {
                    endpoint.odd = [false; 2];
                }
                let on = value & EPEN != 0;
                if on != endpoint.on {
                    (endpoint.on, endpoint.odd) = (on, [false; 2]);
                    endpoint.clear();
                }
            }
            UECFG0X => self.selected().config[0] = value,
            UECFG1X => {
                // endpoint 0 and 2 to 6 have at most 64 bytes, endpoint 1 has 256
                let largest = if self.registers[UENUM] == 1 { 256 } else { 64 };
                let endpoint = self.selected();
                endpoint.config[1] = value;
                endpoint.ready = value & ALLOC != 0 && endpoint.size() <= largest;
                endpoint.clear();
            }
            UEIENX => self.selected().enable = value,
            UEINTX => self.selected().acknowledge(value),
            UEDATX => {
                let endpoint = self.selected();
                if endpoint.fill.len() < endpoint.size() {
                    endpoint.fill.push(value);
                }
            }
            USBSTA | UDFNUML | UDFNUMH | UEINT | UEBCLX | UEBCHX | UESTA0X | UESTA1X => {}
            _ => self.registers[register] = value,
        }
    }

    /// The general interrupt, and that of the endpoints.
    fn lines(&mut self) -> [bool; 2] {
        let general =
            self.registers[UDINT] & self.registers[UDIEN] != 0 || self.registers[USBINT] & self.registers[USBCON] & VBUSTE != 0;
        [general, self.read(UEINT) != 0]
    }

    fn set_vbus(&mut self, present: bool) {
        if std::mem::replace(&mut self.vbus, present) != present && self.registers[USBCON] & self.pad == self.pad {
            self.registers[USBINT] |= 1;
        }
    }
    /// Frames come every millisecond while the computer is there, and after 3 ms of silence the device is suspended.
    fn follow_bus(&mut self, now: Ns, driven: bool) {
        let up = self.pulled_up();
        self.blinked |= self.was_up && !up;
        self.was_up = up;
        if !up {
            (self.next_frame, self.silent) = (None, None);
        } else if driven {
            if self.next_frame.is_none() {
                self.next_frame = Some(now + FRAME_NS);
                // "as soon as there are non-idle patterns on the data lines", suspended or not
                self.registers[UDINT] = self.registers[UDINT] & !SUSPI | WAKEUPI;
            }
            self.silent = None;
        } else if self.next_frame.is_some() || self.silent.is_none() {
            (self.next_frame, self.silent) = (None, Some(now + SUSPEND_NS));
        }
    }
    fn tick(&mut self, now: Ns) {
        while let Some(at) = self.next_frame.filter(|at| *at <= now) {
            self.frame = (self.frame + 1) & 0x7FF;
            self.next_frame = Some(at + FRAME_NS);
            if self.is_clocked() {
                self.registers[UDINT] |= SOFI;
            }
        }
        if self.silent.is_some_and(|at| at <= now) {
            self.silent = Some(Ns::MAX);
            self.registers[UDINT] = self.registers[UDINT] & !WAKEUPI | SUSPI;
        }
    }
    fn next_event(&self) -> Option<Ns> {
        // a frame nobody waits for can be counted later
        let frame = self.next_frame.filter(|_| self.registers[UDIEN] & SOFI != 0 && self.registers[UDINT] & SOFI == 0);
        [frame, self.silent.filter(|at| *at != Ns::MAX)].into_iter().flatten().min()
    }
    fn endpoint(&self, n: usize) -> Option<&Endpoint> {
        self.endpoints.get(n).filter(|endpoint| self.is_clocked() && endpoint.is_usable())
    }
}

impl Gadget for Device {
    fn pulled_up(&self) -> bool {
        self.registers[USBCON] & (USBE | self.pad) == USBE | self.pad && self.registers[UDCON] & DETACH == 0 && self.vbus
    }
    fn take_blink(&mut self) -> bool {
        std::mem::take(&mut self.blinked)
    }
    fn address(&self) -> u8 {
        let value = self.registers[UDADDR];
        if value & ADDEN != 0 { value & !ADDEN } else { 0 }
    }
    /// Nothing yet: the reset has its effect when it ends. The program may still be busy with the end of the last transfer, and a real
    /// computer leaves it more time for that than the wire does.
    fn bus_reset(&mut self) {}
    /// "All the endpoints are disabled, the default control endpoint remains configured."
    fn enumerated(&mut self, _now: Ns) {
        self.registers[UDADDR] &= !ADDEN;
        for (n, endpoint) in self.endpoints.iter_mut().enumerate() {
            endpoint.on &= n == 0;
            endpoint.odd = [false; 2];
            endpoint.clear();
        }
        self.resets_cpu |= self.registers[UDCON] & self.reset_cpu != 0;
        self.registers[UDINT] |= EORSTI;
    }
    fn setup_fits(&self) -> bool {
        self.endpoint(0).is_some()
    }
    /// "Any other flag should be cleared and the fifo reset when a SETUP is received."
    fn give_setup(&mut self, packet: [u8; 8]) {
        let endpoint = &mut self.endpoints[0];
        endpoint.clear();
        endpoint.received.push_back(packet.to_vec());
        (endpoint.flags, endpoint.odd) = (RXSTPI, [true; 2]);
    }
    fn in_token(&self, n: usize) -> Token {
        match self.endpoint(n) {
            Some(endpoint) if endpoint.stall => Token::Stall,
            Some(endpoint) => endpoint.filled.front().map_or(Token::Nak, |bank| Token::Data(bank.len())),
            None => Token::Nak,
        }
    }
    fn take_in(&mut self, n: usize, into: &mut Vec<u8>) -> (usize, bool) {
        let endpoint = &mut self.endpoints[n];
        let bank = endpoint.filled.pop_front().unwrap_or_default();
        into.extend_from_slice(&bank);
        if endpoint.is_control() {
            endpoint.flags |= TXINI;
        } else {
            endpoint.next_bank();
        }
        let odd = endpoint.odd[0];
        endpoint.odd[0] = !odd;
        (bank.len(), odd)
    }
    fn out_token(&self, n: usize, len: usize) -> Token {
        let Some(endpoint) = self.endpoint(n) else { return Token::Nak };
        let free = if endpoint.is_control() {
            endpoint.received.is_empty()
        } else {
            !endpoint.is_in() && endpoint.received.len() < endpoint.banks()
        };
        match (endpoint.stall, free) {
            (true, _) => Token::Stall,
            (false, true) => Token::Data(len),
            (false, false) => Token::Nak,
        }
    }
    fn give_out(&mut self, n: usize, packet: &[u8], odd: bool) {
        let endpoint = &mut self.endpoints[n];
        if endpoint.odd[1] != odd && !endpoint.is_control() {
            return; // it has this one already
        }
        endpoint.odd[1] = !odd;
        endpoint.received.push_back(packet.to_vec());
        if endpoint.is_control() {
            endpoint.flags |= RXOUTI | TXINI;
        } else if endpoint.received.len() == 1 {
            endpoint.at = 0;
            endpoint.flags |= RXOUTI;
        }
    }
    fn out_size(&self, n: usize) -> usize {
        self.endpoints.get(n).map_or(8, Endpoint::size)
    }
    fn expects_odd(&self, n: usize) -> bool {
        self.endpoints.get(n).is_some_and(|endpoint| endpoint.odd[1])
    }
}

/// The controller with its end of the cable.
pub(crate) struct Usb {
    device: Device,
    wire: Wire,
    now: Ns,
    /// Numbers of the interrupts, USB_GEN and USB_COM.
    pub interrupts: [u8; 2],
}

impl Usb {
    /// `None` for chips without one.
    pub fn new(chip: &Chip) -> Option<Self> {
        let interrupts = [chip.interrupt(&["USB_GEN"])?, chip.interrupt(&["USB_COM"])?];
        let field = |register: &str, name: &str| chip.field(&[register], name).map_or(0, |(_, mask)| mask);
        let device = Device::new(field("UDCON", "RSTCPU"), field("USBCON", "OTGPADE"), false);
        Some(Self { device, wire: Wire::new(), now: 0, interrupts })
    }
    /// A reset of the chip. The cable stays.
    pub fn reset(&mut self) {
        let Device { reset_cpu, pad, vbus, .. } = self.device;
        self.device = Device::new(reset_cpu, pad, vbus);
        self.wire.lose_device();
    }
    pub fn read(&mut self, register: u8, now: Ns) -> u8 {
        self.now = self.now.max(now);
        self.device.tick(now);
        self.device.read(usize::from(register))
    }
    pub fn write(&mut self, register: u8, value: u8, now: Ns) {
        self.now = self.now.max(now);
        self.device.tick(now);
        self.device.write(usize::from(register), value);
        self.settle();
    }
    pub fn tick(&mut self, now: Ns) {
        self.now = self.now.max(now);
        self.device.tick(now);
        self.wire.tick(now, &mut self.device);
        self.settle();
    }
    pub fn next_event(&self) -> Option<Ns> {
        [self.device.next_event(), self.wire.next_event()].into_iter().flatten().min()
    }
    pub fn lines(&mut self) -> [bool; 2] {
        self.device.lines()
    }
    /// D+ and D- reach a computer, and the clock of the controller is the right one; the pin VBUS has its voltage.
    pub fn connect(&mut self, cable: bool, vbus: bool, now: Ns) {
        self.now = self.now.max(now);
        self.device.set_vbus(vbus);
        self.wire.set_cable(cable);
        self.settle();
    }
    /// The bus was reset while RSTCPU is set.
    pub fn take_cpu_reset(&mut self) -> bool {
        std::mem::take(&mut self.device.resets_cpu)
    }
    /// The program wants to be on the bus: worth a look whether its clock is right.
    pub fn wants_bus(&self) -> bool {
        self.device.registers[USBCON] & USBE != 0 && self.device.registers[UDCON] & DETACH == 0
    }
    pub fn is_configured(&self) -> bool {
        self.wire.is_configured()
    }
    fn is_frozen(&self) -> bool {
        self.device.registers[USBCON] & FRZCLK != 0
    }
    /// The port for a computer that looks at it now.
    pub fn at(&mut self, now: Ns) -> &mut dyn UsbFunction {
        self.now = self.now.max(now);
        self
    }
    #[cfg(test)]
    pub fn describe(&self) -> String {
        let Device { registers, endpoints, vbus, .. } = &self.device;
        format!(
            "{registers:02X?} vbus {vbus} attached {} driven {} {:?}",
            self.wire.is_attached(),
            self.wire.is_driven(),
            endpoints[0]
        )
    }
    fn settle(&mut self) {
        self.wire.follow(self.now, &mut self.device);
        self.device.follow_bus(self.now, self.wire.is_driven());
    }
}

impl UsbFunction for Usb {
    fn attached(&self) -> bool {
        self.wire.is_attached()
    }
    fn control(&mut self, setup: [u8; 8], data: &[u8]) -> Control {
        let answer = self.wire.control(self.now, &mut self.device, setup, data);
        self.settle();
        answer
    }
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize {
        let count = self.wire.bulk_out(self.now, &mut self.device, endpoint, data);
        self.settle();
        count
    }
    fn bulk_in(&mut self, endpoint: u8, _limit: usize) -> Option<Vec<u8>> {
        let packet = self.wire.bulk_in(self.now, &mut self.device, endpoint);
        self.settle();
        packet
    }
    fn is_halted(&self, endpoint: u8) -> bool {
        self.wire.is_halted(&self.device, endpoint)
    }
}

impl Soc {
    /// D+ and D- reach a computer, VBUS has its voltage. The clock of the controller has to be 48 MHz, or nobody understands it.
    pub fn usb_connect(&mut self, plugged: bool, vbus: bool) {
        let (now, clock) = (self.ns(), self.usb_hz());
        let Some(usb) = &mut self.usb else { return };
        // a suspended controller has no clock, and a sleeping one has its PLL off
        let right = usb.is_frozen() || clock.is_some_and(|hz| hz.abs_diff(48_000_000) < 120_000);
        let wrong = plugged && vbus && usb.wants_bus() && !right;
        usb.connect(plugged && right, vbus, now);
        self.usb_schedule();
        if wrong {
            let name = self.name.clone();
            self.fabric.report(Severity::Error, Kind::Program, &[&name, "USB"], || {
                let clock = clock.map_or("is not running".to_owned(), |hz| format!("runs at {:.1} MHz", f64::from(hz) / 1e6));
                format!("the USB clock of {name} {clock} instead of 48 MHz, so a computer will not recognise the board; the program may be built for another crystal")
            });
        }
    }
    /// PLLUSB halves what the PLL gives.
    fn usb_hz(&self) -> Option<u32> {
        let halved = self.reg(self.chip.address("PLLFRQ")) & 0x40 != 0;
        self.pll_hz().map(|hz| if halved { hz / 2 } else { hz })
    }
    pub fn usb_read(&mut self, register: u8) -> u8 {
        let now = self.ns();
        let value = self.usb.as_mut().map_or(0, |usb| usb.read(register, now));
        self.usb_schedule();
        value
    }
    pub fn usb_write(&mut self, register: u8, value: u8) {
        let now = self.ns();
        if let Some(usb) = &mut self.usb {
            usb.write(register, value, now);
        }
        self.usb_schedule();
    }
    pub fn usb_event(&mut self) {
        let now = self.ns();
        if let Some(usb) = &mut self.usb {
            usb.tick(now);
        }
        self.usb_schedule();
    }
    /// Interrupts and the next event, after anything has happened to the port.
    pub fn usb_schedule(&mut self) {
        let Some(usb) = &mut self.usb else { return };
        let (numbers, lines, next) = (usb.interrupts, usb.lines(), usb.next_event());
        self.events.set(slot::USB, next.map_or(NEVER, |at| self.clock.cycles_at(at)));
        numbers.iter().zip(lines).for_each(|(number, on)| self.set_line(*number, on));
        self.stop |= self.usb.as_ref().is_some_and(|usb| usb.device.resets_cpu);
    }
    pub fn usb_reset(&mut self) {
        if let Some(usb) = &mut self.usb {
            usb.reset();
        }
        self.usb_schedule();
    }
}
