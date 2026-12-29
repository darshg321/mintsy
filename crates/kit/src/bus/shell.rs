//! What every small bus chip has in common: supplies, logic levels, start-up time, address pins and the two buses.
//!
//! A chip implements `Device` and says only what is special about it; `Shell` makes a `Part` of it. Most chips are a set
//! of registers behind an address byte. They describe that with `FRAMING` and implement `peek`, `taken` and `poke`.
//! Chips with commands instead leave `FRAMING` alone and get the bytes one by one.
use crate::electrical::Appetite;
use board::{
    Branch, Ctx, Figures, I2cTarget, Kind, Level, Model, Mount, Ns, Part, PartSpec, PinId, Screen, Setting, Severity, SpiTarget,
    Story,
};
use serde_json::{Value, json};
use std::ops::{Deref, DerefMut};

pub const MS: Ns = 1_000_000;

/// Token of the timer that ends a start-up. Devices use small numbers.
const READY: u32 = u32::MAX;

/// How registers are addressed.
#[derive(Debug, Clone, Copy)]
pub struct Framing {
    /// Bytes of a register address on I2C.
    pub address_bytes: u8,
    /// Writes alternate between address and value (Bosch) instead of going on to the next register.
    pub pairs: bool,
    /// Bytes to skip before the first value of an SPI read.
    pub spi_dummies: u8,
}

/// One address byte, bursts in both directions.
pub const REGISTERS: Framing = Framing { address_bytes: 1, pairs: false, spi_dummies: 0 };

pub trait Device {
    /// Pins that choose the address, lowest bit first. They number the entry's `i2c_addresses`.
    const ADDRESS_PINS: &'static [&'static str] = &[];
    /// SPI modes; none for a chip without SPI.
    const SPI_MODES: &'static [u8] = &[];
    /// Restarts after the general call 0x06 (I2C specification 3.1.14).
    const GENERAL_CALL: bool = false;
    /// A low CS means SPI. Not for chips with straps for that.
    const CS_SELECTS_SPI: bool = true;
    /// A low CS turns I2C off until the next power-up (Bosch).
    const CS_LOCKS_SPI: bool = false;
    /// Name of an active-low reset input. The chip is in its reset state and deaf while it is low.
    const RESET_PIN: Option<&'static str> = None;
    /// SPI transfers begin with an opcode that holds an address and the direction, see `opcode`.
    const SPI_OPCODE: bool = false;
    /// Pins that are not logic and have limits of their own.
    const ANALOG_PINS: &'static [&'static str] = &[];
    const FRAMING: Option<Framing> = None;

    /// Pins and nets exist: look up the pins that the shell does not know.
    fn attach(&mut self, _io: &mut Io) {}
    /// State after power-up. The chip stays deaf for `start_up_us` from here on.
    fn reset(&mut self, io: &mut Io);
    /// The start-up time, or one begun with `io.restart`, is over.
    fn ready(&mut self, _io: &mut Io) {}
    fn power_off(&mut self, _io: &mut Io) {}
    /// What it takes from its first supply now: modes with a figure in the entry (`sleep_ua` for "sleep"), each with a factor.
    fn drawing(&self) -> [(&'static str, f64); 2] {
        [("", 0.0); 2]
    }

    // ---- registers ----------------------------------------------------------------------------------------
    /// Register that an address byte means. SPI has the read flag in the highest bit.
    fn locate(&mut self, _io: &mut Io, first: u8, spi: bool) -> u16 {
        u16::from(if spi { first & 0x7F } else { first })
    }
    /// Whether an SPI opcode is meant for this chip, and if so whether it reads.
    fn opcode(&mut self, _io: &mut Io, _first: u8) -> Option<bool> {
        None
    }
    /// A burst starts here: bring everything up to date and take a coherent copy.
    fn latch(&mut self, _io: &mut Io, _address: u16) {}
    /// Value of a register. Must not change anything.
    fn peek(&self, _address: u16) -> u8 {
        0xFF
    }
    /// The register has been read: clear flags, take from a FIFO.
    fn taken(&mut self, _io: &mut Io, _address: u16) {}
    /// Write a register. False = NACK.
    fn poke(&mut self, _io: &mut Io, _address: u16, _value: u8) -> bool {
        true
    }
    /// Where a burst goes on.
    fn next(&self, address: u16) -> u16 {
        address.wrapping_add(1) & 0xFF
    }

    // ---- raw bytes ----------------------------------------------------------------------------------------
    /// For chips with several addresses or movable ones: whether they answer to this one. `None` leaves it to the
    /// address pins and the entry's `i2c_addresses`.
    fn selects(&mut self, _address: u8, _read: bool) -> Option<bool> {
        None
    }
    /// A transfer to the chip's address begins. False = NACK.
    fn begin(&mut self, _io: &mut Io, _read: bool) -> bool {
        true
    }
    fn write(&mut self, _io: &mut Io, _value: u8) -> bool {
        false
    }
    fn read(&mut self, _io: &mut Io) -> u8 {
        0xFF
    }
    /// Stop condition, or CS went high.
    fn end(&mut self, _io: &mut Io) {}
    fn exchange(&mut self, _io: &mut Io, _mosi: u8) -> u8 {
        0xFF
    }
    fn next_out(&self) -> u8 {
        0xFF
    }

    // ---- outside world ------------------------------------------------------------------------------------
    fn timer(&mut self, _io: &mut Io, _token: u32) {}
    fn level(&mut self, _io: &mut Io, _pin: PinId, _level: Level) {}
    fn volts(&mut self, _io: &mut Io, _pin: PinId) {}
    fn describe(&self) -> Value;
    fn settings(&self) -> Vec<Setting> {
        Vec::new()
    }
    fn set(&mut self, io: &mut Io, key: &str, value: &Value) -> Result<(), String>;
    fn screen(&mut self) -> Option<&Screen> {
        None
    }
    fn mount(&self) -> Option<Mount> {
        None
    }
    fn contents(&mut self) -> Option<&mut Vec<u8>> {
        None
    }
}

