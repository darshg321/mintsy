//! The bus between the chip and a computer. It resets the bus and gives the device its address as soon as the computer has
//! the first question, and then turns the transfers of the computer into packets.
//!
//! What the computer asks for goes over the bus while it asks: the device takes or gives a packet when it is ready for it,
//! as long as the bus had the time to carry it. A real computer asks a silent device again and again; here it only asks
//! as often as it looks, so an idle port costs nothing.
use board::{Control, Ns};

/// Endpoints in each direction that a device can have (USB 2.0, 8.3.2.2).
const ENDPOINTS: usize = 16;
pub const FRAME_NS: Ns = 1_000_000;
/// The largest packet at full speed that is not isochronous.
pub const MAX_PACKET: usize = 64;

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

/// The register side of a USB device controller, as the bus sees it. Any controller that has this gets the computer's side,
/// `Wire`, for nothing.
pub trait Gadget {
    /// The device shows itself on the bus by pulling D+ up.
    fn pulled_up(&self) -> bool;
    /// True once after the pull-up dropped for less than the host's next look.
    fn take_blink(&mut self) -> bool;
    fn address(&self) -> u8;
    /// The host started a bus reset.
    fn bus_reset(&mut self);
    /// The host ended the bus reset and starts sending frames.
    fn enumerated(&mut self, now: Ns);
    fn setup_fits(&self) -> bool;
    fn give_setup(&mut self, packet: [u8; 8]);
    fn in_token(&self, endpoint: usize) -> Token;
    /// Collects the packet `in_token` announced. Returns its length and data toggle.
    fn take_in(&mut self, endpoint: usize, into: &mut Vec<u8>) -> (usize, bool);
    fn out_token(&self, endpoint: usize, len: usize) -> Token;
    /// Delivers a packet `out_token` agreed to.
    fn give_out(&mut self, endpoint: usize, packet: &[u8], odd: bool);
    /// The size of the packets of an OUT endpoint, and the data toggle that it expects.
    fn out_size(&self, endpoint: usize) -> usize;
    fn expects_odd(&self, endpoint: usize) -> bool;
}

const MS: Ns = 1_000_000;
/// The pull-up has to be there for this long before the device counts as plugged in. Computers look every millisecond or
/// so, and must not miss a device that left and came back between two looks. (A real hub waits 100 ms after that, USB 2.0,
/// 7.1.7.3, and the computer does so here too.)
const STEADY_NS: Ns = 2 * MS;
/// Length of a bus reset and the pause after it (USB 2.0, 7.1.7.5).
const RESET_NS: Ns = 10 * MS;
const RECOVERY_NS: Ns = 10 * MS;
/// A computer's driver hears of the end of a control transfer before it starts another, which takes it a few microframes. Firmware
/// counts on that: ST's library stalls endpoint 0 when a transfer is over and lets the next SETUP end the stall.
const PAUSE_NS: Ns = 250_000;
/// Time a device may take to start using a new address (USB 2.0, 9.2.6.3).
const ADDRESS_NS: Ns = 2 * MS;
/// Between two control transfers. The program that asks has to hear of the first one before it can start the next, and
/// firmware counts on having handled the end of one when the other begins (the ROM of the RP2040 stalls otherwise).
const PAUSE_NS: Ns = 100_000;
/// Longest silence in a control transfer (USB 2.0, 9.2.6.4).
const PATIENCE_NS: Ns = 500 * MS;
/// Whoever waits for an answer asks more often than this. The same request after a longer pause is a new one.
const FORGOTTEN_NS: Ns = 20 * MS;

const ADDRESS: u8 = 1;
const GET_DEVICE: [u8; 8] = [0x80, 6, 0, 1, 0, 0, 64, 0];
const SET_ADDRESS: [u8; 8] = [0, 5, ADDRESS, 0, 0, 0, 0, 0];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// No cable, or the device does not pull D+ up.
    Gone,
    /// It has just started to.
    Fresh,
    /// Plugged in, but the computer has not asked for anything. The bus is silent.
    Idle,
    Reset,
    Recovery,
    /// Our own questions: first the size of endpoint 0, then, after another reset, the address. Linux and Windows both do
    /// it in this order, and USB/IP keeps the resets and the address to itself.
    Probe,
    Address,
    /// The device has its address and may need a moment.
    Settling,
    Open,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    Setup,
    DataIn,
    DataOut,
    StatusIn,
    StatusOut,
}

