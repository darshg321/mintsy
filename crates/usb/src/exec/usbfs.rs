//! The kernel's side of `/dev/bus/usb`: what libusb asks with `ioctl` is answered from here. The structs and numbers are
//! those of `linux/usbdevice_fs.h`, on 64-bit machines.
//!
//! The file of a device holds its descriptors, for programs that read them there. The first request that has to do with more
//! than the address swaps the file that the program has open for a pipe of its own, which `poll` can wait for
//! (`linux::Gate`).
use super::caller::{Caller, long, word};
use crate::transfer::{Transfer, Trouble};
use crate::{Computer, Description, Ending};
use board::Ns;
use linux::error::{EAGAIN, EBUSY, EFAULT, EINVAL, ENODATA, ENODEV, ENOENT, ENOTTY, EPIPE, ESHUTDOWN, ETIMEDOUT};
use linux::{Answer, Call, Gate};
use std::collections::{BTreeSet, VecDeque};

/// Group of the requests, `'U'`.
pub(super) const GROUP: u8 = 0x55;

/// Requests by their number within the group.
const CONTROL: u8 = 0;
const BULK: u8 = 2;
const RESET_ENDPOINT: u8 = 3;
const SET_INTERFACE: u8 = 4;
const SET_CONFIGURATION: u8 = 5;
const GET_DRIVER: u8 = 8;
const SUBMIT: u8 = 10;
const DISCARD: u8 = 11;
const REAP: u8 = 12;
const REAP_NOW: u8 = 13;
const CLAIM: u8 = 15;
const RELEASE: u8 = 16;
const CONNECT_INFO: u8 = 17;
const TO_DRIVER: u8 = 18;
const RESET: u8 = 20;
const CLEAR_HALT: u8 = 21;
const DISCONNECT: u8 = 22;
const CONNECT: u8 = 23;
const CAPABILITIES: u8 = 26;
const DISCONNECT_CLAIM: u8 = 27;
const DROP_PRIVILEGES: u8 = 30;
const SPEED: u8 = 31;

/// Capabilities: empty packets at the end, transfers of any size, reaping after the device is gone.
const CAN: u32 = 0x01 | 0x04 | 0x10;
/// The largest transfer that Linux takes, `usbfs_memory_mb`.
const MOST: usize = 16 << 20;

/// `struct usbdevfs_urb`.
const URB: usize = 56;
const STATUS: u64 = 4;
const ACTUAL_LENGTH: u64 = 28;
const KIND_INTERRUPT: u8 = 1;
const KIND_CONTROL: u8 = 2;
const KIND_BULK: u8 = 3;
const SHORT_NOT_OK: u32 = 0x01;
const ZERO_PACKET: u32 = 0x40;
/// `EREMOTEIO`: less came than was asked for.
const SHORT: i32 = 121;

/// Bytes that go to a program right after it asked.
type Reply = Result<i64, i32>;

struct Urb {
    /// Of the transfer in `Computer`.
    id: u64,
    /// Where the program has its struct, and where the data goes.
    address: u64,
    buffer: u64,
    length: usize,
    flags: u32,
    input: bool,
    since: Ns,
}

/// A call that ends with the transfer it started.
struct Waiting {
    call: u64,
    id: u64,
    until: Ns,
    /// Data goes there.
    buffer: u64,
}

/// A device that a program has open.
pub(super) struct Handle {
    /// Number in `Computer`.
    pub device: usize,
    address: u8,
    /// Identity of the program's file: file system and number.
    pub file: (u64, u64),
    /// `None` when the device has been unplugged.
    gate: Option<Gate>,
    /// Interfaces that the program has claimed.
    pub claims: BTreeSet<u8>,
    pending: Vec<Urb>,
    ended: VecDeque<(Urb, Ending)>,
    waiting: Vec<Waiting>,
    /// Endings for `waiting`.
    answers: Vec<(u64, Ending)>,
}

/// libusb 0.1 asks for the address before it reads the descriptors, so the file must stay what it is.
pub(super) fn answer_address(call: &Call, address: u8) -> Option<Answer> {
    (call.args[1] as u8 == CONNECT_INFO).then(|| {
        let info = [u32::from(address).to_ne_bytes(), [0; 4]].concat();
        Caller(call.thread).write(call.args[2], &info).map_or(Answer::Error(EFAULT), |()| Answer::Value(0))
    })
}

/// What a call needs besides the device.
pub(super) struct Context<'a> {
    pub computer: &'a mut Computer,
    pub now: Ns,
    /// Interfaces of the device that others have claimed.
    pub taken: BTreeSet<u8>,
    /// For the next transfer.
    pub next: &'a mut u64,
}
impl Context<'_> {
    fn number(&mut self) -> u64 {
        *self.next += 1;
        *self.next
    }
}