/// Electrical figures of the entry, the same for all these chips.
struct Sheet {
    /// Range of each supply, in the order of the model table.
    supplies: Vec<[f64; 2]>,
    supply_max: f64,
    /// Signals may exceed the supply by this much ...
    signal_headroom: f64,
    /// ... or go up to this voltage whatever the supply, when it is not 0.
    signal_max: f64,
    /// VIL and VIH as shares of the supply ...
    input_levels: [f64; 2],
    /// ... or in volts, when not 0.
    input_volts: [f64; 2],
    addresses: Vec<u8>,
    start_up: Ns,
    spi_max_hz: u32,
    cs_pull_up: f64,
    /// Resistors from SCL and SDA to the supply, on modules that have them.
    bus_pull_ups: f64,
    /// Output of a regulator between the supply and the logic, 0 without one.
    regulated: f64,
    /// Level an open address pin reads as, for chips with a resistor inside.
    address_open: Option<bool>,
}

pub struct Common {
    pub reference: String,
    /// Supply of the logic side.
    io_volts: f64,
    model: &'static Model,
    sheet: Sheet,
    /// Supply pins with their ground pins.
    supplies: Vec<(PinId, PinId)>,
    /// Which of them feeds the pins.
    io_supply: usize,
    clock: Option<PinId>,
    data: Option<PinId>,
    data_out: Option<PinId>,
    select: Option<PinId>,
    /// Lowest bit first. A chip in a package without such a pin has it at ground.
    address_pins: Vec<Option<PinId>>,
    bus_pulls: Vec<Branch>,
    /// Transistors between the supply and output pins. Open while the chip is off.
    outputs: Vec<Branch>,
    reset_pin: Option<PinId>,
    ready: bool,
    appetite: Appetite,
}

/// `Ctx` and what the shell knows about the chip.
pub struct Io<'a, 'c> {
    ctx: &'a mut Ctx<'c>,
    pub common: &'a mut Common,
}

impl<'c> Deref for Io<'_, 'c> {
    type Target = Ctx<'c>;
    fn deref(&self) -> &Ctx<'c> {
        self.ctx
    }
}
impl<'c> DerefMut for Io<'_, 'c> {
    fn deref_mut(&mut self) -> &mut Ctx<'c> {
        self.ctx
    }
}

