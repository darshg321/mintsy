//! What a phone at the antenna of an ST25DV does and sees (chapters 5.1 to 5.5 and 7).
use super::{GPO1, GPO2, I2C_CFG, RFA1SS, Space, St25dv, WATCHDOG};
use crate::ndef;
use board::Kind;
use board::Ns;
use kit::bus::shell::Io;
use serde_json::{Value, json};

/// Bits of `IT_STS_Dyn` (table 37).
const ACTIVITY: u8 = 0x02;
const FIELD_GONE: u8 = 0x08;
const FIELD_CAME: u8 = 0x10;
const MESSAGE_PUT: u8 = 0x20;
const MESSAGE_TAKEN: u8 = 0x40;
pub(super) const WRITTEN: u8 = 0x80;

/// Table 256: one block of four bytes, and four blocks written together.
const BLOCK_WRITE: Ns = 5_200_000;
const FOUR_BLOCKS_WRITE: Ns = 19_700_000;

/// The fast transfer mode buffer, with `MB_CTRL_Dyn` as its state (table 19, figure 13).
pub(super) struct Mailbox {
    pub control: u8,
    pub length: usize,
    data: [u8; 256],
    /// The I2C side has read the last byte; its stop condition frees the mailbox.
    pub host_finished: bool,
}

const ON: u8 = 0x01;
const HOST_PUT: u8 = 0x02;
const PHONE_PUT: u8 = 0x04;
const HOST_MISSED: u8 = 0x10;
const PHONE_MISSED: u8 = 0x20;
const FROM_HOST: u8 = 0x40;
const FROM_PHONE: u8 = 0x80;

impl Default for Mailbox {
    fn default() -> Self {
        Self { control: 0, length: 0, data: [0; 256], host_finished: false }
    }
}

impl Mailbox {
    pub fn is_on(&self) -> bool {
        self.control & ON != 0
    }
    pub fn is_free(&self) -> bool {
        self.control & (ON | HOST_PUT | PHONE_PUT) == ON
    }
    pub fn switch(&mut self, on: bool) {
        if on != self.is_on() {
            *self = Self { control: u8::from(on), ..Self::default() };
        }
    }
    /// 5.1.2: high bits after the end of the message, and without the mode.
    pub fn byte(&self, at: usize) -> Option<u8> {
        (self.is_on() && at < self.length).then(|| self.data[at])
    }
    fn put(&mut self, message: &[u8], state: u8) {
        self.data[..message.len()].copy_from_slice(message);
        (self.length, self.control) = (message.len(), ON | state);
    }
    pub fn put_by_host(&mut self, message: &[u8]) {
        self.put(message, HOST_PUT | FROM_HOST);
    }
    /// The stop condition of a read that reached the last byte. True if it made the mailbox free.
    pub fn release_by_host(&mut self) -> bool {
        let done = std::mem::take(&mut self.host_finished) && self.control & PHONE_PUT != 0;
        if done {
            self.control &= !PHONE_PUT;
        }
        done
    }
    pub fn time_out(&mut self) {
        if self.control & HOST_PUT != 0 {
            self.control = self.control & !HOST_PUT | PHONE_MISSED;
        } else if self.control & PHONE_PUT != 0 {
            self.control = self.control & !PHONE_PUT | HOST_MISSED;
        }
    }
}

/// A phone near the antenna.
#[derive(Default)]
pub(super) struct Phone {
    /// Last message it took from the mailbox.
    message: Vec<u8>,
}

impl St25dv {
    /// 5.4.1: remember an event of the radio side, and show it on GPO if `GPO1` asks for it.
    pub(super) fn radio_event(&mut self, io: &mut Io, event: u8) {
        // the two field events share an enable bit; the bits of IT_STS_Dyn and GPO1 are the same otherwise
        let enable = match event {
            FIELD_GONE | FIELD_CAME => 0x10,
            ACTIVITY => 0x04,
            other => other,
        };
        if self.system[GPO1] & enable != 0 {
            self.events |= event;
            if event != ACTIVITY {
                self.pulse(io);
            }
        }
    }

    /// 5.5: the output gives power while there is a field.
    pub(super) fn show_harvest(&self, io: &mut Io) {
        let Some(pin) = self.harvest else { return };
        if self.phone.is_some() && self.harvesting {
            io.drive(pin, self.harvest_volts, 1000.0); // microwatts to a few milliwatts
        } else {
            io.release(pin);
        }
    }

    pub(super) fn bring_phone(&mut self, io: &mut Io, near: bool) -> Result<(), String> {
        if near == self.phone.is_some() {
            return Ok(());
        }
        let coil = self.antenna.is_some_and(|[a, b]| io.joined(a, b));
        if near && !coil {
            return Err("no antenna coil connects AC0 and AC1, so a phone does not find the tag".into());
        }
        if near && !io.powered() {
            self.boot(); // the field starts the chip, 3.2
        }
        self.phone = near.then(Phone::default);
        self.show_harvest(io);
        if self.radio_mode & 6 == 0 {
            self.radio_event(io, if near { FIELD_CAME } else { FIELD_GONE }); // table 28
        }
        if near && self.radio_mode == 0 {
            self.radio_event(io, ACTIVITY);
        }
        Ok(())
    }

