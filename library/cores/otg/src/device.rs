//! The device side of the controller: registers, FIFOs and endpoints (RM0090 chapter 34, whose names are used here).
//!
//! Commands that take a few PHY clocks on silicon (core reset, FIFO flush, endpoint disable) finish at once, so
//! firmware polling for their end always gets it. Host mode is not modelled: its registers read as zero and forcing
//! it takes the device off the bus.
use super::wire::Controller;
use super::Chip;
use super::fifo::FifoRam;
use board::Ns;
use std::collections::VecDeque;

/// The most that any chip here has. `Chip` says how many of them there are.
pub(super) const ENDPOINTS: usize = 7;
pub(super) const FRAME_NS: Ns = 1_000_000;
/// Full-speed control, bulk and interrupt packets hold at most 64 bytes.
pub(super) const MAX_PACKET: usize = 64;
/// 3 ms without traffic is a suspend (USB 2.0, 7.1.7.6).
const SUSPEND_NS: Ns = 3 * FRAME_NS;

// register offsets (RM0090 34.16)
const GOTGCTL: u32 = 0x000;
const GOTGINT: u32 = 0x004;
const GAHBCFG: u32 = 0x008;
const GUSBCFG: u32 = 0x00C;
const GRSTCTL: u32 = 0x010;
const GINTSTS: u32 = 0x014;
const GINTMSK: u32 = 0x018;
const GRXSTSR: u32 = 0x01C;
const GRXSTSP: u32 = 0x020;
const GRXFSIZ: u32 = 0x024;
const DIEPTXF0: u32 = 0x028;
const GNPTXSTS: u32 = 0x02C;
const GCCFG: u32 = 0x038;
const CID: u32 = 0x03C;
const GSNPSID: u32 = 0x040;
const GHWCFG1: u32 = 0x044;
const GHWCFG4: u32 = 0x050;
const GDFIFOCFG: u32 = 0x05C;
const DIEPTXF1: u32 = 0x104;
const DIEPTXF6: u32 = 0x118;
const DCFG: u32 = 0x800;
const DCTL: u32 = 0x804;
const DSTS: u32 = 0x808;
const DIEPMSK: u32 = 0x810;
const DOEPMSK: u32 = 0x814;
const DAINT: u32 = 0x818;
const DAINTMSK: u32 = 0x81C;
const DIEPEMPMSK: u32 = 0x834;
const IN_ENDPOINTS: u32 = 0x900;
const OUT_ENDPOINTS: u32 = 0xB00;
const ENDPOINTS_END: u32 = 0x20 * ENDPOINTS as u32;
const PCGCCTL: u32 = 0xE00;
const FIFO: u32 = 0x1000;
const FIFO_END: u32 = FIFO + 0x1000 * ENDPOINTS as u32;

// within an endpoint's block
const EP_CTL: u32 = 0x00;
const EP_INT: u32 = 0x08;
const EP_TSIZ: u32 = 0x10;
const EP_TXFSTS: u32 = 0x18;

// GINTSTS and GINTMSK
const CMOD: u32 = 1 << 0;
const OTGINT: u32 = 1 << 2;
const SOF: u32 = 1 << 3;
const RXFLVL: u32 = 1 << 4;
const NPTXFE: u32 = 1 << 5;
const GINAKEFF: u32 = 1 << 6;
const GONAKEFF: u32 = 1 << 7;
const ESUSP: u32 = 1 << 10;
const USBSUSP: u32 = 1 << 11;
const USBRST: u32 = 1 << 12;
const ENUMDNE: u32 = 1 << 13;
const IEPINT: u32 = 1 << 18;
const OEPINT: u32 = 1 << 19;
const PTXFE: u32 = 1 << 26;
const SRQINT: u32 = 1 << 30;
/// Bits that mean something in host mode only and must not interrupt a device.
const HOST_ONLY: u32 = NPTXFE | PTXFE;
/// Flags the firmware clears by writing one.
const WRITE_CLEARS: u32 = 0xF030_FC0A;