impl Io<'_, '_> {
    /// Deaf from now on for this long, as after a soft reset.
    pub fn restart(&mut self, time: Ns) {
        self.common.ready = false;
        self.ctx.cancel(READY);
        self.ctx.after(time, READY);
    }
    /// Time from power-up to the first answer.
    pub fn start_up(&self) -> Ns {
        self.common.sheet.start_up
    }
    /// The way from the supply to a pin, closed for a high output or a pull-up inside the chip. Only in `attach`. The
    /// current then comes from the supply, and a chip cannot feed the rail that it runs from.
    pub fn output(&mut self, pin: PinId) -> Option<Branch> {
        let (supply, _) = *self.common.supplies.get(self.common.io_supply)?;
        let branch = self.ctx.branch(supply, pin);
        self.common.outputs.push(branch);
        Some(branch)
    }
    /// Voltage of the logic side.
    pub fn io_volts(&self) -> f64 {
        self.common.io_volts
    }
    pub fn warn(&mut self, kind: Kind, message: impl FnOnce(&str) -> String) {
        self.tell(Severity::Warning, kind, message);
    }
    pub fn tell<S: Into<Story>>(&mut self, severity: Severity, kind: Kind, story: impl FnOnce(&str) -> S) {
        let name = &self.common.reference;
        self.ctx.report(severity, kind, &[name], || story(name));
    }
}

impl Common {
    fn new(spec: &PartSpec, model: &'static Model) -> Self {
        let figures = Figures::new(&spec.params);
        let supplies = model.supplies.iter().map(|(role, _)| {
            let own = format!("supply_{}", role.to_ascii_lowercase());
            figures.range(if figures.value(&own).is_some() { &own } else { "supply" })
        });
        let sheet = Sheet {
            supplies: supplies.collect(),
            supply_max: figures.number("supply_max"),
            signal_headroom: figures.number("signal_headroom"),
            signal_max: figures.number("signal_max"),
            input_levels: figures.range("input_levels"),
            input_volts: figures.range("input_volts"),
            addresses: figures.list("i2c_addresses").into_iter().map(|address| address as u8).collect(),
            start_up: figures.micros("start_up_us"),
            spi_max_hz: figures.number("spi_max_hz") as u32,
            cs_pull_up: figures.number("cs_pull_up"),
            bus_pull_ups: figures.number("pull_up_ohms"),
            regulated: figures.number("regulated_volts"),
            address_open: figures.value("address_open").and_then(Value::as_bool),
        };
        Self {
            reference: spec.reference.clone(),
            io_volts: 3.3,
            model,
            sheet,
            supplies: Vec::new(),
            io_supply: 0,
            clock: None,
            data: None,
            data_out: None,
            select: None,
            address_pins: Vec::new(),
            bus_pulls: Vec::new(),
            outputs: Vec::new(),
            reset_pin: None,
            appetite: Appetite::new(&spec.params),
            ready: false,
        }
    }

