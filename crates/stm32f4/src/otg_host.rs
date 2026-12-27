//! The PC at the other end of the cable. It enumerates the device with the control transfers a Linux host would send,
//! finds the serial port (CDC ACM) in the descriptors that come back, opens it and moves bytes.
//!
//! A real host polls a silent device all the time. This one waits for the device to have an answer and then charges
//! the bus time the transfer takes, so an idle port costs nothing.
use super::device::{Device, ENDPOINTS, FRAME_NS, MAX_PACKET, Token};
use board::Ns;
use std::collections::VecDeque;

const MS: Ns = 1_000_000;
/// Contact bounce after plugging in (USB 2.0, 7.1.7.3).
const DEBOUNCE_NS: Ns = 100 * MS;
/// Length of a bus reset and the pause after it (USB 2.0, 7.1.7.5).
const RESET_NS: Ns = 10 * MS;
const RECOVERY_NS: Ns = 10 * MS;
/// Time a device may take to start using a new address (USB 2.0, 9.2.6.3).
const ADDRESS_NS: Ns = 2 * MS;
/// Host software between two control transfers.
const THINK_NS: Ns = 125_000;
/// Longest silence in a control transfer (USB 2.0, 9.2.6.4).
const PATIENCE_NS: Ns = 500 * MS;
/// After three failed attempts, try again at this pace.
const RETRY_NS: Ns = 1_000 * MS;
/// Received bytes nobody has fetched. Beyond this the host stops asking for more, as a full tty buffer does.
const RECEIVE_LIMIT: usize = 64 * 1024;

const ADDRESS: u8 = 1;
/// 115200 baud, one stop bit, no parity, eight bits. Meaningless over USB, but every host sends it.
const LINE_CODING: [u8; 7] = [0x00, 0xC2, 0x01, 0x00, 0, 0, 8];
const DTR_AND_RTS: u16 = 0b11;

/// What the device says about itself.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Identity {
    pub vendor: u16,
    pub product: u16,
    pub manufacturer_name: String,
    pub product_name: String,
    pub serial: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Phase {
    /// No cable, or the device does not pull D+ up.
    Detached,
    Debounce,
    Reset,
    /// Nothing to send until the timer expires; `step` comes next.
    Pause,
    Control,
    Open,
    /// Enumerated, but without a serial port (mass storage mode, for instance).
    Foreign,
}

