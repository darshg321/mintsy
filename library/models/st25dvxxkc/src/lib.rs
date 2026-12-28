//! ST25DV04KC, 16KC and 64KC dynamic NFC tags. Section and table numbers refer to ST's DS13519 revision 4.
//!
//! This file is the I2C side: user memory, system area, dynamic registers and password. `radio` is the other side, where
//! a phone comes near.
mod ndef;
mod radio;

use board::{Figures, Model, Ns, Part, PartSpec, PinId, Setting};
use kit::bus::I2C;
use kit::bus::sensirion::serial;
use kit::bus::shell::{self, Device, Io, MS};
use kit::bus::{Line, unknown};
use radio::{Mailbox, Phone};
use serde_json::{Value, json};

// Static registers, table 13
const GPO1: usize = 0x00;
const GPO2: usize = 0x01;
const EH_MODE: usize = 0x02;
const RF_MNGT: usize = 0x03;
const RFA1SS: usize = 0x04;
const ENDA1: usize = 0x05;
const ENDA2: usize = 0x07;
const ENDA3: usize = 0x09;
const I2CSS: usize = 0x0B;
const LOCK_CCFILE: usize = 0x0C;
const FTM: usize = 0x0D;
const I2C_CFG: usize = 0x0E;
const MEM_SIZE: usize = 0x14;
const BLK_SIZE: usize = 0x16;
const IC_REF: usize = 0x17;
const UID: usize = 0x18;
const IC_REV: usize = 0x20;
const SYSTEM_BYTES: usize = 0x24;
const PASSWORD: u16 = 0x0900;

/// Bits that exist in each writable static register.
const WRITABLE: [u8; 16] = [0xFF, 0x1F, 1, 3, 0x0F, 0xFF, 0x0F, 0xFF, 0x0F, 0xFF, 0x0F, 0xFF, 3, 0x0F, 0x3F, 1];

// Dynamic registers, table 14
const GPO_CTRL_DYN: u16 = 0x2000;
const EH_CTRL_DYN: u16 = 0x2002;
const RF_MNGT_DYN: u16 = 0x2003;
const I2C_SSO_DYN: u16 = 0x2004;
const IT_STS_DYN: u16 = 0x2005;
const MB_CTRL_DYN: u16 = 0x2006;
const MB_LEN_DYN: u16 = 0x2007;
const MAILBOX: u16 = 0x2008;
const MAILBOX_END: u16 = 0x2107;

/// 6.4: rows share a write cycle; one sequence holds up to 256 bytes.
const ROW: usize = 16;
const LONGEST_WRITE: usize = 256;

const PROGRAMMED: u32 = 0;
const PULSE_END: u32 = 1;
const WATCHDOG: u32 = 2;
/// Nothing has been written for a while: what a phone would find now is what the firmware meant to write.
const SETTLED: u32 = 3;
const SETTLING: Ns = 100 * MS;

/// Table 89: what the bits E2 and E1 of the device select code choose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Space {
    User,
    System,
    RadioOn,
    RadioOff,
}

/// An EEPROM write that is going on.
struct Programming {
    space: Space,
    address: usize,
    data: Vec<u8>,
    by_radio: bool,
}

struct St25dv {
    write_time: Ns,
    harvest_volts: f64,
    gpo: Line,
    harvest: Option<PinId>,
    antenna: Option<[PinId; 2]>,

    memory: Vec<u8>,
    system: [u8; SYSTEM_BYTES],
    password: [u8; 8],

    // volatile
    gpo_on: bool,
    harvesting: bool,
    radio_mode: u8,
    session: bool,
    events: u8,
    mailbox: Mailbox,
    phone: Option<Phone>,

