//! TMP117. Tables and sections are those of the datasheet SNOSD82D.
use board::{Figures, Model, Ns, Part, PartSpec, Setting};
use kit::bus::shell::{self, Device, Io};
use kit::bus::{I2C, number_in, unknown};
use serde_json::{Value, json};

// table 7-3
const TEMPERATURE: u8 = 0x00;
const CONFIGURATION: u8 = 0x01;
const ID: u8 = 0x0F;

const DATA_READY: u16 = 1 << 13;
/// What a program can write of the configuration (table 7-6).
const WRITABLE: u16 = 0x0FFC;

const CONVERTED: u32 = 0;

struct Tmp117 {
    id: u16,
    /// Degrees per count.
    step_c: f64,
    first_result: Ns,
    cycle: Ns,

    temperature_c: f64,
    result: u16,
    configuration: u16,
    /// 7.5.3.1.3: the register that reads and writes go to, until another one is named.
    pointer: u8,
    /// Bytes written or read since the start condition.
    count: usize,
    written: u8,
    reading: [u8; 2],
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let chip = Tmp117 {
        id: figures.number("chip_id") as u16,
        step_c: figures.number("step_c"),
        first_result: figures.micros("first_result_us"),
        cycle: figures.micros("cycle_us"),
        temperature_c: 25.0,
        result: 0,
        configuration: 0,
        pointer: 0,
        count: 0,
        written: 0,
        reading: [0; 2],
    };
    shell::part(spec, &TMP117, chip)
}

impl Device for Tmp117 {
    const ADDRESS_PINS: &'static [&'static str] = &["ADD0"];

    fn reset(&mut self, io: &mut Io) {
        // table 7-3
        (self.result, self.configuration, self.pointer) = (0x8000, 0x0220, 0);
        io.cancel(CONVERTED);
    }
    fn ready(&mut self, io: &mut Io) {
        io.after(self.first_result, CONVERTED);
    }
    fn timer(&mut self, io: &mut Io, _token: u32) {
        self.result = (self.temperature_c / self.step_c).round() as i16 as u16;
        self.configuration |= DATA_READY;
        io.after(self.cycle, CONVERTED);
    }

    fn begin(&mut self, _io: &mut Io, read: bool) -> bool {
        self.count = 0;
        if read {
            self.reading = match self.pointer {
                TEMPERATURE => self.result,
                CONFIGURATION => self.configuration,
                ID => self.id,
                _ => 0,
            }
            .to_be_bytes();
            if [TEMPERATURE, CONFIGURATION].contains(&self.pointer) {
                self.configuration &= !DATA_READY; // table 7-6
            }
        }
        true
    }
    fn write(&mut self, _io: &mut Io, value: u8) -> bool {
        match self.count {
            0 => self.pointer = value,
            1 => self.written = value,
            2 if self.pointer == CONFIGURATION => {
                let new = u16::from_be_bytes([self.written, value]);
                self.configuration = self.configuration & !WRITABLE | new & WRITABLE;
            }
            _ => {}
        }
        self.count += 1;
        true
    }
    fn read(&mut self, _io: &mut Io) -> u8 {
        let value = self.reading[self.count % 2];
        self.count += 1;
        value
    }

    fn describe(&self) -> Value {
        json!({ "temperature_c": self.temperature_c, "result": f64::from(self.result as i16) * self.step_c })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::number("temperature_c", "Temperature", [-55.0, 150.0], 0.1, "°C")]
    }
    fn set(&mut self, _io: &mut Io, key: &str, value: &Value) -> Result<(), String> {
        match key {
            "temperature_c" => self.temperature_c = number_in(key, value, -55.0, 150.0)?,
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
        "signal_headroom",
        "input_levels",
        "i2c_addresses",
        "start_up_us",
        "chip_id",
        "step_c",
        "first_result_us",
        "cycle_us",
    ],
    ..I2C
};

board::module! { parts: { &TMP117 => new } }