/// The firmware says itself whether there is bus power (GOTGCTL). From release 3 on.
const BVALOEN: u32 = 1 << 6;
const BVALOVAL: u32 = 1 << 7;
const SEDET: u32 = 1 << 2; // GOTGINT
const GINT: u32 = 1 << 0; // GAHBCFG
const TXFELVL: u32 = 1 << 7;
const PHSEL: u32 = 1 << 6; // GUSBCFG
const FHMOD: u32 = 1 << 29;
const PWRDWN: u32 = 1 << 16; // GCCFG: set means the transceiver is on
const VBUSBSEN: u32 = 1 << 19;
const NOVBUSSENS: u32 = 1 << 21;
const SDIS: u32 = 1 << 1; // DCTL
const DSPD: u32 = 0b11; // DCFG

// endpoint control
const USBAEP: u32 = 1 << 15;
const DPID: u32 = 1 << 16;
const NAKSTS: u32 = 1 << 17;
const EPTYP: u32 = 0b11 << 18;
const SNPM: u32 = 1 << 20;
const STALL: u32 = 1 << 21;
const TXFNUM: u32 = 0xF << 22;
const CNAK: u32 = 1 << 26;
const SNAK: u32 = 1 << 27;
const SD0PID: u32 = 1 << 28;
const SD1PID: u32 = 1 << 29;
const EPDIS: u32 = 1 << 30;
const EPENA: u32 = 1 << 31;

// endpoint interrupts
const XFRC: u32 = 1 << 0;
const EPDISD: u32 = 1 << 1;
const STUP: u32 = 1 << 3;
const INEPNE: u32 = 1 << 6;
const TXFE: u32 = 1 << 7;

// GRXSTSP packet status
const GLOBAL_OUT_NAK: u32 = 1;
const OUT_DATA: u32 = 2;
const OUT_COMPLETE: u32 = 3;
const SETUP_COMPLETE: u32 = 4;
const SETUP_DATA: u32 = 6;

/// How the device answers a token from the host.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Token {
    /// No such endpoint: no answer at all.
    Silent,
    Nak,
    Stall,
    /// IN: a packet of this many bytes is ready. OUT: a packet of this size will be accepted.
    Data(usize),
}

#[derive(Default)]
struct InEndpoint {
    ctl: u32,
    int: u32,
    /// DIEPTSIZ.XFRSIZ: bytes the firmware has yet to put in the FIFO.
    size: u32,
    packets: u32,
    /// Bytes of the transfer the host has yet to collect.
    unsent: u32,
    fifo: VecDeque<u32>,
}

#[derive(Default)]
struct OutEndpoint {
    ctl: u32,
    int: u32,
    size: u32,
    packets: u32,
    setups: u32,
}

/// One entry of the receive FIFO: a status word and, for data, the packet behind it.
struct Received {
    status: u32,
    data: [u8; MAX_PACKET],
    len: usize,
}

pub(super) struct Device {
    chip: &'static Chip,
    otgctl: u32,
    dfifocfg: u32,
    otgint: u32,
    ahbcfg: u32,
    usbcfg: u32,
    /// The part of GINTSTS that is latched; the rest is derived from the FIFOs and endpoints.
    flags: u32,
    gintmsk: u32,
    fifos: FifoRam,
    gccfg: u32,
    cid: u32,
    dcfg: u32,
    /// SDIS, test mode and the two global NAK states.
    dctl: u32,
    diepmsk: u32,
    doepmsk: u32,
    daintmsk: u32,
    empty_mask: u32,
    pcgcctl: u32,
    ins: [InEndpoint; ENDPOINTS],
    outs: [OutEndpoint; ENDPOINTS],

    rx: VecDeque<Received>,
    /// Packet whose status word was popped; its data is now at the head of the FIFO.
    open: Received,
    open_at: usize,
    rx_words: usize,

    irq: bool,
    vbus: bool,
    /// A core reset dropped the pull-up for a moment; the host has yet to notice.
    blinked: bool,
    /// Start of the first frame, while the host sends frames.
    frames_from: Option<Ns>,
    /// Frames whose start is already reflected in the SOF flag.
    frames_seen: u64,
    idle: bool,
    suspend_at: Option<Ns>,
    suspended: bool,
}

