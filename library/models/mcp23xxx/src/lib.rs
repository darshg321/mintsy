//! MCP23017 and MCP23S17, 16 pins on I2C or SPI, and MCP23008 and MCP23S08 with 8. Section and register numbers refer to
//! Microchip DS20001952C; the small ones (DS21919) have the same registers for one port.
use board::{Figures, Level, Model, Part, PartSpec, PinId};
use kit::bus::I2C;
use kit::bus::port::{Drive, Port};
use kit::bus::shell::{self, Device, Framing, Io, REGISTERS};
use kit::bus::{Line, unknown};
use serde_json::{Value, json};

// Registers of a port, numbered as with BANK = 1 (table 3-1)
const IODIR: usize = 0x0;
const IPOL: usize = 0x1;
const GPINTEN: usize = 0x2;
const DEFVAL: usize = 0x3;
const INTCON: usize = 0x4;
const IOCON: usize = 0x5;
const GPPU: usize = 0x6;
const INTF: usize = 0x7;
const INTCAP: usize = 0x8;
const GPIO: usize = 0x9;
const OLAT: usize = 0xA;
const REGISTERS_PER_PORT: usize = 11;

// IOCON, register 3-6
const BANK: u8 = 0x80;
const MIRROR: u8 = 0x40;
const BYTE_MODE: u8 = 0x20;
const HARDWARE_ADDRESS: u8 = 0x08;
const OPEN_DRAIN: u8 = 0x04;
const ACTIVE_HIGH: u8 = 0x02;

const PINS: [&str; 16] = [
    "GPA0", "GPA1", "GPA2", "GPA3", "GPA4", "GPA5", "GPA6", "GPA7", "GPB0", "GPB1", "GPB2", "GPB3", "GPB4", "GPB5", "GPB6",
    "GPB7",
];

struct Mcp23xxx {
    ports: usize,
    output_ohms: [f64; 2],
    pull_ohms: f64,
    pins: Port,
    interrupts: [Line; 2],
    address_pins: [Option<PinId>; 3],

    registers: [[u8; REGISTERS_PER_PORT]; 2],
    /// Pin levels that the next change is compared with.
    compared: [u8; 2],
    /// Levels on the wires.
    levels: [u8; 2],
    active: [bool; 2],
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let device = Mcp23xxx {
        ports: if figures.number("pins") > 8.0 { 2 } else { 1 },
        output_ohms: figures.range("output_ohms"),
        pull_ohms: figures.number("pull_up_ohms_gpio"),
        pins: Port::default(),
        interrupts: [Line::default(); 2],
        address_pins: [None; 3],
        registers: [[0; REGISTERS_PER_PORT]; 2],
        compared: [0; 2],
        levels: [0; 2],
        active: [false; 2],
    };
    shell::part(spec, &MCP23XXX, device)
}

impl Mcp23xxx {
    fn config(&self) -> u8 {
        self.registers[0][IOCON]
    }

    /// Port and register behind an address (tables 3-4 and 3-5).
    fn decode(&self, address: u16) -> Option<(usize, usize)> {
        let address = usize::from(address);
        let (port, register) = match self.ports {
            1 => (0, address),
            _ if self.config() & BANK != 0 => (address >> 4, address & 0x0F),
            _ => (address & 1, address >> 1),
        };
        (port < self.ports && register < REGISTERS_PER_PORT).then_some((port, register))
    }

    /// Bring the pins in line with direction, latch and pull-up registers.
    fn drive(&mut self, io: &mut Io) {
        for port in 0..self.ports {
            let [directions, latch, pulls] = [IODIR, OLAT, GPPU].map(|register| self.registers[port][register]);
            for bit in 0..8 {
                let is = |register: u8| register >> bit & 1 != 0;
                let drive = match (is(directions), is(latch), is(pulls)) {
                    (true, _, true) => Drive::PulledUp, // 3.5.7: only on inputs
                    (true, _, false) => Drive::Input,
                    (false, true, _) => Drive::High,
                    (false, false, _) => Drive::Low,
                };
                self.pins.set(io, 8 * port + bit, drive);
            }
        }
    }

    // ---- interrupts (3.6) ---------------------------------------------------------------------------------
    /// Look at the pins, and raise what differs from the level before or from `DEFVAL`.
    fn update(&mut self, io: &mut Io) {
        self.levels = self.pins.read(io).to_le_bytes();
        for port in 0..self.ports {
            let registers = &self.registers[port];
            let level = self.levels[port];
            let by_default = registers[INTCON];
            let differs = (level ^ registers[DEFVAL]) & by_default | (level ^ self.compared[port]) & !by_default;
            let causes = differs & registers[GPINTEN] & registers[IODIR];
            // only the first one counts until the interrupt is cleared
            if causes != 0 && !self.active[port] {
                self.registers[port][INTF] = causes;
                self.registers[port][INTCAP] = level ^ self.registers[port][IPOL];
                self.compared[port] = level;
                self.active[port] = true;
            }
        }
        self.show(io);
    }

    fn show(&self, io: &mut Io) {
        let config = self.config();
        let any = self.active[0] || self.active[1];
        for (line, own) in self.interrupts.iter().zip(self.active) {
            let active = if config & MIRROR != 0 { any } else { own };
            if config & OPEN_DRAIN != 0 {
                line.pull_low(io, active);
            } else {
                line.show(io, active == (config & ACTIVE_HIGH != 0), true);
            }
        }
    }