    // the transfer that is going on
    space: Space,
    address: u16,
    /// Address bytes still to come.
    head: u8,
    written: Vec<u8>,
    refused: bool,
    programming: Option<Programming>,
    writes: u64,
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let bytes = (figures.number("bytes") as usize).clamp(512, 8192);
    let last_area = (bytes / 32 - 1) as u8;
    let blocks = (bytes / 4 - 1) as u16;
    let mut system = [0; SYSTEM_BYTES];
    system[GPO1] = 0x11; // table 31
    system[GPO2] = 0x0C; // table 33
    system[EH_MODE] = 0x01;
    for end in [ENDA1, ENDA2, ENDA3] {
        system[end] = last_area;
    }
    system[I2C_CFG] = 0x1A; // table 91
    system[MEM_SIZE..MEM_SIZE + 2].copy_from_slice(&blocks.to_le_bytes());
    system[BLK_SIZE] = 3;
    let product = figures.number("ic_reference") as u8;
    system[IC_REF] = product;
    let [a, b, c] = serial(&spec.reference);
    let [a, b, c] = [a, b, c].map(u16::to_be_bytes);
    system[UID..UID + 8].copy_from_slice(&[c[1], c[0], b[1], b[0], a[1], product, 0x02, 0xE0]); // table 86
    system[IC_REV] = figures.number("revision") as u8;
    let device = St25dv {
        write_time: figures.micros("write_us"),
        harvest_volts: figures.number("harvest_volts"),
        gpo: Line::default(),
        harvest: None,
        antenna: None,
        memory: vec![0; bytes],
        system,
        password: [0; 8],
        gpo_on: false,
        harvesting: false,
        radio_mode: 0,
        session: false,
        events: 0,
        mailbox: Mailbox::default(),
        phone: None,
        space: Space::User,
        address: 0,
        head: 0,
        written: Vec::with_capacity(LONGEST_WRITE),
        refused: false,
        programming: None,
        writes: 0,
    };
    shell::part(spec, &ST25DVXXKC, device)
}

impl St25dv {
    // ---- areas and rights ---------------------------------------------------------------------------------
    /// Number of the area of a byte of user memory, 0 to 3 (table 6).
    fn area(&self, address: usize) -> usize {
        [ENDA1, ENDA2, ENDA3].iter().filter(|end| address > 32 * usize::from(self.system[**end]) + 31).count()
    }
    /// Table 53, as (read, write).
    fn i2c_rights(&self, address: usize) -> (bool, bool) {
        let area = self.area(address);
        let protection = self.system[I2CSS] >> (2 * area) & 3;
        (self.session || area == 0 || protection & 2 == 0, self.session || protection & 1 == 0)
    }
    /// Blocks 0 and 1 have locks of their own (table 55).
    fn block_locked(&self, address: usize) -> bool {
        address < 8 && self.system[LOCK_CCFILE] >> (address / 4) & 1 != 0
    }

    // ---- reading ------------------------------------------------------------------------------------------
    /// The byte at an address, `None` where nothing can be read (6.5).
    fn byte_at(&self, space: Space, address: u16) -> Option<u8> {
        let at = usize::from(address);
        match (space, address) {
            (Space::System, 0..0x24) => Some(self.system[at]),
            (Space::System, PASSWORD..=0x0907) if self.session => Some(self.password[at - usize::from(PASSWORD)]),
            (Space::User, 0..0x2000) => self.memory.get(at).copied().filter(|_| self.i2c_rights(at).0),
            (Space::User, GPO_CTRL_DYN) => Some(u8::from(self.gpo_on)),
            (Space::User, EH_CTRL_DYN) => {
                let harvesting = u8::from(self.harvesting) * 3;
                Some(harvesting | u8::from(self.phone.is_some()) << 2 | 1 << 3)
            }
            (Space::User, RF_MNGT_DYN) => Some(self.radio_mode),
            (Space::User, I2C_SSO_DYN) => Some(u8::from(self.session)),
            (Space::User, IT_STS_DYN) => Some(self.events),
            (Space::User, MB_CTRL_DYN) => Some(self.mailbox.control),
            (Space::User, MB_LEN_DYN) => Some(self.mailbox.length.saturating_sub(1) as u8),
            (Space::User, MAILBOX..=MAILBOX_END) => self.mailbox.byte(usize::from(address - MAILBOX)),
            (Space::User, 0x2001) => Some(0),
            _ => None,
        }
    }