impl Device {
    pub fn new(chip: &'static Chip) -> Self {
        let mut device = Self {
            chip,
            otgctl: 0,
            dfifocfg: 0,
            otgint: 0,
            ahbcfg: 0,
            usbcfg: 0x0A00,
            flags: 0,
            gintmsk: 0,
            fifos: FifoRam::new(chip),
            gccfg: 0,
            cid: chip.guid,
            dcfg: 0x0220_0000,
            dctl: 0,
            diepmsk: 0,
            doepmsk: 0,
            daintmsk: 0,
            empty_mask: 0,
            pcgcctl: 0,
            ins: Default::default(),
            outs: Default::default(),
            rx: VecDeque::new(),
            open: Received { status: 0, data: [0; MAX_PACKET], len: 0 },
            open_at: 0,
            rx_words: 0,
            irq: false,
            vbus: false,
            blinked: false,
            frames_from: None,
            frames_seen: 0,
            idle: false,
            suspend_at: None,
            suspended: false,
        };
        // endpoint 0 is always active
        device.ins[0].ctl = USBAEP;
        device.outs[0].ctl = USBAEP;
        device
    }

    pub fn reset(&mut self) {
        *self = Self { vbus: self.vbus, ..Self::new(self.chip) };
    }

    /// GRSTCTL.CSRST. GCCFG lives outside the core and survives; drivers such as libopencm3 rely on that.
    fn core_reset(&mut self) {
        let (usbcfg, speed) = (self.usbcfg & PHSEL, self.dcfg & DSPD);
        *self = Self { vbus: self.vbus, gccfg: self.gccfg, pcgcctl: self.pcgcctl, blinked: true, ..Self::new(self.chip) };
        self.usbcfg |= usbcfg;
        self.dcfg |= speed;
    }

    // ---- registers ----

    /// Reads that change state, so that the bus may have something to do afterwards.
    pub fn read_has_effect(offset: u32) -> bool {
        offset == GRXSTSP || (FIFO..FIFO_END).contains(&offset)
    }

    pub fn read(&mut self, offset: u32, now: Ns) -> u32 {
        match offset & !3 {
            // CIDSTS: nothing drives the ID pin low, so this is a B-device
            GOTGCTL => self.otgctl | 1 << 16 | u32::from(self.session()) << 19,
            GOTGINT => self.otgint,
            GAHBCFG => self.ahbcfg,
            GUSBCFG => self.usbcfg | PHSEL,
            // AHBIDL; reset and flush bits have always cleared themselves
            GRSTCTL => 1 << 31,
            GINTSTS => {
                self.count_frames(now);
                self.gintsts()
            }
            GINTMSK => self.gintmsk,
            GRXSTSR => self.rx.front().map_or(0, |entry| entry.status),
            GRXSTSP => self.pop_status(),
            GRXFSIZ => self.fifos.receive(),
            DIEPTXF0 => self.fifos.transmit(0),
            GNPTXSTS => 0x0008_0200,
            GCCFG => self.gccfg,
            CID => self.cid,
            GSNPSID => self.chip.release,
            at @ GHWCFG1..=GHWCFG4 => self.chip.hardware[(at - GHWCFG1) as usize / 4],
            GDFIFOCFG => self.dfifocfg,
            at @ DIEPTXF1..=DIEPTXF6 => self.fifos.transmit((at - DIEPTXF1) as usize / 4 + 1),
            DCFG => self.dcfg,
            DCTL => self.dctl,
            DSTS => {
                // ENUMSPD = full speed with the 48 MHz PHY; the frame number is 11 bits at full speed
                let frame = self.frames_from.map_or(self.frames_seen, |from| now.saturating_sub(from) / FRAME_NS);
                u32::from(self.suspended) | 0b11 << 1 | (frame as u32 & 0x7FF) << 8
            }
            DIEPMSK => self.diepmsk,
            DOEPMSK => self.doepmsk,
            DAINT => self.daint(),
            DAINTMSK => self.daintmsk,
            DIEPEMPMSK => self.empty_mask,
            at @ IN_ENDPOINTS..OUT_ENDPOINTS if at < IN_ENDPOINTS + ENDPOINTS_END => {
                self.read_in(((at - IN_ENDPOINTS) >> 5) as usize, at & 0x1F)
            }
            at @ OUT_ENDPOINTS..PCGCCTL if at < OUT_ENDPOINTS + ENDPOINTS_END => {
                self.read_out(((at - OUT_ENDPOINTS) >> 5) as usize, at & 0x1F)
            }
            PCGCCTL => self.pcgcctl,
            FIFO..FIFO_END => self.pop_word(),
            _ => 0,
        }
    }

