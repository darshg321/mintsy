//! A simulated device at the end of a USB/IP line: whoever is at the other end, the kernel for example, plays the host
//! controller and hands over its transfers one by one. The messages are described in the kernel's
//! `Documentation/usb/usbip_protocol.rst`; the exchange about which devices there are is not needed here.
use crate::FRAME;
use crate::acts::Acts;
use crate::descriptors::interfaces;
use crate::jobs::{Ending, Jobs, place};
use crate::transfer::{Transfer, Trouble};
use board::{Ns, UsbFunction};
use std::io::{self, ErrorKind, Read, Write};

const SUBMIT: u32 = 1;
const UNLINK: u32 = 2;
const SUBMITTED: u32 = 3;
const UNLINKED: u32 = 4;
/// All headers have this size.
const HEADER: usize = 48;

/// `USBIP_URB_SHORT_NOT_OK`, `USBIP_URB_ZERO_PACKET`
const SHORT_NOT_OK: u32 = 0x01;
pub(crate) const ZERO_PACKET: u32 = 0x40;

/// States of a transfer, as Linux numbers errors.
const SHORT: i32 = -121;
const STALLED: i32 = -32;
const GIVEN_UP: i32 = -104;
const GONE: i32 = -108;
const NOT_POSSIBLE: i32 = -22;

/// What Linux tells of a transfer that is over: its state, the bytes that moved, and those that came in. `length` bytes were asked for or
/// sent; `given_up` is the state of one that nobody waited for any more.
pub(crate) fn account(ending: Ending, input: bool, length: usize, flags: u32, given_up: i32) -> (i32, usize, Vec<u8>) {
    let (sent, result) = ending;
    let (status, mut data) = match result {
        Ok(data) if input && flags & SHORT_NOT_OK != 0 && data.len() < length => (SHORT, data),
        Ok(data) => (0, data),
        Err(Trouble::Stall) => (STALLED, Vec::new()),
        Err(Trouble::Timeout(data)) => (given_up, data),
        Err(Trouble::Gone | Trouble::Board(_)) => (GONE, Vec::new()),
    };
    data.truncate(if input { length } else { 0 });
    // the data of a control request went out as a whole or not at all
    let count = if input {
        data.len()
    } else if status == 0 {
        length
    } else {
        sent
    };
    (status, count, data)
}

/// No transfer is larger; a line that says so is out of step.
const MOST: usize = 64 << 20;
/// Longest time between two packets of an interrupt endpoint, in frames of any kind (USB 2.0, table 9-13).
const MOST_INTERVAL: u32 = 1 << 15;
/// A packet of a transfer at a fixed rate has a descriptor of this size.
const PACKET_DESCRIPTOR: usize = 16;

struct Pending {
    sequence: u32,
    flags: u32,
    /// Bytes asked for, or sent.
    length: usize,
    input: bool,
    /// Packets of a transfer at a fixed rate, as the request had it: 0 or -1 for all others.
    count: u32,
    /// The answer tells the endpoints.
    is_configuration: bool,
}

/// The device's end of a line that never blocks.
pub struct Device<S> {
    line: S,
    input: Vec<u8>,
    /// What the line had no room for yet, and how much of it is through.
    output: Vec<u8>,
    written: usize,
    jobs: Jobs,
    pending: Vec<Pending>,
    /// Sizes of the packets of each endpoint, by `place`. 0 until the configuration was read.
    packets: [u16; 32],
    finished: Vec<(u64, Ending)>,
    /// Unit of the time between two packets of an interrupt endpoint.
    unit: Ns,
    /// The other end must not get to know a device that would do something by itself.
    only_quiet: bool,
    acts: Option<Acts>,
}

fn word(header: &[u8], at: usize) -> u32 {
    header.get(at..at + 4).and_then(|bytes| bytes.try_into().ok()).map_or(0, u32::from_be_bytes)
}
fn out_of_step(what: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, what.to_owned())
}

impl<S: Read + Write> Device<S> {
    /// `line` must be set not to block.
    pub fn new(line: S) -> Self {
        Self {
            line,
            input: Vec::new(),
            output: Vec::new(),
            written: 0,
            jobs: Jobs::default(),
            pending: Vec::new(),
            packets: [0; 32],
            finished: Vec::new(),
            unit: 0,
            only_quiet: false,
            acts: None,
        }
    }
    /// Ends the line instead of saying that the device is one that would do something by itself. The other end reads every
    /// configuration before it uses one, and all of them again after each reset, so nothing gets past this.
    pub const fn keep_quiet(&mut self, on: bool) {
        self.only_quiet = on;
    }
    /// What it is, if that ended the line.
    pub const fn acts(&self) -> Option<Acts> {
        self.acts
    }
    pub fn line(&self) -> &S {
        &self.line
    }

    /// Takes new transfers, goes on with those under way and sends what is over. True when something happened. `Err` when
    /// the other end is gone or cannot be understood.
    pub fn poll(&mut self, device: &mut dyn UsbFunction, now: Ns) -> io::Result<bool> {
        self.unit = if device.is_high_speed() { FRAME } else { 8 * FRAME };
        let mut busy = self.listen()?;
        let mut finished = std::mem::take(&mut self.finished);
        self.jobs.poll(device, now, false, &mut finished);
        busy |= !finished.is_empty();
        for (id, ending) in finished.drain(..) {
            self.answer(id as u32, ending);
        }
        self.finished = finished; // keep the storage
        if self.acts.is_some() {
            return Err(ErrorKind::PermissionDenied.into());
        }
        self.speak()?;
        Ok(busy)
    }