    // ---- writing ------------------------------------------------------------------------------------------
    /// 6.4.1 and 6.4.2: is the next byte of a write acknowledged?
    fn accepts(&self, value: u8) -> bool {
        let count = self.written.len();
        let address = usize::from(self.address) + count;
        match (self.space, self.address) {
            (Space::User, 0..0x2000) => {
                address < self.memory.len()
                    && count < LONGEST_WRITE
                    && !self.mailbox.is_on()
                    && !self.block_locked(address)
                    && self.i2c_rights(address).1
                    && self.area(address) == self.area(usize::from(self.address))
            }
            (Space::User, GPO_CTRL_DYN | EH_CTRL_DYN | RF_MNGT_DYN | MB_CTRL_DYN) => count == 0,
            (Space::User, MAILBOX) => count < LONGEST_WRITE && self.mailbox.is_free(),
            (Space::System, 0..0x10) => {
                let register = usize::from(self.address);
                count == 0 && self.session && value & !WRITABLE[register] == 0 && self.area_end_fits(register, value)
            }
            // 6.6: password, code, password again. Only the owner of the session may write a new one.
            (Space::System, PASSWORD) => match count {
                8 => value == 0x09 || (value == 0x07 && self.session && !self.mailbox.is_on()),
                _ => count < 17,
            },
            _ => false,
        }
    }

    /// 4.2.1: the areas keep their order, and an end only moves while the next one is at the end of the memory.
    fn area_end_fits(&self, register: usize, value: u8) -> bool {
        let last = (self.memory.len() / 32 - 1) as u8;
        let [one, two, three] = [ENDA1, ENDA2, ENDA3].map(|end| self.system[end]);
        match register {
            ENDA1 => value <= two && two == last && three == last,
            ENDA2 => value > one && value <= three && three == last || (value == last && three == last),
            ENDA3 => (value > two || value == last) && value <= last,
            _ => true,
        }
    }

    /// A stop condition after bytes that were all acknowledged.
    fn commit(&mut self, io: &mut Io) {
        let address = usize::from(self.address);
        match (self.space, self.address) {
            (Space::User, 0..0x2000) | (Space::System, 0..0x10) => {
                let rows = (address + self.written.len() - 1) / ROW - address / ROW + 1;
                self.program(io, self.write_time * rows as Ns, self.space, address, self.written.clone(), false);
                self.address += self.written.len() as u16;
            }
            (Space::System, _) => self.check_password(io),
            (_, GPO_CTRL_DYN) => {
                self.gpo_on = self.written[0] & 1 != 0;
                if !self.gpo_on {
                    self.gpo.pull_low(io, false);
                }
            }
            (_, EH_CTRL_DYN) => {
                self.harvesting = self.written[0] & 1 != 0;
                self.show_harvest(io);
            }
            (_, RF_MNGT_DYN) => self.radio_mode = self.radio_mode & 4 | self.written[0] & 3,
            (_, MB_CTRL_DYN) => {
                let on = self.written[0] & 1 != 0 && self.system[FTM] & 1 != 0;
                self.mailbox.switch(on);
                io.cancel(WATCHDOG);
            }
            _ => {
                self.mailbox.put_by_host(&self.written);
                self.start_watchdog(io);
            }
        }
    }

    fn check_password(&mut self, io: &mut Io) {
        if self.written.len() != 17 || self.written[..8] != self.written[9..] {
            return;
        }
        if self.written[8] == 0x09 {
            self.session = self.written[..8] == self.password; // 6.6.1
        } else {
            let password = self.written[..8].to_vec();
            self.program(io, self.write_time, Space::System, usize::from(PASSWORD), password, false);
        }
    }

    fn program(&mut self, io: &mut Io, time: Ns, space: Space, address: usize, data: Vec<u8>, by_radio: bool) {
        self.programming = Some(Programming { space, address, data, by_radio });
        io.after(time, PROGRAMMED);
    }