    pub fn write(&mut self, offset: u32, value: u32, now: Ns) {
        match offset & !3 {
            // SRP, HNP and the other overrides are for hosts and for devices that switch roles
            GOTGCTL if !self.chip.has_gccfg => self.otgctl = value & (BVALOEN | BVALOVAL),
            GOTGINT => self.otgint &= !value,
            GAHBCFG => self.ahbcfg = value & 0x181,
            GUSBCFG => self.usbcfg = value & 0xE000_3FC7,
            GRSTCTL => self.write_reset(value),
            GINTSTS => {
                self.count_frames(now);
                self.flags &= !(value & WRITE_CLEARS);
            }
            GINTMSK => {
                self.count_frames(now);
                self.gintmsk = value;
            }
            GRXFSIZ => self.fifos.set_receive(value),
            DIEPTXF0 => self.fifos.set_transmit(0, value),
            GCCFG if self.chip.has_gccfg => self.gccfg = value & 0x003D_0000,
            CID => self.cid = value,
            GDFIFOCFG => self.dfifocfg = value,
            at @ DIEPTXF1..=DIEPTXF6 => self.fifos.set_transmit((at - DIEPTXF1) as usize / 4 + 1, value),
            DCFG => self.dcfg = value,
            DCTL => self.write_dctl(value),
            DIEPMSK => self.diepmsk = value,
            DOEPMSK => self.doepmsk = value,
            DAINTMSK => self.daintmsk = value,
            DIEPEMPMSK => self.empty_mask = value,
            at @ IN_ENDPOINTS..OUT_ENDPOINTS if at < IN_ENDPOINTS + ENDPOINTS_END => {
                self.write_in(((at - IN_ENDPOINTS) >> 5) as usize, at & 0x1F, value);
            }
            at @ OUT_ENDPOINTS..PCGCCTL if at < OUT_ENDPOINTS + ENDPOINTS_END => {
                self.write_out(((at - OUT_ENDPOINTS) >> 5) as usize, at & 0x1F, value);
            }
            PCGCCTL => self.pcgcctl = value & 0b11,
            at @ FIFO..FIFO_END => self.push_word(((at - FIFO) >> 12) as usize, value),
            _ => {}
        }
    }

    fn write_reset(&mut self, value: u32) {
        if value & 1 != 0 {
            self.core_reset();
            return;
        }
        if value & 1 << 4 != 0 {
            self.rx.clear();
            self.rx_words = 0;
            self.open.len = 0;
        }
        if value & 1 << 5 != 0 {
            let which = value >> 6 & 0x1F;
            for endpoint in &mut self.ins {
                // 0x10 means all of them
                if which == 0x10 || endpoint.ctl >> 22 & 0xF == which {
                    endpoint.fifo.clear();
                }
            }
        }
    }

    fn write_dctl(&mut self, value: u32) {
        const GINSTS: u32 = 1 << 2;
        const GONSTS: u32 = 1 << 3;
        self.dctl = value & (0x871 | SDIS) | self.dctl & (GINSTS | GONSTS);
        // set and clear commands for the global IN NAK (bits 7, 8) and OUT NAK (bits 9, 10)
        if value & 1 << 7 != 0 {
            self.dctl |= GINSTS;
        }
        if value & 1 << 8 != 0 {
            self.dctl &= !GINSTS;
        }
        if value & 1 << 9 != 0 && self.dctl & GONSTS == 0 {
            // takes effect when the firmware reads this entry, after everything received before it
            self.receive(GLOBAL_OUT_NAK, 0, &[], false);
        }
        if value & 1 << 10 != 0 {
            self.dctl &= !GONSTS;
        }
    }

    fn read_in(&self, n: usize, register: u32) -> u32 {
        let endpoint = &self.ins[n];
        match register {
            EP_CTL => endpoint.ctl,
            EP_INT => self.in_interrupts(n),
            EP_TSIZ => endpoint.packets << 19 | endpoint.size,
            EP_TXFSTS => (self.tx_depth(n).saturating_sub(endpoint.fifo.len())) as u32,
            _ => 0,
        }
    }

