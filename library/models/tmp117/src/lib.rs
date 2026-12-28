//! TMP117 temperature sensor. Page, table and section numbers refer to its datasheet, SNOSD82D.
//!
//! It converts by its own clock, keeps its settings in an EEPROM, and has an ALERT output with three uses. Its registers have
//! 16 bits and a pointer that stays where it is, so this takes the bytes one by one instead of using `Framing`.
use board::{Figures, Kind, Level, Model, Ns, Part, PartSpec, PinId, Setting, Severity};
use kit::bus::I2C;
use kit::bus::shell::{self, Device, Io};
use kit::bus::{Line, number_in, unknown};
use serde_json::{Value, json};

// Registers, table 7-3, page 25
const TEMPERATURE: usize = 0x00;
const CONFIGURATION: usize = 0x01;
const HIGH_LIMIT: usize = 0x02;
const LOW_LIMIT: usize = 0x03;
const EEPROM_UNLOCK: usize = 0x04;
const EEPROM1: usize = 0x05;
const EEPROM2: usize = 0x06;
const OFFSET: usize = 0x07;
const EEPROM3: usize = 0x08;
const DEVICE_ID: usize = 0x0F;
const COUNT: usize = 9;

// Configuration, table 7-6, pages 27 and 28
const HIGH_ALERT: u16 = 1 << 15;
const LOW_ALERT: u16 = 1 << 14;
const DATA_READY: u16 = 1 << 13;
const BUSY: u16 = 1 << 12;
const MODE: u16 = 0b11 << 10;
const SHUTDOWN: u16 = 0b01 << 10;
const CONTINUOUS_TOO: u16 = 0b10 << 10;
const ONE_SHOT: u16 = 0b11 << 10;
const CYCLE: u16 = 0b111 << 7;
const AVERAGING: u16 = 0b11 << 5;
const THERM: u16 = 1 << 4;
const ACTIVE_HIGH: u16 = 1 << 3;
const SHOWS_READY: u16 = 1 << 2;
const SOFT_RESET: u16 = 1 << 1;
/// What a write changes.
const WRITABLE: u16 = 0x0FFC;
/// What the EEPROM keeps: MOD1 cannot be stored, so one-shot becomes shutdown (note 2, page 28).
const STORED: u16 = WRITABLE & !(1 << 11);
// EEPROM unlock, table 7-10, page 30
const UNLOCKED: u16 = 1 << 15;
const BUSY_TOO: u16 = 1 << 14;

/// The temperature register before the first conversion, section 7.3.1.
const NOTHING_YET: u16 = 0x8000;
/// 0001 100, section 7.5.3.1.5.
const ALERT_RESPONSE: u8 = 0x0C;

// Timers
const CONVERTED: u32 = 0;
const LOADED: u32 = 1;
const PROGRAMMED: u32 = 2;

struct Tmp117 {
    chip_id: u16,
    step_c: f64,
    range: [f64; 2],
    addresses: Vec<u8>,
    power_up: Ns,
    soft_reset: Ns,
    conversion: Ns,
    averages: Vec<f64>,
    cycles_us: Vec<f64>,
    shortest_us: Vec<f64>,
    program: Ns,

    alert: Line,
    clock: Option<PinId>,
    data: Option<PinId>,
    address_pin: Option<PinId>,

    /// What ADD0 chose. None while it floats.
    address: Option<u8>,
    /// Kept without supply.
    eeprom: [u16; COUNT],
    /// Without the flags, which are below.
    registers: [u16; COUNT],
    high: bool,
    low: bool,
    data_ready: bool,
    /// The SMBus alert response has let ALERT go, though the flags stay.
    answered: bool,
    loading: bool,
    programming: bool,

    pointer: usize,
    /// Bytes of this transfer so far.
    count: usize,
    /// High byte of a word that is being written.
    first: u8,
    /// The word that is being read.
    out: [u8; 2],
    /// This transfer is an SMBus alert response.
    responding: bool,