    /// Find the pins and declare the supplies. False when something essential is missing.
    fn wire(&mut self, ctx: &mut Ctx, address_pins: &[&str], reset_pin: Option<&str>) -> bool {
        let complete = self.model.required.iter().all(|role| ctx.pin(role).is_some());
        let either = |ctx: &Ctx, names: [&str; 2]| names.iter().find_map(|name| ctx.pin(name));
        self.clock = either(ctx, ["SCL", "SCK"]);
        self.data = either(ctx, ["SDA", "SDI"]);
        self.data_out = ctx.pin("SDO");
        self.select = ctx.pin("CS");
        self.reset_pin = reset_pin.and_then(|name| ctx.pin(name));
        self.address_pins = address_pins.iter().map(|name| ctx.pin(name)).collect();
        if !complete {
            let name = &self.reference;
            ctx.report(Severity::Error, Kind::Library, &[name], || format!("{name}: supply or bus pins are not identified"));
            return false;
        }
        for (number, (supply, ground)) in self.model.supplies.iter().enumerate() {
            if supply.contains("IO") {
                self.io_supply = number;
            }
            let (Some(supply), Some(ground)) = (ctx.soldered_pin(supply), ctx.soldered_pin(ground)) else { continue };
            ctx.require_power(supply, ground, self.sheet.supplies[number][0], self.sheet.supply_max);
            ctx.limit_volts(supply, -0.3, self.sheet.supply_max);
            self.supplies.push((supply, ground));
        }
        self.appetite.at(self.supplies.first().map(|(supply, _)| *supply));
        if let Some((supply, _)) = self.supplies.get(self.io_supply) {
            ctx.feed_rest(*supply);
        }
        if let (Some(select), Some((supply, _)), true) =
            (self.select, self.supplies.get(self.io_supply).copied(), self.sheet.cs_pull_up > 0.0)
        {
            ctx.pull(select, supply, self.sheet.cs_pull_up);
        }
        if let (Some((supply, _)), true) = (self.supplies.first().copied(), self.sheet.bus_pull_ups > 0.0) {
            self.bus_pulls = [self.clock, self.data].into_iter().flatten().map(|pin| ctx.branch(supply, pin)).collect();
            self.set_bus_pulls(ctx, 0.0);
        }
        true
    }

    /// `drop`: what a regulator takes off the supply before the resistors.
    fn set_bus_pulls(&self, ctx: &mut Ctx, drop: f64) {
        for branch in &self.bus_pulls {
            ctx.close_branch(*branch, self.sheet.bus_pull_ups, drop);
        }
    }

    /// Once the chip is ready. In the moment when a board is switched on nothing draws current yet, and a rail may stand higher than it
    /// ever does again.
    fn check_supplies(&self, ctx: &mut Ctx) {
        for ((supply, _), [_, highest]) in self.supplies.iter().zip(&self.sheet.supplies) {
            if ctx.volts(*supply).unwrap_or(0.0) > highest + 0.05 {
                let name = &self.reference;
                ctx.report(Severity::Error, Kind::Limits, &[name, "supply"], || {
                    format!("{name} runs above its {highest:.1} V limit and may be damaged")
                });
            }
        }
    }

    fn power_up(&mut self, ctx: &mut Ctx, analog: &[&str]) {
        let volts: Vec<f64> = self.supplies.iter().map(|(supply, _)| ctx.volts(*supply).unwrap_or(0.0)).collect();
        self.io_volts = volts.get(self.io_supply).copied().unwrap_or(3.3);
        if self.sheet.regulated > 0.0 {
            let supply = self.io_volts;
            self.io_volts = supply.min(self.sheet.regulated);
            self.set_bus_pulls(ctx, supply - self.io_volts);
        }
        let [low, high] = match self.sheet.input_volts {
            [0.0, 0.0] => self.sheet.input_levels.map(|share| share * self.io_volts),
            levels => levels,
        };
        ctx.set_io(self.io_volts, low, high);
        let highest =
            if self.sheet.signal_max > 0.0 { self.sheet.signal_max } else { self.io_volts + self.sheet.signal_headroom };
        let supply = |role: &str| self.model.supplies.iter().any(|(plus, minus)| role == *plus || role == *minus);
        for role in self.model.roles.iter().filter(|role| !supply(role) && !analog.contains(role) && **role != "NC") {
            for pin in ctx.pins_named(role) {
                ctx.limit_volts(pin, -0.5, highest);
            }
        }
    }

    /// The address that the address pins choose now.
    fn address(&self, ctx: &mut Ctx) -> Option<u8> {
        let mut number = 0;
        for (bit, pin) in self.address_pins.iter().enumerate() {
            let Some(pin) = *pin else { continue };
            let high = match ctx.level(pin) {
                Level::Low => false,
                Level::High => true,
                Level::Floating => {
                    if self.sheet.address_open.is_none() {
                        let (name, label) = (&self.reference, ctx.pin_label(pin));
                        ctx.report(Severity::Error, Kind::Level, &[name, &label], || {
                            format!("{label} floats, so the I2C address of {name} is undefined")
                        });
                    }
                    self.sheet.address_open?
                }
            };
            number |= usize::from(high) << bit;
        }
        self.sheet.addresses.get(number).copied()
    }