    /// Reports a message that no phone can read. What a phone does read is shown in `describe`.
    pub(super) fn proofread(&self, io: &mut Io) {
        if self.radio_refusal().is_none()
            && let Some(why) = ndef::unreadable(self.readable())
        {
            io.warn(Kind::Signal, |name| format!("a phone cannot read what is stored in {name}: {why}"));
        }
    }

    /// The memory up to the first area that a phone may not read.
    fn readable(&self) -> &[u8] {
        let end = (0..self.memory.len()).step_by(32).find(|at| !self.radio_rights(*at).0);
        &self.memory[..end.unwrap_or(self.memory.len())]
    }

    /// Why a request gets no answer (table 27).
    fn radio_refusal(&self) -> Option<&'static str> {
        match self.radio_mode {
            _ if self.programming.is_some() => Some("the tag is busy writing"),
            4.. => Some("the tag does not answer: its radio is switched off over I2C"),
            2 | 3 => Some("the tag does not answer: RF_SLEEP is set"),
            1 => Some("the tag answers with error 0F: RF_DISABLE is set"),
            _ => None,
        }
    }

    /// Table 45 to 51 for a phone without passwords, as (read, write).
    fn radio_rights(&self, address: usize) -> (bool, bool) {
        let area = self.area(address);
        let protection = self.system[RFA1SS + 2 * area] >> 2 & 3;
        (area == 0 || protection < 2, protection == 0)
    }

    pub(super) fn seen_by(&self, phone: &Phone) -> Value {
        let error = |why: &str| json!({ "error": why });
        if let Some(why) = self.radio_refusal() {
            return error(why);
        }
        let mut seen = match ndef::read_tag(self.readable()) {
            Ok(records) => json!({ "records": records }),
            Err(why) => error(&why),
        };
        if !phone.message.is_empty() {
            seen["message"] = json!(phone.message);
        }
        seen
    }

    fn need_phone(&self) -> Result<(), String> {
        if self.phone.is_none() {
            return Err("there is no phone at the antenna; set phone to true first".into());
        }
        self.radio_refusal().map_or(Ok(()), |why| Err(why.into()))
    }

    /// An app writes a web address to the tag.
    pub(super) fn phone_writes(&mut self, io: &mut Io, uri: &str) -> Result<(), String> {
        self.need_phone()?;
        let mut tag = ndef::uri_tag(uri, self.memory.len());
        tag.resize(tag.len().next_multiple_of(4), 0);
        if tag.len() > self.memory.len() {
            return Err("the address does not fit into the tag".into());
        }
        if self.mailbox.is_on() {
            return Err("the tag answers with error 0F: fast transfer mode is on".into());
        }
        let blocked = |block: usize| {
            let at = 4 * block;
            !self.radio_rights(at).1 || (self.block_locked(at) && self.memory[at..at + 4] != tag[at..at + 4])
        };
        if (0..tag.len() / 4).any(blocked) {
            return Err("the tag is write protected".into());
        }
        let blocks = (tag.len() / 4) as Ns;
        let time = blocks / 4 * FOUR_BLOCKS_WRITE + blocks % 4 * BLOCK_WRITE;
        self.program(io, time, Space::User, 0, tag, true);
        Ok(())
    }

    /// An app puts a message into the mailbox.
    pub(super) fn phone_sends(&mut self, io: &mut Io, value: &Value) -> Result<(), String> {
        self.need_phone()?;
        let byte = |value: &Value| value.as_u64().and_then(|byte| u8::try_from(byte).ok());
        let message: Option<Vec<u8>> = value.as_array().and_then(|list| list.iter().map(byte).collect());
        let message = message.filter(|m| (1..=256).contains(&m.len())).ok_or("phone_sends is a list of 1 to 256 bytes")?;
        if !io.powered() || !self.mailbox.is_free() {
            return Err("the tag answers with error 0F: fast transfer mode is off or the mailbox is full".into());
        }
        self.mailbox.put(&message, PHONE_PUT | FROM_PHONE);
        self.start_watchdog(io);
        self.radio_event(io, MESSAGE_PUT);
        Ok(())
    }

    /// An app reads the message in the mailbox to its end.
    pub(super) fn phone_receives(&mut self, io: &mut Io) -> Result<(), String> {
        self.need_phone()?;
        if !self.mailbox.is_on() || self.mailbox.length == 0 {
            return Err("the tag answers with error 0F: there is no message".into());
        }
        if let Some(phone) = &mut self.phone {
            phone.message = self.mailbox.data[..self.mailbox.length].to_vec();
        }
        if self.mailbox.control & HOST_PUT != 0 {
            self.mailbox.control &= !HOST_PUT;
            io.cancel(WATCHDOG);
            self.radio_event(io, MESSAGE_TAKEN);
        }
        Ok(())
    }

    /// The commands `RFSwitchOff` and `RFSwitchOn` (5.2.2), when `I2C_CFG` allows them.
    pub(super) fn switch_radio(&mut self, io: &mut Io, on: bool) {
        if self.system[I2C_CFG] & 0x20 == 0 {
            return;
        }
        self.radio_mode = if on { self.radio_mode & 3 } else { self.radio_mode | 4 };
        if !on && self.system[GPO2] & 2 != 0 {
            self.pulse(io);
        }
    }
}