    temperature_c: f64,
    conversions: u64,
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let mut eeprom = [0; COUNT];
    for (register, value) in [CONFIGURATION, HIGH_LIMIT, LOW_LIMIT, OFFSET].into_iter().zip(figures.list("factory")) {
        eeprom[register] = value as u16;
    }
    let chip = Tmp117 {
        chip_id: figures.number("chip_id") as u16,
        step_c: figures.number("step_c"),
        range: figures.range("temperature_range"),
        addresses: figures.list("i2c_addresses").into_iter().map(|address| address as u8).collect(),
        power_up: figures.micros("power_up_us"),
        soft_reset: figures.micros("soft_reset_us"),
        conversion: figures.micros("conversion_us"),
        averages: figures.list("averages"),
        cycles_us: figures.list("cycle_us"),
        shortest_us: figures.list("shortest_cycle_us"),
        program: figures.micros("program_us"),
        alert: Line::default(),
        clock: None,
        data: None,
        address_pin: None,
        address: None,
        eeprom,
        registers: [0; COUNT],
        high: false,
        low: false,
        data_ready: false,
        answered: false,
        loading: false,
        programming: false,
        pointer: TEMPERATURE,
        count: 0,
        first: 0,
        out: [0; 2],
        responding: false,
        temperature_c: 25.0,
        conversions: 0,
    };
    shell::part(spec, &TMP117, chip)
}

fn pick(list: &[f64], index: u16) -> f64 {
    list.get(usize::from(index)).copied().unwrap_or(1.0)
}

impl Tmp117 {
    fn configuration(&self) -> u16 {
        self.registers[CONFIGURATION]
    }
    fn has(&self, bit: u16) -> bool {
        self.configuration() & bit != 0
    }
    fn averaging(&self) -> u16 {
        (self.configuration() & AVERAGING) >> 5
    }

    /// Table 7-7, page 28.
    fn cycle_us(&self) -> f64 {
        let cycle = pick(&self.cycles_us, (self.configuration() & CYCLE) >> 7);
        cycle.max(pick(&self.shortest_us, self.averaging()))
    }

    /// Table 7-2, page 21.
    fn find_address(&mut self, io: &mut Io) {
        let Some(pin) = self.address_pin else { return };
        let at = |other: Option<PinId>| other.is_some_and(|other| io.joined(pin, other));
        // joined to both, it hangs on what pulls the bus up and not on one of its wires
        let number = match (at(self.data), at(self.clock)) {
            (true, false) => 2,
            (false, true) => 3,
            _ => match io.level(pin) {
                Level::Low => 0,
                Level::High => 1,
                Level::Floating => {
                    let label = io.pin_label(pin);
                    io.tell(Severity::Error, Kind::Level, |name| {
                        format!("{label} floats, so the I2C address of {name} is undefined")
                    });
                    self.address = None;
                    return;
                }
            },
        };
        self.address = self.addresses.get(number).copied();
    }

    /// Take the settings from the EEPROM, which keeps the chip busy for a while. Section 7.5.1.1, page 18.
    fn load(&mut self, io: &mut Io, time: Ns) {
        self.halt(io);
        self.registers = self.eeprom;
        self.registers[TEMPERATURE] = NOTHING_YET;
        self.registers[EEPROM_UNLOCK] = 0;
        (self.high, self.low, self.data_ready, self.answered) = (false, false, false, false);
        self.loading = true;
        io.after(time, LOADED);
        self.show_alert(io);
    }
    fn halt(&mut self, io: &mut Io) {
        for timer in [CONVERTED, LOADED, PROGRAMMED] {
            io.cancel(timer);
        }
        (self.loading, self.programming) = (false, false);
    }

    /// A conversion, or several to average, begins now, unless the chip is shut down.
    fn convert(&mut self, io: &mut Io) {
        io.cancel(CONVERTED);
        if self.configuration() & MODE != SHUTDOWN {
            let count = pick(&self.averages, self.averaging()) as Ns;
            io.after(self.conversion * count, CONVERTED);
        }
    }