    fn write_in(&mut self, n: usize, register: u32, value: u32) {
        let endpoint = &mut self.ins[n];
        match register {
            EP_CTL => {
                let writable = if n == 0 { 0b11 | TXFNUM } else { 0x7FF | USBAEP | EPTYP | STALL | TXFNUM };
                write_control(&mut endpoint.ctl, &mut endpoint.int, n, value, writable);
                if value & SNAK != 0 {
                    endpoint.int |= INEPNE;
                }
                if value & CNAK != 0 {
                    endpoint.int &= !INEPNE;
                }
                if endpoint.ctl & EPENA != 0 {
                    self.fifos.enable((endpoint.ctl >> 22 & 0xF) as usize);
                }
            }
            EP_INT => endpoint.int &= !value,
            EP_TSIZ => {
                (endpoint.size, endpoint.packets) =
                    if n == 0 { (value & 0x7F, value >> 19 & 0b11) } else { (value & 0x7_FFFF, value >> 19 & 0x3FF) };
                endpoint.unsent = endpoint.size;
            }
            _ => {}
        }
    }

    fn read_out(&self, n: usize, register: u32) -> u32 {
        let endpoint = &self.outs[n];
        match register {
            // the size of endpoint 0 is set on the IN side
            EP_CTL if n == 0 => endpoint.ctl | self.ins[0].ctl & 0b11,
            EP_CTL => endpoint.ctl,
            EP_INT => endpoint.int,
            EP_TSIZ => endpoint.setups << 29 | endpoint.packets << 19 | endpoint.size,
            _ => 0,
        }
    }

    fn write_out(&mut self, n: usize, register: u32, value: u32) {
        let endpoint = &mut self.outs[n];
        match register {
            EP_CTL => {
                let writable = if n == 0 { SNPM } else { 0x7FF | USBAEP | EPTYP | SNPM | STALL };
                write_control(&mut endpoint.ctl, &mut endpoint.int, n, value, writable);
            }
            EP_INT => endpoint.int &= !value,
            EP_TSIZ => {
                endpoint.setups = value >> 29 & 0b11;
                (endpoint.size, endpoint.packets) =
                    if n == 0 { (value & 0x7F, value >> 19 & 1) } else { (value & 0x7_FFFF, value >> 19 & 0x3FF) };
            }
            _ => {}
        }
    }

    // ---- interrupts ----

    fn gintsts(&self) -> u32 {
        let mut status = self.flags | HOST_ONLY | u32::from(self.usbcfg & FHMOD != 0); // CMOD
        let endpoints = self.daint() & self.daintmsk;
        let derived = [
            (OTGINT, self.otgint != 0),
            (RXFLVL, !self.rx.is_empty()),
            (GINAKEFF, self.dctl & 1 << 2 != 0),
            (GONAKEFF, self.dctl & 1 << 3 != 0),
            (IEPINT, endpoints & 0xFFFF != 0),
            (OEPINT, endpoints >> 16 != 0),
        ];
        for (bit, on) in derived {
            if on {
                status |= bit;
            }
        }
        status
    }

    fn daint(&self) -> u32 {
        let mut pending = 0;
        for n in 0..self.chip.endpoints {
            let mask = self.diepmsk & !TXFE | (self.empty_mask >> n & 1) << 7;
            pending |= u32::from(self.in_interrupts(n) & mask != 0) << n;
            pending |= u32::from(self.outs[n].int & self.doepmsk != 0) << (16 + n);
        }
        pending
    }

    /// DIEPINT. TXFE is a level: FIFO completely or at least half empty, by GAHBCFG.TXFELVL.
    fn in_interrupts(&self, n: usize) -> u32 {
        let used = self.ins[n].fifo.len();
        let empty = if self.ahbcfg & TXFELVL != 0 { used == 0 } else { used * 2 <= self.tx_depth(n) };
        self.ins[n].int | u32::from(empty) << 7
    }

    pub fn update_irq(&mut self) {
        self.irq = self.ahbcfg & GINT != 0 && self.gintsts() & self.gintmsk & !(HOST_ONLY | CMOD) != 0;
    }