    fn listen(&mut self) -> io::Result<bool> {
        let mut buffer = [0; 16 << 10];
        let mut heard = false;
        loop {
            match self.line.read(&mut buffer) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(count) => {
                    self.input.extend(&buffer[..count]);
                    heard = true;
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        let mut used = 0;
        while let Some(length) = self.message(used)? {
            used += length;
        }
        self.input.drain(..used);
        Ok(heard)
    }
    /// Obeys the message at this place. Its length, or `None` when it is not complete yet.
    fn message(&mut self, at: usize) -> io::Result<Option<usize>> {
        let Some(header) = self.input.get(at..at + HEADER) else { return Ok(None) };
        let (command, sequence) = (word(header, 0), word(header, 4));
        match command {
            UNLINK => {
                let target = word(header, 20);
                // the answer to the transfer itself does not come any more, unless it is on its way already
                let known = self.pending.iter().position(|pending| pending.sequence == target);
                if let Some(known) = known {
                    self.pending.remove(known);
                    self.jobs.cancel(u64::from(target));
                }
                self.reply(UNLINKED, sequence, if known.is_some() { GIVEN_UP } else { 0 }, 0, 0);
                Ok(Some(HEADER))
            }
            SUBMIT => {
                let input = word(header, 12) != 0;
                let endpoint = word(header, 16) as u8 & 0x0F | if input { 0x80 } else { 0 };
                let (flags, length, count) = (word(header, 20), word(header, 24) as usize, word(header, 32));
                let setup: [u8; 8] = header[40..48].try_into().unwrap_or_default();
                let packets = if count == u32::MAX { 0 } else { count as usize };
                if length > MOST || packets > MOST / PACKET_DESCRIPTOR {
                    return Err(out_of_step("a transfer of impossible size"));
                }
                let sent = if input { 0 } else { length };
                let all = HEADER + sent + packets * PACKET_DESCRIPTOR;
                let Some(data) = self.input.get(at + HEADER..at + all) else { return Ok(None) };
                if packets > 0 {
                    // sound and pictures: no simulated device has any
                    let packets = data[sent..].to_vec();
                    self.reply(SUBMITTED, sequence, NOT_POSSIBLE, 0, count);
                    self.output.extend(packets);
                    return Ok(Some(all));
                }
                let is_request = matches!(endpoint, 0 | 0x80);
                let transfer = if is_request {
                    Transfer::Control { setup, data: data.to_vec() }
                } else {
                    let packet = usize::from(self.packets[place(endpoint)]);
                    let packet = if packet == 0 { 64 } else { packet };
                    match (input, flags & ZERO_PACKET != 0) {
                        (true, _) => Transfer::input(endpoint, packet, length),
                        (false, false) => Transfer::output(endpoint, data.to_vec()),
                        (false, true) => Transfer::output_with_end(endpoint, data.to_vec(), packet),
                    }
                };
                let is_configuration = is_request && matches!(setup, [0x80, 6, _, 2, ..]);
                self.pending.push(Pending { sequence, flags, length, input, count, is_configuration });
                // the kernel says it for interrupt endpoints only
                let pause = Ns::from(word(&self.input, at + 36).min(MOST_INTERVAL)) * self.unit;
                self.jobs.add(u64::from(sequence), endpoint, transfer, pause);
                Ok(Some(all))
            }
            _ => Err(out_of_step("an unknown message")),
        }
    }

    /// A transfer is over.
    fn answer(&mut self, sequence: u32, ending: Ending) {
        let Some(at) = self.pending.iter().position(|pending| pending.sequence == sequence) else { return };
        let Pending { flags, length, input, count: packets, is_configuration, .. } = self.pending.remove(at);
        let (status, count, data) = account(ending, input, length, flags, GIVEN_UP);
        if is_configuration {
            self.acts = self.acts.or_else(|| Acts::of(&data).filter(|_| self.only_quiet));
            for endpoint in interfaces(&data).iter().flat_map(|interface| &interface.endpoints) {
                self.packets[place(endpoint.address)] = endpoint.packet as u16;
            }
        }
        self.reply(SUBMITTED, sequence, status, count, packets);
        self.output.extend(data);
    }
    fn reply(&mut self, command: u32, sequence: u32, status: i32, count: usize, packets: u32) {
        let mut header = [0; HEADER];
        for (at, value) in [(0, command), (4, sequence), (20, status as u32), (24, count as u32), (32, packets)] {
            header[at..at + 4].copy_from_slice(&value.to_be_bytes());
        }
        self.output.extend(header);
    }

    fn speak(&mut self) -> io::Result<()> {
        while self.written < self.output.len() {
            match self.line.write(&self.output[self.written..]) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(count) => self.written += count,
                Err(error) if error.kind() == ErrorKind::WouldBlock => return Ok(()),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        self.output.clear();
        self.written = 0;
        Ok(())
    }
}