    fn finish(&mut self, io: &mut Io) {
        let signed = |register: u16| f64::from(register as i16);
        // the offset is added at the end, and the sum stops at the ends of the range: section 7.6.9
        let counts = (self.temperature_c / self.step_c).round() + signed(self.registers[OFFSET]);
        let counts = counts.clamp(f64::from(i16::MIN), f64::from(i16::MAX));
        self.registers[TEMPERATURE] = counts as i16 as u16;
        self.data_ready = true;
        self.conversions += 1;

        let above = counts > signed(self.registers[HIGH_LIMIT]);
        let below = counts < signed(self.registers[LOW_LIMIT]);
        if self.has(THERM) {
            // section 7.4.4.2: the low limit ends what the high one began
            self.high = above || (self.high && !below);
            self.low = false;
        } else {
            self.high |= above;
            self.low |= below;
        }
        if above || below {
            self.answered = false;
        }

        if self.configuration() & MODE == ONE_SHOT {
            self.registers[CONFIGURATION] = self.configuration() & !MODE | SHUTDOWN; // section 7.4.3
        } else {
            io.after((self.cycle_us() * 1e3) as Ns, CONVERTED);
        }
        self.show_alert(io);
    }

    /// Whether ALERT is active, whatever level that is.
    fn is_alerting(&self) -> bool {
        if self.has(SHOWS_READY) { self.data_ready } else { (self.high || self.low) && !self.answered }
    }
    fn show_alert(&self, io: &mut Io) {
        let high = self.is_alerting() == self.has(ACTIVE_HIGH);
        self.alert.show(io, high, false);
    }

    fn word(&self, register: usize) -> u16 {
        let busy = self.loading || self.programming;
        let flag = |on: bool, bit: u16| if on { bit } else { 0 };
        match register {
            CONFIGURATION => {
                let flags = flag(self.high, HIGH_ALERT) | flag(self.low, LOW_ALERT) | flag(self.data_ready, DATA_READY);
                self.configuration() | flags | flag(busy, BUSY)
            }
            EEPROM_UNLOCK => self.registers[EEPROM_UNLOCK] | flag(busy, BUSY_TOO),
            DEVICE_ID => self.chip_id,
            register => self.registers.get(register).copied().unwrap_or(0), // not in the datasheet
        }
    }

    /// Reading clears flags, table 7-6.
    fn has_been_read(&mut self, io: &mut Io) {
        if matches!(self.pointer, TEMPERATURE | CONFIGURATION) {
            self.data_ready = false;
        }
        if self.pointer == CONFIGURATION && !self.has(THERM) {
            (self.high, self.low) = (false, false);
        }
        self.show_alert(io);
    }

    fn has_been_written(&mut self, io: &mut Io, value: u16) {
        if self.loading || self.programming {
            let why = if self.loading { "loads its settings after a reset" } else { "programs its EEPROM" };
            io.warn(Kind::Silent, |name| format!("{name} is written to while it {why}, and ignores it"));
            return;
        }
        match self.pointer {
            CONFIGURATION if value & SOFT_RESET != 0 => return self.load(io, self.soft_reset),
            CONFIGURATION => {
                let value = value & WRITABLE;
                // the second code for continuous conversion reads back as the first one
                let value = if value & MODE == CONTINUOUS_TOO { value & !MODE } else { value };
                let changed = value ^ self.configuration();
                self.registers[CONFIGURATION] = value;
                if changed & (MODE | CYCLE | AVERAGING) != 0 || value & MODE == ONE_SHOT {
                    self.convert(io);
                }
                self.show_alert(io);
            }
            EEPROM_UNLOCK => self.registers[EEPROM_UNLOCK] = value & UNLOCKED,
            HIGH_LIMIT | LOW_LIMIT | EEPROM1 | EEPROM2 | OFFSET | EEPROM3 => self.registers[self.pointer] = value,
            _ => return, // read-only, or nothing there
        }
        if self.registers[EEPROM_UNLOCK] & UNLOCKED != 0 && self.pointer != EEPROM_UNLOCK {
            self.eeprom[self.pointer] = if self.pointer == CONFIGURATION { value & STORED } else { value };
            self.programming = true;
            io.after(self.program, PROGRAMMED);
        }
    }
}

impl Device for Tmp117 {
    const GENERAL_CALL: bool = true; // section 7.5.3.1.6