    fn finish_programming(&mut self, io: &mut Io) {
        let Some(Programming { space, address, data, by_radio }) = self.programming.take() else { return };
        self.writes += 1;
        match space {
            Space::User => {
                self.memory[address..address + data.len()].copy_from_slice(&data);
                io.cancel(SETTLED);
                io.after(SETTLING, SETTLED);
            }
            _ if address >= usize::from(PASSWORD) => self.password.copy_from_slice(&data),
            _ => {
                self.system[address] = data[0];
                self.follow_static(io, address);
            }
        }
        if by_radio {
            self.radio_event(io, radio::WRITTEN);
        } else if self.system[GPO2] & 1 != 0 {
            self.pulse(io); // I2C_WRITE, 5.4.2
        }
    }

    /// 4.4: a static register that changes takes its dynamic image along.
    fn follow_static(&mut self, io: &mut Io, register: usize) {
        let value = self.system[register];
        match register {
            GPO1 => self.gpo_on = value & 1 != 0,
            EH_MODE if value == 0 => {
                self.harvesting = true; // 5.5.2; writing 1 changes nothing until the next start
                self.show_harvest(io);
            }
            RF_MNGT => self.radio_mode = self.radio_mode & 4 | value,
            FTM if value & 1 == 0 => self.mailbox.switch(false),
            _ => {}
        }
    }

    // ---- outputs ------------------------------------------------------------------------------------------
    /// A pulse on GPO, open drain (table 33).
    fn pulse(&mut self, io: &mut Io) {
        if self.gpo_on {
            self.gpo.pull_low(io, true);
            io.cancel(PULSE_END);
            io.after(301_000 - 37_650 * Ns::from(self.system[GPO2] >> 2 & 7), PULSE_END);
        }
    }

    fn start_watchdog(&mut self, io: &mut Io) {
        io.cancel(WATCHDOG);
        let code = self.system[FTM] >> 1 & 7;
        if code > 0 {
            io.after((30 * MS) << (code - 1), WATCHDOG); // table 17
        }
    }

    /// Volatile state after a start (table 14).
    fn boot(&mut self) {
        self.gpo_on = self.system[GPO1] & 1 != 0;
        self.harvesting = self.system[EH_MODE] & 1 == 0;
        self.radio_mode = self.system[RF_MNGT];
        (self.session, self.events) = (false, 0);
        self.mailbox = Mailbox::default();
    }
}