    /// Somebody talks to a chip that is still starting.
    #[cold]
    fn too_early(&self, ctx: &mut Ctx) {
        if let Some(pin) = self.reset_pin.filter(|pin| ctx.level(*pin) == Level::Low) {
            let (name, label) = (&self.reference, ctx.pin_label(pin));
            ctx.report(Severity::Warning, Kind::Silent, &[name, &label], || {
                format!("{name} was addressed while {label} is low, which holds it in reset")
            });
            return;
        }
        let (name, time) = (&self.reference, self.sheet.start_up as f64 / 1e6);
        ctx.report(Severity::Warning, Kind::Silent, &[name, "start-up"], || {
            format!("{name} was addressed too soon after power-up or a reset, when it does not answer yet (it needs {time} ms)")
        });
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// This many more address bytes.
    Address(u8),
    /// This many bytes to skip.
    Dummy(u8),
    Read,
    Write,
    /// The general call address was heard.
    GeneralCall,
    /// SPI, before the opcode, and after one for another chip.
    Opcode,
    Ignored,
}

pub struct Shell<D> {
    common: Common,
    device: D,
    wired: bool,
    phase: Phase,
    address: u16,
    /// Direction that the SPI opcode asked for.
    reads: bool,
    /// See `Device::CS_LOCKS_SPI`.
    locked: bool,
}

/// The part for a device, or `None` if the library has no such model.
pub fn part<D: Device + 'static>(spec: &PartSpec, model: &'static Model, device: D) -> Option<Box<dyn Part>> {
    let common = Common::new(spec, model);
    Some(Box::new(Shell { common, device, wired: false, phase: Phase::Write, address: 0, reads: false, locked: false }))
}

impl<D: Device> Shell<D> {
    /// The device, and what it needs to act.
    fn split<'a, 'c>(&'a mut self, ctx: &'a mut Ctx<'c>) -> (&'a mut D, Io<'a, 'c>) {
        (&mut self.device, Io { ctx, common: &mut self.common })
    }

    /// Reset state, and deaf for the start-up time or for as long as the reset pin is low.
    fn restart(&mut self, ctx: &mut Ctx) {
        let held = self.common.reset_pin.is_some_and(|pin| ctx.level(pin) == Level::Low);
        let time = self.common.sheet.start_up;
        let (device, mut io) = self.split(ctx);
        device.reset(&mut io);
        io.restart(time);
        if held || time == 0 {
            io.cancel(READY);
            io.common.ready = !held;
            io.common.check_supplies(io.ctx);
        }
        if io.common.ready {
            device.ready(&mut io);
        }
        self.feed(ctx);
    }
    /// The chip may do something else now, and take another current. Its timers may run on for a while without a supply.
    fn feed(&mut self, ctx: &mut Ctx) {
        if ctx.powered() {
            self.common.appetite.set(ctx, &self.device.drawing());
        }
    }

    fn locate(&mut self, ctx: &mut Ctx, first: u8, spi: bool) -> u16 {
        let (device, mut io) = self.split(ctx);
        device.locate(&mut io, first, spi)
    }

    fn read_register(&mut self, ctx: &mut Ctx) -> u8 {
        let address = self.address;
        let value = self.device.peek(address);
        self.address = self.device.next(address);
        let (device, mut io) = self.split(ctx);
        device.taken(&mut io, address);
        value
    }

    /// A written byte of a chip with registers.
    fn write_register(&mut self, ctx: &mut Ctx, framing: Framing, value: u8, spi: bool) -> bool {
        if let Phase::Address(left) = self.phase {
            let one_byte = framing.address_bytes == 1 || spi;
            self.address = if one_byte { self.locate(ctx, value, spi) } else { self.address << 8 | u16::from(value) };
            self.phase = if left > 1 { Phase::Address(left - 1) } else { Phase::Write };
            return true;
        }
        let address = self.address;
        if framing.pairs {
            self.phase = Phase::Address(framing.address_bytes);
        } else {
            self.address = self.device.next(address);
        }
        let (device, mut io) = self.split(ctx);
        device.poke(&mut io, address, value)
    }
}