    pub fn irq(&self) -> bool {
        self.irq
    }

    // ---- FIFOs ----

    fn tx_depth(&self, n: usize) -> usize {
        let fifo = (self.ins[n].ctl >> 22 & 0xF) as usize;
        self.fifos.transmit_words(fifo)
    }

    fn push_word(&mut self, n: usize, word: u32) {
        // writing past the end corrupts other FIFOs on silicon; here the word is lost
        if self.ins[n].fifo.len() < self.tx_depth(n) {
            let endpoint = &mut self.ins[n];
            endpoint.fifo.push_back(word);
            endpoint.size = endpoint.size.saturating_sub(4);
        }
    }

    fn rx_fits(&self, words: usize) -> bool {
        self.rx_words + words <= self.fifos.receive_words()
    }

    fn receive(&mut self, kind: u32, n: usize, packet: &[u8], odd: bool) {
        let mut data = [0; MAX_PACKET];
        data[..packet.len()].copy_from_slice(packet);
        let status = kind << 17 | u32::from(odd) << 16 | (packet.len() as u32) << 4 | n as u32;
        self.rx.push_back(Received { status, data, len: packet.len() });
        self.rx_words += 1 + packet.len().div_ceil(4);
    }

    fn pop_status(&mut self) -> u32 {
        let Some(entry) = self.rx.pop_front() else { return 0 };
        // data of the previous packet that the firmware chose not to read is dropped
        self.rx_words -= 1 + self.unread_words();
        let Some(endpoint) = self.outs.get_mut(entry.status as usize & 0xF) else { return 0 };
        match entry.status >> 17 & 0xF {
            OUT_COMPLETE => {
                endpoint.ctl &= !EPENA;
                endpoint.int |= XFRC;
            }
            SETUP_COMPLETE => {
                endpoint.ctl &= !EPENA;
                endpoint.int |= STUP;
            }
            GLOBAL_OUT_NAK => self.dctl |= 1 << 3,
            _ => {}
        }
        let status = entry.status;
        self.open = entry;
        self.open_at = 0;
        status
    }

    fn unread_words(&self) -> usize {
        self.open.len.saturating_sub(self.open_at).div_ceil(4)
    }

    fn pop_word(&mut self) -> u32 {
        if self.unread_words() == 0 {
            return 0;
        }
        let at = self.open_at;
        self.open_at += 4;
        self.rx_words -= 1;
        // packets never exceed 64 bytes, so a whole word is always there
        u32::from_le_bytes([self.open.data[at], self.open.data[at + 1], self.open.data[at + 2], self.open.data[at + 3]])
    }

    // ---- bus side ----

    fn session(&self) -> bool {
        if !self.chip.has_gccfg {
            return if self.otgctl & BVALOEN != 0 { self.otgctl & BVALOVAL != 0 } else { self.vbus };
        }
        self.gccfg & NOVBUSSENS != 0 || self.vbus && self.gccfg & VBUSBSEN != 0
    }

    /// The device shows itself on the bus by pulling D+ up.
    pub fn pulled_up(&self) -> bool {
        (self.gccfg & PWRDWN != 0 || !self.chip.has_gccfg) && self.session() && self.dctl & SDIS == 0 && self.usbcfg & FHMOD == 0
    }

    /// True once after the pull-up dropped for less than the host's next look.
    pub fn take_blink(&mut self) -> bool {
        std::mem::take(&mut self.blinked)
    }

    /// Returns whether anything changed.
    pub fn set_vbus(&mut self, on: bool) -> bool {
        if self.vbus == on {
            return false;
        }
        self.vbus = on;
        if !self.chip.has_gccfg || self.gccfg & VBUSBSEN != 0 && self.gccfg & NOVBUSSENS == 0 {
            if on {
                self.flags |= SRQINT;
            } else {
                self.otgint |= SEDET;
            }
        }
        true
    }

    pub fn take_fault(&mut self) -> Option<String> {
        self.fifos.take_fault()
    }

    pub fn address(&self) -> u8 {
        (self.dcfg >> 4 & 0x7F) as u8
    }