impl Device for St25dv {
    const ANALOG_PINS: &'static [&'static str] = &["AC0", "AC1", "V_EH", "GPO"];

    fn attach(&mut self, io: &mut Io) {
        self.gpo = Line::find(io, "GPO");
        self.harvest = io.pin("V_EH");
        self.antenna = io.pin("AC0").zip(io.pin("AC1")).map(|(a, b)| [a, b]);
    }

    fn reset(&mut self, io: &mut Io) {
        for token in [PROGRAMMED, PULSE_END, WATCHDOG, SETTLED] {
            io.cancel(token);
        }
        self.programming = None;
        self.written.clear();
        self.boot();
        self.show_harvest(io);
    }
    /// A write that was going on is lost.
    fn power_off(&mut self, _io: &mut Io) {
        self.programming = None;
        self.boot();
    }

    fn selects(&mut self, address: u8, read: bool) -> Option<bool> {
        let config = self.system[I2C_CFG];
        if address >> 3 != config & 0x0F {
            return Some(false);
        }
        let own_bit = address & 1 == config >> 4 & 1;
        // Table 89 (page 69): E0 comes from I2C_CFG for all four. 5.3.1 (page 32): the switches only answer when bit 5 of it is set.
        let switches = config & 0x20 != 0 && !read;
        self.space = match address >> 1 & 3 {
            _ if !own_bit => return Some(false),
            0b01 => Space::User,
            0b11 => Space::System,
            0b00 if switches => Space::RadioOn,
            0b10 if switches => Space::RadioOff,
            _ => return Some(false),
        };
        Some(true)
    }

    fn begin(&mut self, _io: &mut Io, read: bool) -> bool {
        // 6.4: the chip leaves the bus while it programs. Without a stop condition nothing is written.
        self.written.clear();
        self.refused = false;
        if !read {
            self.head = 2;
        }
        self.programming.is_none()
    }

    fn write(&mut self, _io: &mut Io, value: u8) -> bool {
        if self.head > 0 {
            self.address = self.address << 8 | u16::from(value);
            self.head -= 1;
            return matches!(self.space, Space::User | Space::System);
        }
        self.refused |= !self.accepts(value);
        if !self.refused {
            self.written.push(value);
        }
        !self.refused
    }

    fn read(&mut self, _io: &mut Io) -> u8 {
        let address = self.address;
        let Some(value) = self.byte_at(self.space, address) else { return 0xFF };
        if self.space == Space::User {
            if address == IT_STS_DYN {
                self.events = 0;
            } else if address >= MAILBOX && usize::from(address - MAILBOX) + 1 == self.mailbox.length {
                self.mailbox.host_finished = true;
            }
        }
        // 6.5.3: after the last byte of user memory come the dynamic registers
        let last = self.space == Space::User && usize::from(address) + 1 == self.memory.len();
        self.address = if last { GPO_CTRL_DYN } else { address.wrapping_add(1) };
        value
    }

    fn end(&mut self, io: &mut Io) {
        match self.space {
            Space::RadioOn | Space::RadioOff if self.head == 2 => self.switch_radio(io, self.space == Space::RadioOn),
            Space::User | Space::System if !self.refused && !self.written.is_empty() => self.commit(io),
            _ => {}
        }
        if self.mailbox.release_by_host() {
            io.cancel(WATCHDOG);
        }
        self.written.clear();
        self.head = 0;
    }

    fn timer(&mut self, io: &mut Io, token: u32) {
        match token {
            PROGRAMMED => self.finish_programming(io),
            PULSE_END => self.gpo.pull_low(io, false),
            SETTLED => self.proofread(io),
            _ => self.mailbox.time_out(),
        }
    }

    fn describe(&self) -> Value {
        json!({
            "ndef": match ndef::read_tag(&self.memory) {
                Ok(records) => json!(records),
                Err(why) => json!({ "error": why }),
            },
            "phone": self.phone.as_ref().map(|phone| self.seen_by(phone)),
            "busy": self.programming.is_some(),
            "writes": self.writes,
            "session_open": self.session,
            "harvesting": self.harvesting,
            "mailbox": self.mailbox.control,
        })
    }

    fn settings(&self) -> Vec<Setting> {
        vec![Setting::switch("phone", "Phone on the antenna"), Setting::text("phone_writes", "Phone writes a web address")]
    }
    fn set(&mut self, io: &mut Io, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "phone" => self.bring_phone(io, value.as_bool().ok_or("phone is true while a phone lies on the antenna")?),
            "phone_writes" => self.phone_writes(io, value.as_str().ok_or("phone_writes is a web address")?),
            "phone_sends" => self.phone_sends(io, value),
            "phone_receives" => self.phone_receives(io),
            _ => unknown(key),
        }
    }

    fn contents(&mut self) -> Option<&mut Vec<u8>> {
        Some(&mut self.memory)
    }
}

pub const ST25DVXXKC: Model = Model {
    name: "ST25DVxxKC",
    roles: &["VDD", "GND", "SCL", "SDA", "GPO", "V_EH", "AC0", "AC1", "EP"],
    needs: &[
        "supply",
        "supply_max",
        "signal_headroom",
        "input_levels",
        "i2c_addresses",
        "start_up_us",
        "bytes",
        "write_us",
        "ic_reference",
        "harvest_volts",
    ],
    ..I2C
};

board::module! { parts: { &ST25DVXXKC => new } }