struct Request {
    setup: [u8; 8],
    stage: Stage,
    /// What goes out, and how much of it did; or what came in.
    data: Vec<u8>,
    sent: usize,
    /// When the computer looked for the answer last.
    asked: Ns,
}

/// The computer's side of an endpoint.
#[derive(Clone, Copy, Default)]
struct Pipe {
    /// Data toggle of the next packet. `None`: whatever the device begins with.
    odd: Option<bool>,
    /// An empty packet that the device had no room for yet. Nothing else goes out before it.
    end_due: bool,
}

pub struct Wire {
    cable: bool,
    phase: Phase,
    /// End of the phase.
    timer: Option<Ns>,
    /// Endpoint 0 has told its size since the device was plugged in.
    is_probed: bool,
    ep0_size: usize,
    address: u8,
    is_configured: bool,
    request: Option<Request>,
    outs: [Pipe; ENDPOINTS],
    ins: [Pipe; ENDPOINTS],
    /// End of the last transaction.
    free_at: Ns,
    /// No computer asks its next question before this.
    asks_at: Ns,
}

impl Request {
    fn new(setup: [u8; 8], data: &[u8]) -> Self {
        Self { setup, stage: Stage::Setup, data: data.to_vec(), sent: 0, asked: 0 }
    }
    fn is_input(&self) -> bool {
        self.setup[0] & 0x80 != 0
    }
    /// wLength
    fn wanted(&self) -> usize {
        usize::from(u16::from_le_bytes([self.setup[6], self.setup[7]]))
    }
}

impl Default for Wire {
    fn default() -> Self {
        Self::new()
    }
}