    /// The host started a bus reset. The firmware does most of the work; the core only drops the endpoints.
    pub fn bus_reset(&mut self) {
        self.flags |= USBRST;
        for n in 1..ENDPOINTS {
            self.ins[n].ctl &= !USBAEP;
            self.outs[n].ctl &= !USBAEP;
        }
    }

    /// The host ended the bus reset and starts sending frames.
    pub fn enumerated(&mut self, now: Ns) {
        self.flags |= ENUMDNE;
        self.frames_from = Some(now);
        self.frames_seen = 0;
    }

    /// Tells the device whether the host is resetting it or sending frames. Silence leads to a suspend.
    pub fn follow_bus(&mut self, now: Ns, driven: bool) {
        if !driven {
            self.frames_from = None;
        }
        let idle = !driven && self.pulled_up();
        if idle != self.idle {
            self.idle = idle;
            self.suspended = false;
            self.suspend_at = idle.then_some(now + SUSPEND_NS);
        }
    }

    pub fn next_event(&self) -> Option<Ns> {
        // frames only cost time while the firmware wants to hear about them
        let listening = self.gintmsk & SOF != 0 && self.ahbcfg & GINT != 0 && self.flags & SOF == 0;
        let frame = self.frames_from.filter(|_| listening).map(|from| from + (self.frames_seen + 1) * FRAME_NS);
        super::earliest(frame, self.suspend_at)
    }

    pub fn tick(&mut self, now: Ns) {
        self.count_frames(now);
        if self.suspend_at.is_some_and(|at| at <= now) {
            self.suspend_at = None;
            self.suspended = true;
            self.flags |= ESUSP | USBSUSP;
        }
    }

    fn count_frames(&mut self, now: Ns) {
        let Some(from) = self.frames_from else { return };
        let frame = now.saturating_sub(from) / FRAME_NS;
        if frame > self.frames_seen {
            self.frames_seen = frame;
            self.flags |= SOF;
        }
    }

    pub fn setup_fits(&self) -> bool {
        self.rx_fits(4)
    }

    /// SETUP packets are taken whatever the endpoint is doing. They end a stall and hold off the data stage until the
    /// firmware has decided what to answer (RM0090 34.17.6).
    pub fn give_setup(&mut self, packet: [u8; 8]) {
        self.receive(SETUP_DATA, 0, &packet, false);
        self.receive(SETUP_COMPLETE, 0, &[], false);
        self.ins[0].ctl = self.ins[0].ctl & !STALL | NAKSTS | DPID;
        self.outs[0].ctl = self.outs[0].ctl & !STALL | NAKSTS | DPID;
        self.outs[0].setups = self.outs[0].setups.saturating_sub(1);
    }

    pub fn in_token(&self, n: usize) -> Token {
        let endpoint = &self.ins[n];
        if endpoint.ctl & USBAEP == 0 {
            return Token::Silent;
        }
        if endpoint.ctl & STALL != 0 {
            return Token::Stall;
        }
        let held = endpoint.ctl & NAKSTS != 0 || self.dctl & 1 << 2 != 0;
        let len = endpoint.unsent.min(packet_size(n, endpoint.ctl)) as usize;
        if endpoint.ctl & EPENA == 0 || held || endpoint.packets == 0 || endpoint.fifo.len() < len.div_ceil(4) {
            return Token::Nak;
        }
        Token::Data(len)
    }

    /// The size of the packets of an OUT endpoint, and the data toggle that it expects.
    pub fn out_size(&self, n: usize) -> usize {
        packet_size(n, self.outs[n].ctl).max(1) as usize
    }
    pub fn expects_odd(&self, n: usize) -> bool {
        self.outs[n].ctl & DPID != 0
    }

    /// Collects the packet `in_token` announced. Returns its length and data toggle.
    pub fn take_in(&mut self, n: usize, into: &mut Vec<u8>) -> (usize, bool) {
        let Token::Data(len) = self.in_token(n) else { return (0, false) };
        let endpoint = &mut self.ins[n];
        let end = into.len() + len;
        for word in endpoint.fifo.drain(..len.div_ceil(4)) {
            into.extend_from_slice(&word.to_le_bytes());
        }
        into.truncate(end);
        let odd = endpoint.ctl & DPID != 0;
        endpoint.ctl ^= DPID;
        endpoint.unsent -= len as u32;
        endpoint.packets -= 1;
        if endpoint.packets == 0 {
            endpoint.ctl &= !EPENA;
            endpoint.int |= XFRC;
        }
        (len, odd)
    }