impl Handle {
    pub fn new(device: usize, address: u8, file: (u64, u64), gate: Gate) -> Self {
        Self {
            device,
            address,
            file,
            gate: Some(gate),
            claims: BTreeSet::new(),
            pending: Vec::new(),
            ended: VecDeque::new(),
            waiting: Vec::new(),
            answers: Vec::new(),
        }
    }
    /// The program has closed it.
    pub fn is_closed(&self) -> bool {
        self.gate.as_ref().is_some_and(Gate::is_closed)
    }
    /// What it left is given up. A driver that was sent away stays away.
    pub fn close(&mut self, computer: &mut Computer) {
        for urb in self.pending.drain(..) {
            computer.cancel(urb.id);
        }
    }
    /// The device is gone, and `poll` tells the program so.
    pub fn unplug(&mut self) {
        self.gate = None;
        self.claims.clear();
    }
    /// Since when a program waits for its latest transfer.
    pub fn waits_since(&self) -> Option<Ns> {
        self.pending.last().map(|urb| urb.since)
    }

    /// Tells a program that waits with `poll` whether there is something to reap.
    fn show(&mut self) {
        if let Some(gate) = &mut self.gate {
            // this cannot fail with a pipe that is as we left it, and a program that waits in vain has a timeout
            let _ = gate.set_ready(!self.ended.is_empty());
        }
    }

    /// A transfer ended. True when it was one of this program.
    pub fn finish(&mut self, id: u64, ending: &Ending) -> bool {
        if let Some(at) = self.pending.iter().position(|urb| urb.id == id) {
            let urb = self.pending.remove(at);
            self.ended.push_back((urb, ending.clone()));
            self.show();
        } else if self.waiting.iter().any(|waiting| waiting.id == id) {
            self.answers.push((id, ending.clone()));
        } else {
            return false;
        }
        true
    }

    /// `None` when the answer has to wait: ask again after the board has run on.
    pub fn answer(&mut self, call: &Call, context: &mut Context) -> Option<Answer> {
        let caller = Caller(call.thread);
        let (request, argument) = (call.args[1] as u8, call.args[2]);
        if let Some(answer) = answer_address(call, self.address) {
            return Some(answer);
        }
        if let Some(at) = self.waiting.iter().position(|waiting| waiting.call == call.id) {
            return self.go_on(at, caller, context);
        }
        let here = self.gate.is_some();
        let device = context.computer.devices().find(|(number, ..)| here && *number == self.device);
        let Some(device) = device.map(|(.., device)| device.clone()) else {
            // transfers that ended with the device can still be fetched
            return Some(match request {
                REAP | REAP_NOW => self.reap(caller, argument).unwrap_or(Answer::Error(ENODEV)),
                DISCARD => Answer::Error(EINVAL),
                RELEASE => Answer::Value(0),
                _ => Answer::Error(ENODEV),
            });
        };
        let transfer = match request {
            REAP | REAP_NOW => {
                let nothing = (request == REAP_NOW).then_some(Answer::Error(EAGAIN));
                return self.reap(caller, argument).or(nothing);
            }
            // those that send something to the device and wait for it
            CONTROL | BULK | RESET_ENDPOINT | CLEAR_HALT | SET_INTERFACE | SET_CONFIGURATION | RESET => {
                self.start(request, argument, caller, &device, context)
            }
            _ => return Some(self.at_once(request, argument, caller, &device, context).into_answer()),
        };
        match transfer {
            Ok((endpoint, transfer, buffer, timeout)) => {
                let id = context.number();
                context.computer.submit(self.device, id, endpoint, transfer);
                // no timeout means forever
                let until = if timeout == 0 { Ns::MAX } else { context.now + Ns::from(timeout) * 1_000_000 };
                self.waiting.push(Waiting { call: call.id, id, until, buffer });
                None
            }
            Err(error) => Some(Answer::Error(error)),
        }
    }