impl Wire {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            cable: false,
            phase: Phase::Gone,
            timer: None,
            is_probed: false,
            ep0_size: MAX_PACKET,
            address: 0,
            is_configured: false,
            request: None,
            outs: Default::default(),
            ins: Default::default(),
            free_at: 0,
            asks_at: 0,
        }
    }

    /// Returns whether anything changed.
    pub fn set_cable(&mut self, connected: bool) -> bool {
        std::mem::replace(&mut self.cable, connected) != connected
    }
    pub fn is_attached(&self) -> bool {
        self.cable && !matches!(self.phase, Phase::Gone | Phase::Fresh)
    }
    pub fn is_configured(&self) -> bool {
        self.cable && self.is_configured
    }
    /// The computer is resetting the bus or sending frames.
    pub fn is_driven(&self) -> bool {
        !matches!(self.phase, Phase::Gone | Phase::Fresh | Phase::Idle)
    }
    pub fn next_event(&self) -> Option<Ns> {
        self.timer
    }

    pub fn lose_device(&mut self) {
        *self = Self { cable: self.cable, free_at: self.free_at, ..Self::new() };
    }

    /// Runs after every change of the device: notices it coming and going, and sends an empty packet that waits.
    pub fn follow(&mut self, now: Ns, device: &mut impl Gadget) {
        let blinked = device.take_blink();
        let is_there = self.cable && device.pulled_up();
        if self.phase != Phase::Gone && (blinked || !is_there) {
            self.lose_device();
        }
        if self.phase == Phase::Gone && is_there {
            self.enter(Phase::Fresh, now + STEADY_NS);
        }
        for n in 1..ENDPOINTS {
            if self.outs[n].end_due && self.send(now, device, n, &[]) {
                self.outs[n].end_due = false;
            }
        }
    }

    pub fn tick(&mut self, now: Ns, device: &mut impl Gadget) {
        if self.timer.is_none_or(|at| at > now) {
            return;
        }
        self.timer = None;
        match self.phase {
            Phase::Fresh => self.phase = Phase::Idle,
            Phase::Reset => {
                device.enumerated(now);
                self.enter(Phase::Recovery, now + RECOVERY_NS);
            }
            Phase::Recovery => {
                self.enter(if self.is_probed { Phase::Address } else { Phase::Probe }, now + PATIENCE_NS);
            }
            Phase::Settling => self.phase = Phase::Open,
            // no answer: start over when the computer asks again
            Phase::Probe | Phase::Address => self.phase = Phase::Idle,
            Phase::Gone | Phase::Idle | Phase::Open => {}
        }
    }

    fn enter(&mut self, phase: Phase, until: Ns) {
        (self.phase, self.timer) = (phase, Some(until));
    }

    fn reset_bus(&mut self, now: Ns, device: &mut impl Gadget) {
        self.enter(Phase::Reset, now + RESET_NS);
        (self.address, self.is_configured, self.request) = (0, false, None);
        (self.outs, self.ins) = Default::default();
        device.bus_reset();
    }

    /// Bus time for a transaction with `len` data bytes. A full-speed byte takes 667 ns and a transaction 13 bytes of
    /// overhead (USB 2.0, table 5-9); two more stand for what is lost at the end of a frame, where only 19 full packets fit.
    /// The time since the last look counts, up to one frame of it.
    fn take_time(&mut self, now: Ns, len: usize) -> bool {
        if self.free_at > now {
            return false;
        }
        self.free_at = self.free_at.max(now.saturating_sub(FRAME_NS)) + (15 + len as Ns) * 2_000 / 3;
        true
    }

    // ---- control transfers -------------------------------------------------------------------------------------------

    pub fn control(&mut self, now: Ns, device: &mut impl Gadget, setup: [u8; 8], data: &[u8]) -> Control {
        match self.phase {
            Phase::Idle => self.reset_bus(now, device),
            Phase::Probe => match self.request(now, device, GET_DEVICE, &[]) {
                Control::Done(answer) if answer.len() >= 8 => {
                    self.is_probed = true;
                    self.reset_bus(now, device);
                }
                Control::Later => {}
                _ => self.phase = Phase::Idle,
            },
            Phase::Address => match self.request(now, device, SET_ADDRESS, &[]) {
                Control::Done(_) => self.enter(Phase::Settling, now + ADDRESS_NS),
                Control::Later => {}
                Control::Stall => self.phase = Phase::Idle,
            },
            Phase::Open => return self.request(now, device, setup, data),
            Phase::Gone | Phase::Fresh | Phase::Reset | Phase::Recovery | Phase::Settling => {}
        }
        Control::Later
    }

    /// Starts a request or goes on with it.
    fn request(&mut self, now: Ns, device: &mut impl Gadget, setup: [u8; 8], data: &[u8]) -> Control {
        let is_same = |request: &Request| {
            request.setup == setup && (request.is_input() || request.data == data) && now <= request.asked + FORGOTTEN_NS
        };
        let mut request = self.request.take().filter(is_same).unwrap_or_else(|| Request::new(setup, data));
        request.asked = now;
        let answer = self.go_on(now, device, &mut request);
        if answer != Control::Later {
            self.asks_at = now + PAUSE_NS;
        }
        if answer != Control::Later {
            self.free_at = self.free_at.max(now) + PAUSE_NS;
        }
        match &answer {
            Control::Later => self.request = Some(request),
            Control::Done(data) => self.learn(setup, data),
            Control::Stall => {}
        }
        answer
    }

    fn go_on(&mut self, now: Ns, device: &mut impl Gadget, request: &mut Request) -> Control {
        // a device that uses another address stays silent; it may switch before SET_ADDRESS is over
        if device.address() != self.address && request.setup[..2] != SET_ADDRESS[..2] {
            return Control::Later;
        }
        loop {
            let chunk = (request.data.len() - request.sent).min(self.ep0_size);
            let token = match request.stage {
                Stage::Setup if now >= self.asks_at && device.setup_fits() => Token::Data(8),
                Stage::Setup => Token::Nak,
                Stage::DataIn | Stage::StatusIn => device.in_token(0),
                Stage::DataOut => device.out_token(0, chunk),
                Stage::StatusOut => device.out_token(0, 0),
            };
            match token {
                Token::Stall => return Control::Stall,
                Token::Data(len) if self.take_time(now, len) => {}
                _ => return Control::Later,
            }
            match request.stage {
                Stage::Setup => {
                    device.give_setup(request.setup);
                    request.stage = match request.is_input() {
                        true if request.wanted() > 0 => Stage::DataIn,
                        false if !request.data.is_empty() => Stage::DataOut,
                        _ => Stage::StatusIn,
                    };
                }
                Stage::DataIn => {
                    let (len, _) = device.take_in(0, &mut request.data);
                    if len < self.ep0_size || request.data.len() >= request.wanted() {
                        request.stage = Stage::StatusOut;
                    }
                }
                Stage::DataOut => {
                    device.give_out(0, &request.data[request.sent..][..chunk], true);
                    request.sent += chunk;
                    if request.sent == request.data.len() {
                        request.stage = Stage::StatusIn;
                    }
                }
                Stage::StatusIn => {
                    device.take_in(0, &mut Vec::new());
                    return Control::Done(Vec::new());
                }
                Stage::StatusOut => {
                    device.give_out(0, &[], true);
                    return Control::Done(std::mem::take(&mut request.data));
                }
            }
        }
    }

    /// What a computer remembers of a request that went well.
    fn learn(&mut self, setup: [u8; 8], answer: &[u8]) {
        let first = Pipe { odd: Some(false), end_due: false };
        match (setup, answer) {
            // the size of endpoint 0 is in the device descriptor
            ([0x80, 6, _, 1, ..], [_, _, _, _, _, _, _, size, ..]) => {
                self.ep0_size = usize::from(*size).clamp(8, MAX_PACKET);
            }
            ([0x00, 5, address, ..], _) => self.address = address & 0x7F,
            // USB 2.0, 9.1.1.5 and 9.4.5: all endpoints begin with DATA0 after a new configuration, one after its halt
            ([0x00, 9, value, ..], _) => {
                self.is_configured = value != 0;
                (self.outs, self.ins) = ([first; ENDPOINTS], [first; ENDPOINTS]);
            }
            ([0x02, 1, 0, _, endpoint, ..], _) => {
                let pipes = if endpoint & 0x80 != 0 { &mut self.ins } else { &mut self.outs };
                if let Some(pipe) = pipes.get_mut(usize::from(endpoint & 0x0F)) {
                    *pipe = first;
                }
            }
            // some of the endpoints begin again; which ones is in the descriptors
            ([0x01, 11, ..], _) => self.ins.iter_mut().chain(&mut self.outs).for_each(|pipe| pipe.odd = None),
            _ => {}
        }
    }

    // ---- data ---------------------------------------------------------------------------------------------------------

    fn is_open(&self, device: &impl Gadget) -> bool {
        self.phase == Phase::Open && device.address() == self.address
    }
    fn pipe(endpoint: u8) -> Option<usize> {
        Some(usize::from(endpoint & 0x0F)).filter(|n| (1..ENDPOINTS).contains(n))
    }

    pub fn is_halted(&self, device: &impl Gadget, endpoint: u8) -> bool {
        let Some(n) = Self::pipe(endpoint).filter(|_| self.is_open(device)) else { return false };
        let token = if endpoint & 0x80 != 0 { device.in_token(n) } else { device.out_token(n, 0) };
        token == Token::Stall
    }

    /// One packet, if the device takes it now.
    fn send(&mut self, now: Ns, device: &mut impl Gadget, n: usize, packet: &[u8]) -> bool {
        if !self.is_open(device)
            || !matches!(device.out_token(n, packet.len()), Token::Data(_))
            || !self.take_time(now, packet.len())
        {
            return false;
        }
        let odd = self.outs[n].odd.unwrap_or_else(|| device.expects_odd(n));
        device.give_out(n, packet, odd);
        self.outs[n].odd = Some(!odd);
        true
    }

    pub fn bulk_out(&mut self, now: Ns, device: &mut impl Gadget, endpoint: u8, data: &[u8]) -> usize {
        let Some(n) = Self::pipe(endpoint) else { return 0 };
        if self.outs[n].end_due {
            return 0;
        }
        if data.is_empty() {
            self.outs[n].end_due = !self.send(now, device, n, &[]);
            return 0;
        }
        let size = device.out_size(n);
        data.chunks(size).take_while(|packet| self.send(now, device, n, packet)).map(<[u8]>::len).sum()
    }

    pub fn bulk_in(&mut self, now: Ns, device: &mut impl Gadget, endpoint: u8) -> Option<Vec<u8>> {
        let n = Self::pipe(endpoint).filter(|_| self.is_open(device))?;
        while let Token::Data(len) = device.in_token(n) {
            if !self.take_time(now, len) {
                break;
            }
            let mut packet = Vec::with_capacity(len.next_multiple_of(4));
            let (_, odd) = device.take_in(n, &mut packet);
            let expected = self.ins[n].odd.replace(!odd);
            // the computer takes a packet with the wrong toggle for one that it already has
            if expected.is_none_or(|expected| expected == odd) {
                return Some(packet);
            }
        }
        None
    }
}