    pub fn out_token(&self, n: usize, len: usize) -> Token {
        let endpoint = &self.outs[n];
        if endpoint.ctl & USBAEP == 0 {
            return Token::Silent;
        }
        if endpoint.ctl & STALL != 0 {
            return Token::Stall;
        }
        let held = endpoint.ctl & NAKSTS != 0 || self.dctl & 1 << 3 != 0;
        // status, data and the status that ends the transfer
        if endpoint.ctl & EPENA == 0 || held || endpoint.packets == 0 || !self.rx_fits(2 + len.div_ceil(4)) {
            return Token::Nak;
        }
        Token::Data(len)
    }

    /// Delivers a packet `out_token` agreed to.
    pub fn give_out(&mut self, n: usize, packet: &[u8], odd: bool) {
        let endpoint = &mut self.outs[n];
        // A repeated data toggle marks a packet the device already has: acknowledged, not stored. Endpoint 0 follows
        // the host, which starts every data and status stage with DATA1.
        if n != 0 && odd != (endpoint.ctl & DPID != 0) {
            return;
        }
        endpoint.ctl ^= DPID;
        endpoint.packets = endpoint.packets.saturating_sub(1);
        endpoint.size = endpoint.size.saturating_sub(packet.len() as u32);
        let size_from = if n == 0 { self.ins[0].ctl } else { endpoint.ctl };
        let complete = endpoint.packets == 0 || packet.len() < packet_size(n, size_from) as usize;
        if complete {
            endpoint.ctl |= NAKSTS;
        }
        self.receive(OUT_DATA, n, packet, odd);
        if complete {
            self.receive(OUT_COMPLETE, n, &[], false);
        }
    }
}

fn packet_size(n: usize, ctl: u32) -> u32 {
    if n == 0 { 64 >> (ctl & 0b11) } else { (ctl & 0x7FF).min(MAX_PACKET as u32) }
}

/// DIEPCTL and DOEPCTL share their command bits.
fn write_control(ctl: &mut u32, int: &mut u32, n: usize, value: u32, writable: u32) {
    *ctl = *ctl & !writable | value & writable;
    if n == 0 {
        // firmware can only set it; the next SETUP packet clears it
        *ctl |= value & STALL;
    }
    for (command, bit, set) in [(CNAK, NAKSTS, false), (SNAK, NAKSTS, true), (SD0PID, DPID, false), (SD1PID, DPID, true)] {
        if value & command != 0 {
            *ctl = if set { *ctl | bit } else { *ctl & !bit };
        }
    }
    if value & EPDIS != 0 {
        if *ctl & EPENA != 0 {
            *ctl &= !EPENA;
            *int |= EPDISD;
        }
    } else {
        *ctl |= value & EPENA;
    }
}
/// What the wire needs, by the names it has here.
impl Controller for Device {
    fn pulled_up(&self) -> bool {
        self.pulled_up()
    }
    fn take_blink(&mut self) -> bool {
        self.take_blink()
    }
    fn address(&self) -> u8 {
        self.address()
    }
    fn bus_reset(&mut self) {
        self.bus_reset();
    }
    fn enumerated(&mut self, now: Ns) {
        self.enumerated(now);
    }
    fn setup_fits(&self) -> bool {
        self.setup_fits()
    }
    fn give_setup(&mut self, packet: [u8; 8]) {
        self.give_setup(packet);
    }
    fn in_token(&self, n: usize) -> Token {
        self.in_token(n)
    }
    fn out_token(&self, n: usize, len: usize) -> Token {
        self.out_token(n, len)
    }
    fn take_in(&mut self, n: usize, into: &mut Vec<u8>) -> (usize, bool) {
        self.take_in(n, into)
    }
    fn give_out(&mut self, n: usize, packet: &[u8], odd: bool) {
        self.give_out(n, packet, odd);
    }
    fn out_size(&self, n: usize) -> usize {
        self.out_size(n)
    }
    fn expects_odd(&self, n: usize) -> bool {
        self.expects_odd(n)
    }
}