impl<D: Device> Part for Shell<D> {
    fn start(&mut self, ctx: &mut Ctx) {
        self.wired = self.common.wire(ctx, D::ADDRESS_PINS, D::RESET_PIN);
        if self.wired {
            let (device, mut io) = self.split(ctx);
            device.attach(&mut io);
        }
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        if !self.wired {
            return;
        }
        if !on {
            self.common.ready = false;
            ctx.cancel(READY);
            self.common.outputs.iter().for_each(|branch| ctx.open_branch(*branch));
            // a regulator without supply takes nothing off: left there, the drop would act as a battery and feed the rail
            self.common.set_bus_pulls(ctx, 0.0);
            let (device, mut io) = self.split(ctx);
            device.power_off(&mut io);
            self.common.appetite.forget();
            return;
        }
        self.common.power_up(ctx, D::ANALOG_PINS);
        self.address = 0;
        self.locked = D::CS_LOCKS_SPI && self.common.select.is_some_and(|select| ctx.level(select) == Level::Low);
        self.restart(ctx);
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        let (device, mut io) = self.split(ctx);
        if token == READY {
            io.common.check_supplies(io.ctx);
            io.common.ready = true;
            device.ready(&mut io);
        } else {
            device.timer(&mut io, token);
        }
        self.feed(ctx);
    }
    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        if self.common.reset_pin == Some(pin) {
            return self.restart(ctx);
        }
        let (device, mut io) = self.split(ctx);
        device.level(&mut io, pin, level);
    }
    fn on_volts(&mut self, ctx: &mut Ctx, pin: PinId, _volts: Option<f64>) {
        let (device, mut io) = self.split(ctx);
        device.volts(&mut io, pin);
    }

    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        let usable = self.wired && !D::SPI_MODES.is_empty() && self.common.select.is_some();
        usable.then_some(self as &mut dyn SpiTarget)
    }
    fn i2c(&mut self) -> Option<&mut dyn I2cTarget> {
        (self.wired && !self.common.sheet.addresses.is_empty()).then_some(self as &mut dyn I2cTarget)
    }
    fn screen(&mut self) -> Option<&Screen> {
        self.device.screen()
    }
    fn mount(&self) -> Option<Mount> {
        self.device.mount()
    }
    fn contents(&mut self) -> Option<&mut Vec<u8>> {
        self.device.contents()
    }

    fn describe(&self) -> Value {
        let mut state = self.device.describe();
        if let Some(state) = state.as_object_mut() {
            state.insert("ready".to_owned(), json!(self.common.ready));
        }
        state
    }
    fn settings(&self) -> Vec<Setting> {
        self.device.settings()
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        let (device, mut io) = self.split(ctx);
        device.set(&mut io, key, value)
    }
}

const NO_PIN: PinId = PinId(u32::MAX);

impl<D: Device> I2cTarget for Shell<D> {
    fn pins(&self) -> [PinId; 2] {
        [self.common.clock, self.common.data].map(|pin| pin.unwrap_or(NO_PIN))
    }

    fn start(&mut self, ctx: &mut Ctx, address: u8, read: bool) -> bool {
        if D::GENERAL_CALL && address == 0 && !read {
            self.phase = Phase::GeneralCall;
            return self.common.ready;
        }
        let selected = self.device.selects(address, read);
        if !selected
            .unwrap_or_else(|| self.common.sheet.addresses.contains(&address) && self.common.address(ctx) == Some(address))
        {
            return false;
        }
        let deselected = self.common.select.is_none_or(|select| ctx.level(select) == Level::High);
        if !D::SPI_MODES.is_empty() && D::CS_SELECTS_SPI && (self.locked || !deselected) {
            let name = &self.common.reference;
            ctx.report(Severity::Error, Kind::Silent, &[name, "port"], || {
                format!("{name} is addressed over I2C, but its CS pin is or was low, so it listens to SPI")
            });
            return false;
        }
        if !self.common.ready {
            self.common.too_early(ctx);
            return false;
        }
        self.phase = match D::FRAMING {
            Some(_) if read => Phase::Read,
            Some(framing) => Phase::Address(framing.address_bytes),
            None => Phase::Write,
        };
        let register = self.address;
        let (device, mut io) = self.split(ctx);
        if !device.begin(&mut io, read) {
            return false;
        }
        if read && D::FRAMING.is_some() {
            device.latch(&mut io, register);
        }
        true
    }