    // ---- calls that wait for a transfer ------------------------------------------------------------------------------
    /// Endpoint, transfer, buffer for what comes in, and milliseconds.
    fn start(
        &mut self,
        request: u8,
        argument: u64,
        caller: Caller,
        device: &Description,
        context: &mut Context,
    ) -> Result<(u8, Transfer, u64, u32), i32> {
        let order = |setup: [u8; 8]| Ok((0, Transfer::Control { setup, data: Vec::new() }, 0, 5000));
        match request {
            CONTROL | BULK => {
                let fields = caller.read(argument, 24).ok_or(EFAULT)?;
                let buffer = long(&fields, 16);
                if request == CONTROL {
                    let setup: [u8; 8] = std::array::from_fn(|at| fields[at]);
                    let length = usize::from(u16::from_le_bytes([setup[6], setup[7]]));
                    let input = setup[0] & 0x80 != 0;
                    let data = if input { Vec::new() } else { caller.read(buffer, length).ok_or(EFAULT)? };
                    return Ok((0, Transfer::Control { setup, data }, buffer, word(&fields, 8)));
                }
                let (endpoint, length) = (word(&fields, 0) as u8, word(&fields, 4) as usize);
                let transfer = self.bulk(endpoint, buffer, length, 0, caller, device, context)?;
                Ok((endpoint, transfer, buffer, word(&fields, 8)))
            }
            RESET_ENDPOINT | CLEAR_HALT => {
                let endpoint = caller.read_word(argument).ok_or(EFAULT)? as u8;
                order([0x02, 1, 0, 0, endpoint, 0, 0, 0])
            }
            SET_INTERFACE => {
                let fields = caller.read(argument, 8).ok_or(EFAULT)?;
                order([0x01, 11, fields[4], 0, fields[0], 0, 0, 0])
            }
            SET_CONFIGURATION => {
                let configuration = caller.read_word(argument).ok_or(EFAULT)? as u8;
                let driven = device.interfaces.iter().any(|i| context.computer.driver(self.device, i.number).is_some());
                if driven || !self.claims.is_empty() || !context.taken.is_empty() {
                    return Err(EBUSY);
                }
                order([0x00, 9, configuration, 0, 0, 0, 0, 0])
            }
            // a reset of the bus: afterwards the device is what it was when it was plugged in, and gets configured again
            _ => order([0x00, 9, device.active, 0, 0, 0, 0, 0]),
        }
    }
    fn go_on(&mut self, at: usize, caller: Caller, context: &mut Context) -> Option<Answer> {
        let Waiting { id, until, buffer, .. } = self.waiting[at];
        let (sent, result) = match self.answers.iter().position(|(ended, _)| *ended == id) {
            Some(place) => self.answers.swap_remove(place).1,
            None if context.now >= until => context.computer.cancel(id)?,
            None => return None,
        };
        self.waiting.swap_remove(at);
        Some(match result {
            Ok(data) if caller.write(buffer, &data).is_none() => Answer::Error(EFAULT),
            Ok(data) => Answer::Value(sent.max(data.len()) as i64),
            Err(Trouble::Stall) => Answer::Error(EPIPE),
            Err(Trouble::Timeout(_)) => Answer::Error(ETIMEDOUT),
            Err(Trouble::Gone | Trouble::Board(_)) => Answer::Error(ENODEV),
        })
    }

    // ---- calls that are over at once -----------------------------------------------------------------------------------
    fn at_once(&mut self, request: u8, argument: u64, caller: Caller, device: &Description, context: &mut Context) -> Reply {
        let interface = || caller.read_word(argument).map(|number| number as u8).ok_or(EFAULT);
        match request {
            SUBMIT => self.submit(argument, caller, device, context),
            DISCARD => {
                let at = self.pending.iter().position(|urb| urb.address == argument).ok_or(EINVAL)?;
                let urb = self.pending.remove(at);
                if let Some(ending) = context.computer.cancel(urb.id) {
                    self.ended.push_back((urb, ending));
                }
                self.show();
                Ok(0)
            }
            CLAIM => self.claim(interface()?, device, context),
            RELEASE => self.claims.remove(&interface()?).then_some(0).ok_or(EINVAL),
            GET_DRIVER => {
                let interface = interface()?;
                let claimed = self.has_claim(interface, context).then_some("usbfs");
                let name = claimed.or_else(|| context.computer.driver(self.device, interface)).ok_or(ENODATA)?;
                caller.write(argument + 4, &[name.as_bytes(), &[0]].concat()).ok_or(EFAULT)?;
                Ok(0)
            }
            TO_DRIVER => {
                let fields = caller.read(argument, 16).ok_or(EFAULT)?;
                let interface = word(&fields, 0) as u8;
                match word(&fields, 4) as u8 {
                    _ if self.has_claim(interface, context) => Err(EBUSY),
                    DISCONNECT => context.computer.let_drive(self.device, interface, false).then_some(0).ok_or(ENODATA),
                    CONNECT => Ok(i64::from(context.computer.let_drive(self.device, interface, true))),
                    _ => Err(ENOTTY),
                }
            }
            DISCONNECT_CLAIM => {
                let interface = interface()?;
                context.computer.let_drive(self.device, interface, false);
                self.claim(interface, device, context)
            }
            CAPABILITIES => caller.write(argument, &CAN.to_ne_bytes()).map(|()| 0).ok_or(EFAULT),
            // `USB_SPEED_HIGH` and `USB_SPEED_FULL`
            SPEED => Ok(if device.is_high_speed() { 3 } else { 2 }),
            DROP_PRIVILEGES => Ok(0),
            _ => Err(ENOTTY),
        }
    }
    /// Somebody has.
    fn has_claim(&self, interface: u8, context: &Context) -> bool {
        self.claims.contains(&interface) || context.taken.contains(&interface)
    }
    fn claim(&mut self, interface: u8, device: &Description, context: &Context) -> Reply {
        if !device.interfaces.iter().any(|known| known.number == interface) {
            return Err(ENOENT);
        }
        if context.taken.contains(&interface) || context.computer.driver(self.device, interface).is_some() {
            return Err(EBUSY);
        }
        self.claims.insert(interface);
        Ok(0)
    }