    fn clear(&mut self, io: &mut Io, port: usize) {
        if std::mem::take(&mut self.active[port]) {
            self.registers[port][INTF] = 0;
            self.update(io); // a condition that is still there raises it again
        }
    }
}

impl Device for Mcp23xxx {
    const ADDRESS_PINS: &'static [&'static str] = &["A0", "A1", "A2"];
    const SPI_MODES: &'static [u8] = &[0, 3];
    const SPI_OPCODE: bool = true;
    const RESET_PIN: Option<&'static str> = Some("RESET");
    const FRAMING: Option<Framing> = Some(REGISTERS);

    fn attach(&mut self, io: &mut Io) {
        self.pins = Port::find(io, &PINS[..8 * self.ports], self.output_ohms, self.pull_ohms);
        self.interrupts = ["INTA", "INTB"].map(|name| Line::find(io, name));
        self.address_pins = ["A0", "A1", "A2"].map(|name| io.pin(name));
    }

    fn reset(&mut self, io: &mut Io) {
        self.registers = [[0; REGISTERS_PER_PORT]; 2];
        for port in &mut self.registers {
            port[IODIR] = 0xFF;
        }
        self.active = [false; 2];
        self.pins.reset(io);
        self.levels = self.pins.read(io).to_le_bytes();
        self.compared = self.levels;
        self.show(io);
    }

    /// Figure 3-5. Without HAEN all of them have the address 0 (3.5.6).
    fn opcode(&mut self, io: &mut Io, first: u8) -> Option<bool> {
        let own = if self.config() & HARDWARE_ADDRESS != 0 {
            let high = |pin: &Option<PinId>| pin.is_some_and(|pin| io.level(pin) == Level::High);
            self.address_pins.iter().enumerate().fold(0, |sum, (bit, pin)| sum | u8::from(high(pin)) << bit)
        } else {
            0
        };
        (first >> 1 == 0x20 | own).then_some(first & 1 != 0)
    }

    /// 3.2.1: byte mode stays at the register, or changes between the ports if those lie next to each other.
    fn next(&self, address: u16) -> u16 {
        let paired = self.ports == 2 && self.config() & BANK == 0;
        let last = match (self.ports, paired) {
            (1, _) => 0x0A,
            (_, true) => 0x15,
            _ => 0x1A,
        };
        match address {
            _ if self.config() & BYTE_MODE != 0 && paired => address ^ 1,
            _ if self.config() & BYTE_MODE != 0 => address,
            _ if address >= last => 0,
            _ => address + 1,
        }
    }
    fn peek(&self, address: u16) -> u8 {
        match self.decode(address) {
            Some((_, IOCON)) => self.config(),
            Some((port, GPIO)) => self.levels[port] ^ self.registers[port][IPOL],
            Some((port, register)) => self.registers[port][register],
            None => 0,
        }
    }
    fn taken(&mut self, io: &mut Io, address: u16) {
        if let Some((port, GPIO | INTCAP)) = self.decode(address) {
            self.clear(io, port);
        }
    }

    fn poke(&mut self, io: &mut Io, address: u16, value: u8) -> bool {
        match self.decode(address) {
            // bit 0 does not exist, and with one port neither do BANK and MIRROR (DS21919, register 1-6)
            Some((_, IOCON)) => self.registers[0][IOCON] = value & if self.ports == 1 { 0x3E } else { 0xFE },
            Some((port, GPIO | OLAT)) => self.registers[port][OLAT] = value,
            Some((_, INTF | INTCAP)) | None => {}
            Some((port, register)) => {
                if register == GPINTEN {
                    // pins that were not watched so far are compared with what they are now
                    let fresh = value & !self.registers[port][GPINTEN];
                    self.compared[port] = self.compared[port] & !fresh | self.levels[port] & fresh;
                }
                self.registers[port][register] = value;
            }
        }
        self.drive(io);
        self.update(io);
        true
    }

    fn level(&mut self, io: &mut Io, _pin: PinId, _level: Level) {
        self.update(io);
    }

    fn describe(&self) -> Value {
        let port = |port: usize| {
            json!({
                "levels": self.levels[port],
                "inputs": self.registers[port][IODIR],
                "latch": self.registers[port][OLAT],
                "pull_ups": self.registers[port][GPPU],
                "interrupt": self.active[port],
            })
        };
        if self.ports == 1 { port(0) } else { json!({ "a": port(0), "b": port(1) }) }
    }
    fn set(&mut self, _io: &mut Io, key: &str, _value: &Value) -> Result<(), String> {
        unknown(key)
    }
}

pub const MCP23XXX: Model = Model {
    name: "MCP23xxx",
    roles: &[
        "VDD", "GND", "SCL", "SDA", "CS", "SDO", "A0", "A1", "A2", "RESET", "INTA", "INTB", "GPA0", "GPA1", "GPA2", "GPA3",
        "GPA4", "GPA5", "GPA6", "GPA7", "GPB0", "GPB1", "GPB2", "GPB3", "GPB4", "GPB5", "GPB6", "GPB7", "NC", "EP",
    ],
    required: &["VDD", "GND", "SCL", "SDA", "A0", "A1", "RESET"],
    needs: &["supply", "supply_max", "signal_headroom", "input_levels", "pins", "output_ohms", "pull_up_ohms_gpio"],
    ..I2C
};

board::module! { parts: { &MCP23XXX => new } }