    fn write(&mut self, ctx: &mut Ctx, value: u8) -> bool {
        if self.phase == Phase::GeneralCall {
            if value == 0x06 {
                self.restart(ctx);
            }
            return value == 0x06;
        }
        if let Some(framing) = D::FRAMING {
            return self.write_register(ctx, framing, value, false);
        }
        let (device, mut io) = self.split(ctx);
        device.write(&mut io, value)
    }

    fn read(&mut self, ctx: &mut Ctx) -> u8 {
        if D::FRAMING.is_some() {
            return self.read_register(ctx);
        }
        let (device, mut io) = self.split(ctx);
        device.read(&mut io)
    }

    fn stop(&mut self, ctx: &mut Ctx) {
        if self.phase != Phase::GeneralCall {
            let (device, mut io) = self.split(ctx);
            device.end(&mut io);
        }
        self.feed(ctx);
    }
}

impl<D: Device> SpiTarget for Shell<D> {
    fn pins(&self) -> [PinId; 4] {
        let Common { select, clock, data, data_out, .. } = self.common;
        [select, clock, data, data_out.or(data)].map(|pin| pin.unwrap_or(NO_PIN))
    }
    fn max_hz(&self) -> u32 {
        self.common.sheet.spi_max_hz
    }
    fn supports_mode(&self, mode: u8) -> bool {
        D::SPI_MODES.contains(&mode)
    }

    fn select(&mut self, ctx: &mut Ctx, selected: bool) {
        self.locked |= D::CS_LOCKS_SPI && selected;
        self.phase = if D::SPI_OPCODE { Phase::Opcode } else { Phase::Address(1) };
        let (device, mut io) = self.split(ctx);
        if selected {
            device.begin(&mut io, false);
        } else {
            device.end(&mut io);
            self.feed(ctx);
        }
    }

    fn exchange(&mut self, ctx: &mut Ctx, mosi: u8) -> u8 {
        if !self.common.ready {
            self.common.too_early(ctx);
            return 0xFF;
        }
        let Some(framing) = D::FRAMING else {
            let (device, mut io) = self.split(ctx);
            return device.exchange(&mut io, mosi);
        };
        match self.phase {
            Phase::Read => return self.read_register(ctx),
            Phase::Opcode => {
                let (device, mut io) = self.split(ctx);
                let meant = device.opcode(&mut io, mosi);
                self.reads = meant == Some(true);
                self.phase = if meant.is_some() { Phase::Address(1) } else { Phase::Ignored };
            }
            Phase::Ignored => {}
            Phase::Address(_) if D::SPI_OPCODE && self.reads => {
                self.address = u16::from(mosi);
                self.phase = Phase::Read;
                let register = self.address;
                let (device, mut io) = self.split(ctx);
                device.latch(&mut io, register);
            }
            Phase::Address(_) if D::SPI_OPCODE => {
                self.address = u16::from(mosi);
                self.phase = Phase::Write;
            }
            Phase::Dummy(left) => self.phase = if left > 1 { Phase::Dummy(left - 1) } else { Phase::Read },
            Phase::Address(_) if mosi & 0x80 != 0 => {
                self.address = self.locate(ctx, mosi, true);
                self.phase = if framing.spi_dummies > 0 { Phase::Dummy(framing.spi_dummies) } else { Phase::Read };
                let register = self.address;
                let (device, mut io) = self.split(ctx);
                device.latch(&mut io, register);
            }
            _ => {
                self.write_register(ctx, framing, mosi, true);
            }
        }
        0xFF
    }

    fn next_out(&self, _ctx: &Ctx) -> u8 {
        match (D::FRAMING, self.phase) {
            _ if !self.common.ready => 0xFF,
            (None, _) => self.device.next_out(),
            (Some(_), Phase::Read) => self.device.peek(self.address),
            _ => 0xFF,
        }
    }
}