/// The conversation, in order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    /// Reads the size of endpoint 0. Linux and Windows both reset the bus again afterwards.
    Probe,
    Address,
    Device,
    ConfigHeader,
    Config,
    Languages,
    /// Manufacturer, product, serial number.
    Text(usize),
    Configure,
    LineCoding,
    LineState,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    Setup,
    DataIn,
    DataOut,
    StatusIn,
    StatusOut,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Transaction {
    Setup,
    ControlIn,
    ControlOut,
    BulkIn,
    BulkOut,
    /// CDC notifications such as "carrier detected". Taken so that the device is not left waiting, then ignored.
    Notice,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct SerialPort {
    control_interface: u16,
    notice_in: Option<usize>,
    bulk_in: usize,
    bulk_out: usize,
    out_size: usize,
}

pub(super) struct Host {
    cable: bool,
    phase: Phase,
    /// End of the phase, or of the host's patience during a control transfer.
    timer: Option<Ns>,
    /// Transaction on the bus and when it ends.
    wire: Option<(Ns, Transaction)>,
    wire_free: Ns,
    failures: u32,

    step: Step,
    stage: Stage,
    setup: [u8; 8],
    control: Vec<u8>,
    sent: usize,

    address: u8,
    ep0_size: usize,
    config_len: u16,
    config_value: u16,
    text_index: [u8; 3],
    language: u16,
    identity: Identity,
    port: Option<SerialPort>,

    to_device: VecDeque<u8>,
    from_device: Vec<u8>,
    out_odd: bool,
    in_odd: bool,
    /// The last OUT packet was full, so only an empty one tells the device that the data ends here.
    end_due: bool,
    in_was_last: bool,
}

impl Host {
    pub fn new() -> Self {
        Self {
            cable: false,
            phase: Phase::Detached,
            timer: None,
            wire: None,
            wire_free: 0,
            failures: 0,
            step: Step::Probe,
            stage: Stage::Setup,
            setup: [0; 8],
            control: Vec::new(),
            sent: 0,
            address: 0,
            ep0_size: MAX_PACKET,
            config_len: 0,
            config_value: 0,
            text_index: [0; 3],
            language: 0,
            identity: Identity::default(),
            port: None,
            to_device: VecDeque::new(),
            from_device: Vec::new(),
            out_odd: false,
            in_odd: false,
            end_due: false,
            in_was_last: false,
        }
    }

    /// Returns whether anything changed.
    pub fn set_cable(&mut self, connected: bool) -> bool {
        std::mem::replace(&mut self.cable, connected) != connected
    }

    pub fn send(&mut self, data: &[u8]) {
        self.to_device.extend(data);
    }

    /// Received bytes, and whether the host had stopped listening because there were too many.
    pub fn take(&mut self) -> (Vec<u8>, bool) {
        let was_full = self.from_device.len() >= RECEIVE_LIMIT;
        (std::mem::take(&mut self.from_device), was_full)
    }

    pub fn is_open(&self) -> bool {
        self.cable && self.phase == Phase::Open
    }

    pub fn identity(&self) -> Option<&Identity> {
        matches!(self.phase, Phase::Open | Phase::Foreign).then_some(&self.identity)
    }

    /// The host is resetting the bus or sending frames.
    pub fn drives_bus(&self) -> bool {
        !matches!(self.phase, Phase::Detached | Phase::Debounce)
    }

    pub fn next_event(&self) -> Option<Ns> {
        super::earliest(self.wire.map(|(at, _)| at), self.timer)
    }

    pub fn lose_device(&mut self) {
        self.phase = Phase::Detached;
        self.timer = None;
        self.wire = None;
        self.failures = 0;
    }

    /// Runs after every change of the device: notices it coming and going and starts the next transaction.
    pub fn follow(&mut self, now: Ns, device: &mut Device) {
        let blinked = device.take_blink();
        if !self.cable || !device.pulled_up() || blinked {
            if self.phase != Phase::Detached {
                self.lose_device();
            }
            if !self.cable || !device.pulled_up() {
                return;
            }
        }
        if self.phase == Phase::Detached {
            self.phase = Phase::Debounce;
            self.timer = Some(now + DEBOUNCE_NS);
        }
        if self.wire.is_none() {
            self.wire = self.upcoming(device).map(|(transaction, len)| (self.end_of(now, len, device), transaction));
        }
    }

    pub fn tick(&mut self, now: Ns, device: &mut Device) {
        if let Some((_, transaction)) = self.wire.take_if(|(at, _)| *at <= now) {
            self.wire_free = now;
            self.finish(now, device, transaction);
        }
        if self.timer.is_some_and(|at| at <= now) {
            self.timer = None;
            self.expired(now, device);
        }
    }

    // ---- bus time ----

    /// When a transaction with `len` data bytes ends if it starts as soon as the bus is free. A full-speed byte takes
    /// 667 ns and a transaction 13 bytes of overhead (USB 2.0, table 5-9), which leaves room for 19 full packets per
    /// frame. Transactions do not cross the start of a frame.
    fn end_of(&self, now: Ns, len: usize, device: &Device) -> Ns {
        let duration = (13 + len as Ns) * 2_000 / 3;
        let start = now.max(self.wire_free);
        let frame_end = device.frame_start(start) + FRAME_NS;
        if start + duration > frame_end { frame_end + duration } else { start + duration }
    }

    /// The next transaction the device would not answer with a NAK, and its size.
    fn upcoming(&self, device: &Device) -> Option<(Transaction, usize)> {
        // a device that uses another address stays silent; it may switch before the host counts SET_ADDRESS as done
        if device.address() != self.address && self.step != Step::Address {
            return None;
        }
        let answers = |token, transaction| match token {
            Token::Data(len) => Some((transaction, len)),
            Token::Stall => Some((transaction, 0)),
            Token::Nak | Token::Silent => None,
        };
        match (self.phase, self.stage) {
            (Phase::Control, Stage::Setup) => device.setup_fits().then_some((Transaction::Setup, 8)),
            (Phase::Control, Stage::DataIn | Stage::StatusIn) => answers(device.in_token(0), Transaction::ControlIn),
            (Phase::Control, Stage::DataOut | Stage::StatusOut) => {
                answers(device.out_token(0, self.control_chunk().len()), Transaction::ControlOut)
            }
            (Phase::Open, _) => self.upcoming_serial(device),
            _ => None,
        }
    }

    fn upcoming_serial(&self, device: &Device) -> Option<(Transaction, usize)> {
        let port = self.port.as_ref()?;
        let ready = |token| match token {
            Token::Data(len) => Some(len),
            _ => None,
        };
        let input = || {
            let room = self.from_device.len() < RECEIVE_LIMIT;
            Some((Transaction::BulkIn, ready(device.in_token(port.bulk_in)).filter(|_| room)?))
        };
        let output = || {
            let len = self.to_device.len().min(port.out_size);
            let wanted = len > 0 || self.end_due;
            Some((Transaction::BulkOut, ready(device.out_token(port.bulk_out, len)).filter(|_| wanted)?))
        };
        // take turns, so that neither direction starves the other
        let bulk = if self.in_was_last { output().or_else(input) } else { input().or_else(output) };
        bulk.or_else(|| Some((Transaction::Notice, ready(device.in_token(port.notice_in?))?)))
    }

    fn control_chunk(&self) -> &[u8] {
        if self.stage != Stage::DataOut {
            return &[];
        }
        &self.control[self.sent..self.control.len().min(self.sent + self.ep0_size)]
    }

    // ---- transactions ----

    /// The time of a transaction is up. The device may have changed its mind meanwhile; then nothing happened and the
    /// host tries again.
    fn finish(&mut self, now: Ns, device: &mut Device, transaction: Transaction) {
        match (transaction, self.port) {
            (Transaction::Setup, _) => {
                if device.setup_fits() {
                    device.give_setup(self.setup);
                    self.stage = match (self.setup[0] & 0x80 != 0, self.wanted()) {
                        (_, 0) => Stage::StatusIn,
                        (true, _) => Stage::DataIn,
                        (false, _) => Stage::DataOut,
                    };
                    self.timer = Some(now + PATIENCE_NS);
                }
            }
            (Transaction::ControlIn, _) => self.finish_control_in(now, device),
            (Transaction::ControlOut, _) => self.finish_control_out(now, device),
            (Transaction::BulkIn, Some(port)) => {
                let before = self.from_device.len();
                if let Token::Data(_) = device.in_token(port.bulk_in) {
                    let (_, odd) = device.take_in(port.bulk_in, &mut self.from_device);
                    if odd == self.in_odd {
                        self.in_odd = !self.in_odd;
                    } else {
                        // a packet we already have, by its toggle
                        self.from_device.truncate(before);
                    }
                }
                self.in_was_last = true;
            }
            (Transaction::BulkOut, Some(port)) => {
                let len = self.to_device.len().min(port.out_size);
                if let Token::Data(_) = device.out_token(port.bulk_out, len) {
                    let mut packet = [0; MAX_PACKET];
                    for (to, from) in packet.iter_mut().zip(self.to_device.drain(..len)) {
                        *to = from;
                    }
                    device.give_out(port.bulk_out, &packet[..len], self.out_odd);
                    self.out_odd = !self.out_odd;
                    self.end_due = len == port.out_size && self.to_device.is_empty();
                }
                self.in_was_last = false;
            }
            (Transaction::Notice, Some(port)) => {
                if let Some(endpoint) = port.notice_in {
                    device.take_in(endpoint, &mut Vec::new());
                }
            }
            (_, None) => {}
        }
    }

    fn finish_control_in(&mut self, now: Ns, device: &mut Device) {
        match device.in_token(0) {
            Token::Stall => self.answered(now, device, false),
            Token::Data(_) if self.stage == Stage::StatusIn => {
                device.take_in(0, &mut Vec::new());
                self.answered(now, device, true);
            }
            Token::Data(_) => {
                let (len, _) = device.take_in(0, &mut self.control);
                self.timer = Some(now + PATIENCE_NS);
                if len < self.ep0_size || self.control.len() >= self.wanted() {
                    self.stage = Stage::StatusOut;
                }
            }
            Token::Nak | Token::Silent => {}
        }
    }

    fn finish_control_out(&mut self, now: Ns, device: &mut Device) {
        let len = self.control_chunk().len();
        match device.out_token(0, len) {
            Token::Stall => self.answered(now, device, false),
            Token::Data(_) => {
                device.give_out(0, self.control_chunk(), true);
                self.timer = Some(now + PATIENCE_NS);
                if self.stage == Stage::StatusOut {
                    self.answered(now, device, true);
                    return;
                }
                self.sent += len;
                if self.sent == self.control.len() {
                    self.stage = Stage::StatusIn;
                }
            }
            Token::Nak | Token::Silent => {}
        }
    }

    /// wLength of the running control transfer.
    fn wanted(&self) -> usize {
        usize::from(u16::from_le_bytes([self.setup[6], self.setup[7]]))
    }

    // ---- enumeration ----

    fn expired(&mut self, now: Ns, device: &mut Device) {
        match self.phase {
            Phase::Debounce => self.reset_bus(now, device, Step::Probe),
            Phase::Reset => {
                device.enumerated(now);
                self.pause(now, RECOVERY_NS, self.step);
            }
            Phase::Pause => self.request(now),
            Phase::Control => self.give_up(now, device),
            Phase::Detached | Phase::Open | Phase::Foreign => {}
        }
    }

    fn reset_bus(&mut self, now: Ns, device: &mut Device, next: Step) {
        self.wire = None;
        self.phase = Phase::Reset;
        self.step = next;
        self.address = 0;
        self.timer = Some(now + RESET_NS);
        device.bus_reset();
    }

    fn pause(&mut self, now: Ns, length: Ns, next: Step) {
        self.phase = Phase::Pause;
        self.step = next;
        self.timer = Some(now + length);
    }

    /// The device made no sense or did not answer: start over, less eagerly after a few attempts.
    fn give_up(&mut self, now: Ns, device: &mut Device) {
        self.failures += 1;
        if self.failures < 3 {
            self.reset_bus(now, device, Step::Probe);
        } else {
            self.wire = None;
            self.phase = Phase::Debounce;
            self.timer = Some(now + RETRY_NS);
        }
    }

    /// Starts the control transfer of the current step.
    fn request(&mut self, now: Ns) {
        const GET_DESCRIPTOR: u8 = 6;
        let interface = self.port.map_or(0, |port| port.control_interface);
        let (kind, request, value, index, length) = match self.step {
            Step::Probe => (0x80, GET_DESCRIPTOR, 0x0100, 0, 64),
            Step::Address => (0x00, 5, u16::from(ADDRESS), 0, 0),
            Step::Device => (0x80, GET_DESCRIPTOR, 0x0100, 0, 18),
            Step::ConfigHeader => (0x80, GET_DESCRIPTOR, 0x0200, 0, 9),
            Step::Config => (0x80, GET_DESCRIPTOR, 0x0200, 0, self.config_len),
            Step::Languages => (0x80, GET_DESCRIPTOR, 0x0300, 0, 255),
            Step::Text(which) => (0x80, GET_DESCRIPTOR, 0x0300 | u16::from(self.text_index[which]), self.language, 255),
            Step::Configure => (0x00, 9, self.config_value, 0, 0),
            // CDC PSTN 1.2, 6.3: SET_LINE_CODING and SET_CONTROL_LINE_STATE
            Step::LineCoding => (0x21, 0x20, 0, interface, LINE_CODING.len() as u16),
            Step::LineState => (0x21, 0x22, DTR_AND_RTS, interface, 0),
        };
        let [value, index, length] = [value, index, length].map(u16::to_le_bytes);
        self.setup = [kind, request, value[0], value[1], index[0], index[1], length[0], length[1]];
        self.control.clear();
        self.sent = 0;
        if self.step == Step::LineCoding {
            self.control.extend_from_slice(&LINE_CODING);
        }
        self.phase = Phase::Control;
        self.stage = Stage::Setup;
        self.timer = Some(now + PATIENCE_NS);
    }

    /// The control transfer ended, with a stall if not `ok`. Decides what to ask next.
    fn answered(&mut self, now: Ns, device: &mut Device, ok: bool) {
        self.timer = None;
        let data = std::mem::take(&mut self.control);
        let word = |at: usize| u16::from_le_bytes([data[at], data[at + 1]]);
        let next = match self.step {
            Step::Probe if ok && data.len() >= 8 => {
                self.ep0_size = usize::from(data[7]).clamp(8, MAX_PACKET);
                self.reset_bus(now, device, Step::Address);
                None
            }
            Step::Address if ok => {
                self.address = ADDRESS;
                self.pause(now, ADDRESS_NS, Step::Device);
                None
            }
            Step::Device if ok && data.len() == 18 => {
                self.identity = Identity { vendor: word(8), product: word(10), ..Identity::default() };
                self.text_index = [data[14], data[15], data[16]];
                Some(Step::ConfigHeader)
            }
            Step::ConfigHeader if ok && data.len() == 9 && word(2) >= 9 => {
                self.config_len = word(2);
                Some(Step::Config)
            }
            Step::Config if ok && data.len() == usize::from(self.config_len) => {
                self.config_value = u16::from(data[5]);
                self.port = find_serial_port(&data);
                Some(Step::Languages)
            }
            // text is optional: a device without it just stays anonymous
            Step::Languages if ok && data.len() >= 4 => {
                self.language = word(2);
                Some(self.text_from(0))
            }
            Step::Languages => Some(Step::Configure),
            Step::Text(which) => {
                if ok {
                    let text = text_of(&data);
                    match which {
                        0 => self.identity.manufacturer_name = text,
                        1 => self.identity.product_name = text,
                        _ => self.identity.serial = text,
                    }
                }
                Some(self.text_from(which + 1))
            }
            Step::Configure if ok => {
                self.out_odd = false;
                self.in_odd = false;
                self.end_due = false;
                self.failures = 0;
                if self.port.is_none() {
                    self.phase = Phase::Foreign;
                }
                self.port.map(|_| Step::LineCoding)
            }
            // cdc_acm opens the port even if the device refuses these two
            Step::LineCoding => Some(Step::LineState),
            Step::LineState => {
                self.phase = Phase::Open;
                None
            }
            _ => {
                self.give_up(now, device);
                None
            }
        };
        if let Some(step) = next {
            self.pause(now, THINK_NS, step);
        }
        self.control = data;
    }

    /// The first text at or after `which` that the device has, or the step after them.
    fn text_from(&self, which: usize) -> Step {
        (which..3).find(|&n| self.text_index[n] != 0).map_or(Step::Configure, Step::Text)
    }
}

/// String descriptors hold UTF-16 after two bytes of header.
fn text_of(descriptor: &[u8]) -> String {
    let units = descriptor.get(2..).unwrap_or(&[]).as_chunks().0.iter().map(|pair| u16::from_le_bytes(*pair));
    char::decode_utf16(units).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

/// Looks for a CDC ACM function: a control interface (class 2, subclass 2) and a data interface (class 10) with one
/// bulk endpoint each way. Other functions of a composite device are skipped.
fn find_serial_port(config: &[u8]) -> Option<SerialPort> {
    const INTERFACE: u8 = 4;
    const ENDPOINT: u8 = 5;
    const BULK: u8 = 2;
    const INTERRUPT: u8 = 3;
    let mut control = None;
    let mut notice = None;
    let (mut bulk_in, mut bulk_out) = (None, None);
    let mut class = (0, 0);
    let mut rest = config;
    while let [len, kind, ..] = *rest {
        let Some(entry) = rest.get(..usize::from(len)).filter(|entry| entry.len() >= 2) else { break };
        rest = &rest[entry.len()..];
        match (kind, entry) {
            (INTERFACE, &[_, _, number, _, _, major, minor, ..]) => {
                class = (major, minor);
                if class == (2, 2) && control.is_none() {
                    control = Some(u16::from(number));
                }
            }
            (ENDPOINT, &[_, _, address, attributes, size, _, ..]) => {
                let number = usize::from(address & 0xF);
                if number >= ENDPOINTS {
                    continue;
                }
                match (class.0, address & 0x80 != 0, attributes & 0b11) {
                    (2, true, INTERRUPT) => notice = notice.or(Some(number)),
                    (10, true, BULK) => bulk_in = bulk_in.or(Some(number)),
                    (10, false, BULK) => bulk_out = bulk_out.or(Some((number, usize::from(size)))),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    let (bulk_out, out_size) = bulk_out?;
    Some(SerialPort {
        control_interface: control?,
        notice_in: notice,
        bulk_in: bulk_in?,
        bulk_out,
        out_size: out_size.clamp(1, MAX_PACKET),
    })
}
