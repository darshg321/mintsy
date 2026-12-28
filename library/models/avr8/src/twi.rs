//! Two-wire serial interface as master (chapter "2-wire Serial Interface"). A program that waits to be addressed waits in vain.
use crate::chip::Chip;
use crate::events::{NEVER, slot};
use crate::ports::Signal;
use crate::soc::Soc;
use avr::Cycles;
use board::{I2cResult, Kind, Level, PinId, Severity};

const TWINT: u8 = 0x80;
const TWEA: u8 = 0x40;
const TWSTA: u8 = 0x20;
const TWSTO: u8 = 0x10;
const TWWC: u8 = 0x08;
const TWEN: u8 = 0x04;
const TWIE: u8 = 0x01;

/// Status codes, tables "Status codes for Master Transmitter Mode" and "Receiver Mode".
mod status {
    pub const START: u8 = 0x08;
    pub const REPEATED: u8 = 0x10;
    pub const WRITE_ACK: u8 = 0x18;
    pub const WRITE_NACK: u8 = 0x20;
    pub const SENT_ACK: u8 = 0x28;
    pub const SENT_NACK: u8 = 0x30;
    pub const READ_ACK: u8 = 0x40;
    pub const READ_NACK: u8 = 0x48;
    pub const GOT_ACK: u8 = 0x50;
    pub const GOT_NACK: u8 = 0x58;
    pub const IDLE: u8 = 0xF8;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Idle,
    Start,
    Address,
    Write,
    Read {
        acknowledge: bool,
    },
    /// `then`: a START follows.
    Stop {
        then: bool,
    },
}

#[derive(Debug)]
pub(crate) struct Twi {
    control: u16,
    status: u16,
    data: u16,
    rate: u16,
    source: Option<usize>,
    step: Step,
    /// Between START and STOP.
    owned: bool,
    /// The slave was addressed for reading.
    reading: bool,
    told: bool,
}

impl Twi {
    pub fn new(chip: &Chip) -> Self {
        let source = chip.interrupt(&["TWI"]);
        Self {
            control: chip.address("TWCR"),
            status: chip.address("TWSR"),
            data: chip.address("TWDR"),
            rate: chip.address("TWBR"),
            source: crate::map::sources(chip).iter().position(|s| Some(s.number) == source),
            step: Step::Idle,
            owned: false,
            reading: false,
            told: false,
        }
    }
}

impl Soc {
    pub fn twi_is_on(&self) -> bool {
        self.twi.control != 0 && self.reg(self.twi.control) & TWEN != 0
    }
    /// Cycles of an SCL period: 16 + 2 TWBR prescaler.
    fn twi_bit(&self) -> Cycles {
        let prescaler = 1 << (2 * (self.reg(self.twi.status) & 3));
        16 + 2 * Cycles::from(self.reg(self.twi.rate)) * prescaler
    }
    fn twi_wires(&self) -> [Option<PinId>; 2] {
        [Signal::TwiClock, Signal::TwiData].map(|signal| self.ports.pin_with(signal))
    }
    fn twi_show(&mut self, code: u8) {
        self.set_reg(self.twi.status, self.reg(self.twi.status) & 3 | code);
    }