    // ---- transfers -------------------------------------------------------------------------------------------------------
    /// A transfer on an endpoint other than 0. Its interface is claimed on the way if the program forgot, as in Linux.
    #[allow(clippy::too_many_arguments)]
    fn bulk(
        &mut self,
        endpoint: u8,
        buffer: u64,
        length: usize,
        flags: u32,
        caller: Caller,
        device: &Description,
        context: &Context,
    ) -> Result<Transfer, i32> {
        let owns = |interface: &&crate::Interface| interface.endpoints.iter().any(|known| known.address == endpoint);
        let interface = device.interfaces.iter().find(owns).ok_or(ENOENT)?.number;
        if !self.claims.contains(&interface) {
            self.claim(interface, device, context)?;
        }
        if length > MOST {
            return Err(EINVAL);
        }
        let packet = device.packet(endpoint);
        if endpoint & 0x80 != 0 {
            return Ok(Transfer::input(endpoint, packet, length));
        }
        let data = caller.read(buffer, length).ok_or(EFAULT)?;
        Ok(if flags & ZERO_PACKET == 0 {
            Transfer::output(endpoint, data)
        } else {
            Transfer::output_with_end(endpoint, data, packet)
        })
    }

    fn submit(&mut self, address: u64, caller: Caller, device: &Description, context: &mut Context) -> Reply {
        let fields = caller.read(address, URB).ok_or(EFAULT)?;
        let (kind, mut endpoint, flags) = (fields[0], fields[1], word(&fields, 8));
        let (mut buffer, mut length) = (long(&fields, 16), word(&fields, 24) as usize);
        let transfer = match kind {
            KIND_BULK | KIND_INTERRUPT => self.bulk(endpoint, buffer, length, flags, caller, device, context)?,
            KIND_CONTROL => {
                let setup: [u8; 8] = caller.read_array(buffer).ok_or(EFAULT)?;
                // the data lies behind the request, and only that counts
                buffer += 8;
                length = usize::from(u16::from_le_bytes([setup[6], setup[7]]));
                endpoint = setup[0] & 0x80;
                let data = if endpoint == 0 { caller.read(buffer, length).ok_or(EFAULT)? } else { Vec::new() };
                Transfer::Control { setup, data }
            }
            // sound and pictures at a fixed rate: no simulated device has any
            _ => return Err(EINVAL),
        };
        let id = context.number();
        if !context.computer.submit(self.device, id, endpoint, transfer) {
            return Err(ENODEV);
        }
        let input = endpoint & 0x80 != 0;
        self.pending.push(Urb { id, address, buffer, length, flags, input, since: context.now });
        Ok(0)
    }

    /// Gives the program its oldest transfer that is over. `None` when there is none.
    fn reap(&mut self, caller: Caller, place: u64) -> Option<Answer> {
        let (urb, (sent, result)) = self.ended.pop_front()?;
        self.show();
        let (status, data) = match result {
            Ok(data) if urb.input && urb.flags & SHORT_NOT_OK != 0 && data.len() < urb.length => (-SHORT, data),
            Ok(data) => (0, data),
            // that is what a transfer says that was given up
            Err(Trouble::Timeout(data)) => (-ENOENT, data),
            Err(Trouble::Stall) => (-EPIPE, Vec::new()),
            Err(Trouble::Gone | Trouble::Board(_)) => (-ESHUTDOWN, Vec::new()),
        };
        // the data of a control request went out as a whole or not at all
        let count = if urb.input {
            data.len()
        } else if status == 0 {
            urb.length
        } else {
            sent
        };
        let written = caller
            .write(urb.buffer, &data)
            .and_then(|()| caller.write(urb.address + STATUS, &status.to_ne_bytes()))
            .and_then(|()| caller.write(urb.address + ACTUAL_LENGTH, &(count as u32).to_ne_bytes()))
            .and_then(|()| caller.write(place, &urb.address.to_ne_bytes()));
        Some(if written.is_some() { Answer::Value(0) } else { Answer::Error(EFAULT) })
    }
}

trait IntoAnswer {
    fn into_answer(self) -> Answer;
}
impl IntoAnswer for Reply {
    fn into_answer(self) -> Answer {
        self.map_or_else(Answer::Error, Answer::Value)
    }
}