    fn attach(&mut self, io: &mut Io) {
        self.alert = Line::find(io, "ALERT");
        (self.clock, self.data, self.address_pin) = (io.pin("SCL"), io.pin("SDA"), io.pin("ADD0"));
    }
    /// Power-up or general call. The bus works at once: "I2C read transactions can still be performed with the device during the
    /// power-up period", page 18.
    fn reset(&mut self, io: &mut Io) {
        self.pointer = TEMPERATURE;
        self.find_address(io);
        self.load(io, self.power_up);
    }
    fn power_off(&mut self, io: &mut Io) {
        self.halt(io);
    }
    fn timer(&mut self, io: &mut Io, token: u32) {
        match token {
            LOADED => {
                self.loading = false;
                self.convert(io);
            }
            PROGRAMMED => self.programming = false,
            _ => self.finish(io),
        }
    }
    fn level(&mut self, io: &mut Io, pin: PinId, _level: Level) {
        if self.address_pin == Some(pin) {
            self.find_address(io);
        }
    }

    fn selects(&mut self, address: u8, read: bool) -> Option<bool> {
        self.responding = address == ALERT_RESPONSE && read && !self.has(SHOWS_READY) && self.is_alerting();
        Some(self.responding || self.address == Some(address))
    }
    fn begin(&mut self, _io: &mut Io, read: bool) -> bool {
        self.count = 0;
        if self.responding {
            // the lowest bit says which limit it was, page 21
            self.out = [self.address.unwrap_or_default() << 1 | u8::from(self.high), 0xFF];
        } else if read {
            self.out = self.word(self.pointer).to_be_bytes();
        }
        true
    }
    fn write(&mut self, io: &mut Io, value: u8) -> bool {
        match self.count {
            0 => self.pointer = usize::from(value & 0x0F), // the upper half "must be 0", figure 7-9
            odd if odd % 2 == 1 => self.first = value,
            _ => self.has_been_written(io, u16::from_be_bytes([self.first, value])),
        }
        self.count += 1;
        true
    }
    fn read(&mut self, io: &mut Io) -> u8 {
        let value = self.out.get(self.count).copied().unwrap_or(0xFF); // nothing says what follows the second byte
        if self.count == 0 {
            if !self.responding {
                self.has_been_read(io);
            } else if !self.has(THERM) {
                self.answered = true;
                self.show_alert(io);
            }
        }
        self.count += 1;
        value
    }

    /// Converting and waiting take turns, which this averages as equation 1 on page 14 does.
    fn drawing(&self) -> [(&'static str, f64); 2] {
        match self.configuration() & MODE {
            _ if self.loading => [("standby", 1.0), ("", 0.0)],
            SHUTDOWN => [("shutdown", 1.0), ("", 0.0)],
            ONE_SHOT => [("active", 1.0), ("", 0.0)],
            _ => {
                let conversions = self.conversion as f64 / 1e3 * pick(&self.averages, self.averaging());
                let share = (conversions / self.cycle_us().max(1.0)).min(1.0);
                [("active", share), ("standby", 1.0 - share)]
            }
        }
    }
    fn describe(&self) -> Value {
        let celsius = |register: usize| f64::from(self.registers[register] as i16) * self.step_c;
        json!({
            "temperature_c": self.temperature_c,
            "reading_c": celsius(TEMPERATURE),
            "limits_c": [celsius(LOW_LIMIT), celsius(HIGH_LIMIT)],
            "offset_c": celsius(OFFSET),
            "mode": match self.configuration() & MODE { SHUTDOWN => "shutdown", ONE_SHOT => "one-shot", _ => "continuous" },
            "alert": self.is_alerting(),
            "address": self.address,
            "conversions": self.conversions,
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::number("temperature_c", "Temperature", self.range, 0.1, "°C")]
    }
    fn set(&mut self, _io: &mut Io, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "temperature_c" => self.temperature_c = number_in(key, value, self.range[0], self.range[1])?,
            _ => return unknown(key),
        }
        Ok(())
    }
}

pub const TMP117: Model = Model {
    name: "TMP117",
    roles: &["SCL", "GND", "ALERT", "ADD0", "VDD", "SDA", "EP"],
    needs: &[
        "supply",
        "supply_max",
        "signal_max",
        "input_levels",
        "i2c_addresses",
        "power_up_us",
        "soft_reset_us",
        "conversion_us",
        "averages",
        "cycle_us",
        "shortest_cycle_us",
        "program_us",
        "factory",
        "chip_id",
        "step_c",
        "temperature_range",
    ],
    ..I2C
};

board::module! { parts: { &TMP117 => new } }