    /// Writing a one to TWINT clears it and starts what the other bits ask for.
    pub fn twi_control(&mut self, address: u16, value: u8) {
        let old = self.reg(address);
        let going = value & TWINT != 0;
        let kept = if going { 0 } else { old & TWINT };
        // TWSTA is up to the program, TWSTO is cleared by the STOP
        self.set_reg(address, value & (TWEA | TWSTA | TWSTO | TWEN | TWIE) | old & TWWC | kept);
        self.relist(address);
        if (old ^ value) & TWEN != 0 {
            self.signal_apply(Signal::TwiClock);
            self.signal_apply(Signal::TwiData);
            if value & TWEN == 0 {
                self.twi_abandon();
            }
        }
        if value & TWEN == 0 || !going {
            return;
        }
        let step = if value & TWSTO != 0 {
            Step::Stop { then: value & TWSTA != 0 }
        } else if value & TWSTA != 0 {
            Step::Start
        } else if !self.twi.owned {
            Step::Idle // ready to be addressed, which nobody can do here
        } else {
            match self.reg(self.twi.status) & 0xF8 {
                status::START | status::REPEATED => Step::Address,
                _ if self.twi.reading => Step::Read { acknowledge: value & TWEA != 0 },
                _ => Step::Write,
            }
        };
        self.twi.step = step;
        let bits = match step {
            Step::Idle => return self.events.set(slot::TWI, NEVER),
            Step::Start | Step::Stop { .. } => 1,
            _ => 9,
        };
        self.events.set(slot::TWI, self.now + bits * self.twi_bit());
    }
    pub fn twi_data(&mut self, address: u16, value: u8) {
        if self.reg(self.twi.control) & TWINT == 0 && self.twi.step != Step::Idle {
            self.set_reg(self.twi.control, self.reg(self.twi.control) | TWWC);
            return;
        }
        self.set_reg(self.twi.control, self.reg(self.twi.control) & !TWWC);
        self.set_reg(address, value);
    }
    fn twi_abandon(&mut self) {
        if std::mem::take(&mut self.twi.owned) {
            let [scl, _] = self.twi_wires();
            self.fabric.advance_to(self.ns());
            self.fabric.i2c_stop(scl);
            self.pump();
        }
        self.twi.step = Step::Idle;
        self.events.set(slot::TWI, NEVER);
    }

    /// The step under way is over.
    pub fn twi_event(&mut self) {
        let [scl, sda] = self.twi_wires();
        let step = std::mem::replace(&mut self.twi.step, Step::Idle);
        self.fabric.advance_to(self.ns());
        let code = match step {
            Step::Idle => return,
            Step::Start => {
                let free = [scl, sda].iter().all(|pin| pin.is_some_and(|pin| self.fabric.level(pin) == Level::High));
                if !free && !self.twi.owned {
                    self.twi_stuck(step);
                    return;
                }
                let code = if self.twi.owned { status::REPEATED } else { status::START };
                self.twi.owned = true;
                code
            }
            Step::Address => {
                let address = self.reg(self.twi.data);
                self.twi.reading = address & 1 != 0;
                self.fabric.i2c_rate(scl, (self.clock.hz() / self.twi_bit()) as u32);
                let result = self.fabric.i2c_start(scl, sda, address >> 1, self.twi.reading);
                match (result, self.twi.reading) {
                    (I2cResult::BusFault, _) => {
                        self.twi_stuck(step);
                        return;
                    }
                    (I2cResult::Ack, false) => status::WRITE_ACK,
                    (I2cResult::Nack, false) => status::WRITE_NACK,
                    (I2cResult::Ack, true) => status::READ_ACK,
                    (I2cResult::Nack, true) => status::READ_NACK,
                }
            }
            Step::Write => {
                let value = self.reg(self.twi.data);
                if self.fabric.i2c_write(scl, value) { status::SENT_ACK } else { status::SENT_NACK }
            }
            Step::Read { acknowledge } => {
                let value = self.fabric.i2c_read(scl);
                self.set_reg(self.twi.data, value);
                if acknowledge { status::GOT_ACK } else { status::GOT_NACK }
            }
            Step::Stop { then } => {
                self.twi.owned = false;
                self.fabric.i2c_stop(scl);
                self.pump();
                self.set_reg(self.twi.control, self.reg(self.twi.control) & !TWSTO);
                self.twi_show(status::IDLE);
                if then {
                    self.twi.step = Step::Start;
                    self.events.set(slot::TWI, self.now + self.twi_bit());
                }
                return;
            }
        };
        self.pump();
        self.twi_show(code);
        self.raise(self.twi.source);
    }
    /// A line that stays low keeps the unit waiting for the bus, without an end. It looks again and again.
    fn twi_stuck(&mut self, step: Step) {
        self.twi.step = step;
        self.events.set(slot::TWI, self.now + 100 * self.twi_bit());
        if !std::mem::replace(&mut self.twi.told, true) {
            let name = self.name.clone();
            self.fabric.report(Severity::Error, Kind::Conflict, &[&name, "TWI"], || {
                format!("a line of the I2C bus of {name} stays low, so its TWI waits forever")
            });
        }
    }
    pub fn twi_reset(&mut self) {
        self.twi_abandon();
        let told = self.twi.told;
        self.twi = Twi { told, ..Twi::new(&self.chip) };
        self.twi_show(status::IDLE);
        if self.twi.data != 0 {
            self.set_reg(self.twi.data, 0xFF);
        }
    }
}
