//! A chip on a small board, driven register by register without a CPU.
use crate::Soc;
use crate::chip::{Chip, Family, Unit};
use crate::machine::regions;
use crate::rcc::ResetCause;
use board::{
    BoardSpec, Ctx, Fabric, I2cTarget, Level, ModelFactory, Ns, Part, PartSpec, PinId, PinSpec, SerialByte, SpiTarget, Wave,
};
use cortexm::{Bus, Cycles, Memory, Width};
use serde_json::{Value, json};
use std::rc::Rc;

pub(crate) const RCC: u32 = 0x4002_3800;

pub(crate) struct Rig {
    pub soc: Soc,
    pub mem: Memory,
    pub now: Cycles,
}

/// Pads the test microcontroller has, each on a net of its own name.
const PADS: [&str; 27] = [
    "PA0", "PA1", "PA2", "PA3", "PA4", "PA5", "PA6", "PA7", "PA8", "PA9", "PA10", "PB0", "PB1", "PB3", "PB6", "PB7", "PB10",
    "PB4", "PB11", "PC0", "PC4", "PC6", "PC7", "PC8", "PC9", "PC10", "PC11",
];

/// The chip of an entry in the library.
pub(crate) fn chip(entry: &str) -> Chip {
    let path = format!("{}/../../mcu/{entry}/part.toml", env!("CARGO_MANIFEST_DIR"));
    let entry: Value = toml::from_str(&std::fs::read_to_string(path).expect("an entry")).expect("TOML");
    let mut params = entry["params"].as_object().expect("params").clone();
    params
        .extend(entry["rules"].as_object().expect("rules").iter().map(|(name, figure)| (name.clone(), figure["value"].clone())));
    Chip::new(&params).expect("a good description")
}

/// A two-column pin list: role, net.
pub(crate) fn part(reference: &str, model: &str, params: &Value, pins: &[(&str, &str)]) -> PartSpec {
    let pins = pins
        .iter()
        .enumerate()
        .map(|(n, (name, net))| PinSpec { number: (n + 1).to_string(), name: (*name).into(), net: Some((*net).into()) })
        .collect();
    let params = params.as_object().cloned().unwrap_or_default();
    PartSpec { reference: reference.into(), model: model.into(), params, pins, ..PartSpec::default() }
}

pub(crate) fn board_with(parts: Vec<PartSpec>, crystal: Option<f64>) -> BoardSpec {
    let mut pads: Vec<(&str, &str)> = PADS.iter().map(|p| (*p, *p)).collect();
    pads.extend([("PH0", "OSC_IN"), ("PH1", "OSC_OUT"), ("VDD", "+3V3"), ("VDDA", "+3V3"), ("VSS", "GND")]);
    let mut all =
        vec![part("U1", "STM32", &json!({}), &pads), part("PS1", "Supply", &json!({}), &[("OUT", "+3V3"), ("GND", "GND")])];
    all.extend(parts);
    all.extend(crystal.map(|hz| part("X1", "Crystal", &json!({ "hz": hz }), &[("OSC1", "OSC_IN"), ("OSC2", "OSC_OUT")])));
    let mut nets: Vec<String> = all.iter().flat_map(|p| p.pins.iter().filter_map(|p| p.net.clone())).collect();
    nets.sort();
    nets.dedup();
    BoardSpec { name: "test".into(), processors: vec!["U1".into()], nets, parts: all, faults: Vec::new() }
}

impl Rig {
    pub fn bare() -> Self {
        Self::with(Vec::new())
    }

    /// These parts around the chip, and an 8 MHz crystal.
    pub fn with(parts: Vec<PartSpec>) -> Self {
        Self::build(&board_with(parts, Some(8e6)))
    }
    pub fn with_crystal(hz: Option<f64>) -> Self {
        Self::build(&board_with(Vec::new(), hz))
    }

    /// Another chip of the library.
    pub fn of(entry: &str, parts: Vec<PartSpec>) -> Self {
        Self::build_with(entry, &board_with(parts, Some(8e6)))
    }

    fn build(spec: &BoardSpec) -> Self {
        Self::build_with("stm32f40x", spec)
    }

    fn build_with(entry: &str, spec: &BoardSpec) -> Self {
        let fabric = Box::new(Fabric::new(spec, models as ModelFactory).expect("board builds"));
        let part = fabric.processors()[0];
        let chip = self::chip(entry);
        let mem = Memory::new(regions(&chip, vec![0xFF; chip.flash_bytes as usize]));
        let mut rig = Self { soc: Soc::new(&fabric, part, chip), mem, now: 0 };
        rig.soc.fabric = fabric;
        rig.soc.reset(&mut rig.mem, 0, ResetCause::PowerOn);
        let rcc = rig.soc.chip.at(Unit::Rcc);
        let enables: &[u32] = if rig.soc.chip.family == Family::F1 { &[0x14, 0x18, 0x1C] } else { &[0x30, 0x34, 0x40, 0x44] };
        for enable in enables {
            rig.write(rcc + enable, u32::MAX);
        }
        rig
    }

    pub fn pad(&self, name: &str) -> PinId {
        self.soc.fabric.pin_of(self.soc.part, name).expect("pad exists")
    }

    pub fn read(&mut self, address: u32) -> u32 {
        self.soc.read(&mut self.mem, address, Width::Word, self.now).expect("mapped")
    }
    pub fn write(&mut self, address: u32, value: u32) {
        self.soc.write(&mut self.mem, address, Width::Word, value, self.now).expect("mapped");
    }
    pub fn write16(&mut self, address: u32, value: u32) {
        self.soc.write(&mut self.mem, address, Width::Half, value, self.now).expect("mapped");
    }
    pub fn modify(&mut self, address: u32, clear: u32, set: u32) {
        let value = self.read(address);
        self.write(address, value & !clear | set);
    }

    /// Let time pass, ticking at every deadline like the core does. Returns the number of ticks.
    pub fn advance(&mut self, cycles: Cycles) -> u32 {
        let end = self.now + cycles;
        let mut ticks = 0;
        while self.soc.deadline() <= end {
            self.now = self.now.max(self.soc.deadline());
            self.soc.tick(&mut self.mem, self.now);
            ticks += 1;
            assert!(ticks < 1_000_000, "events never end");
        }
        self.now = end;
        ticks
    }
    pub fn advance_ns(&mut self, ns: Ns) -> u32 {
        self.advance(ns * self.soc.clock.hz() / 1_000_000_000)
    }

    pub fn irq(&self, number: usize) -> bool {
        self.soc.irq_lines()[number / 32] >> (number % 32) & 1 != 0
    }

    /// Put pads into an alternate function, e.g. `("PA5", 5)`.
    pub fn alternate(&mut self, pads: &[(&str, u32)]) {
        for (pad, function) in pads {
            let (port, pin) = locate(pad);
            let afr = port + 0x20 + pin / 8 * 4;
            self.modify(afr, 15 << (pin % 8 * 4), function << (pin % 8 * 4));
            self.modify(port, 3 << (pin * 2), 2 << (pin * 2));
        }
    }
    /// Mode register value: 0 input, 1 output, 3 analog.
    pub fn mode(&mut self, pad: &str, mode: u32) {
        let (port, pin) = locate(pad);
        self.modify(port, 3 << (pin * 2), mode << (pin * 2));
    }
    /// 1 pull-up, 2 pull-down.
    pub fn pull(&mut self, pad: &str, pull: u32) {
        let (port, pin) = locate(pad);
        self.modify(port + 0x0C, 3 << (pin * 2), pull << (pin * 2));
    }
    pub fn set(&mut self, pad: &str, high: bool) {
        let (port, pin) = locate(pad);
        self.write(port + 0x18, 1 << (pin + if high { 0 } else { 16 }));
    }
    pub fn input(&mut self, pad: &str) -> bool {
        let (port, pin) = locate(pad);
        self.read(port + 0x10) >> pin & 1 != 0
    }
    /// Let a part of the test board do something.
    pub fn poke(&mut self, reference: &str, key: &str, value: &Value) {
        self.soc.fabric.advance_to(self.soc.clock.ns(self.now));
        self.soc.fabric.set(reference, key, value).expect("setting exists");
        self.soc.run_events(&mut self.mem, self.now);
        self.soc.pump(&mut self.mem);
    }
    pub fn state(&self, reference: &str) -> Value {
        self.soc.fabric.describe()["parts"][reference]["state"].clone()
    }
    pub fn found(&self, code: &str) -> bool {
        self.soc.fabric.findings().iter().any(|f| f.kind.name() == code)
    }

    /// HSE and PLL to 168 MHz, APB1 at 42 and APB2 at 84 MHz, as flight controllers do.
    pub fn full_speed(&mut self) {
        self.modify(RCC, 0, 1 << 16);
        self.advance_ns(3_000_000);
        self.write(RCC + 4, 8 | 336 << 6 | 1 << 22 | 7 << 24);
        self.modify(RCC, 0, 1 << 24);
        self.advance_ns(1_000_000);
        self.write(RCC + 8, 2 | 5 << 10 | 4 << 13);
        assert_eq!(self.read(RCC + 8) >> 2 & 3, 2, "running from the PLL");
    }
}

fn locate(pad: &str) -> (u32, u32) {
    let port = u32::from(pad.as_bytes()[1] - b'A');
    (0x4002_0000 + port * 0x400, pad[2..].parse().expect("pad number"))
}

pub(crate) fn models(spec: &PartSpec) -> Option<Box<dyn Part>> {
    Some(match spec.model.as_str() {
        "Supply" => Box::new(Supply),
        "Echo" => Box::new(Echo::default()),
        "Register" => Box::new(Register::default()),
        "Wire" => Box::new(Wire::default()),
        "UsbHost" => Box::new(Port),
        _ => return None,
    })
}

/// A PC's USB port: 15 k pull-downs while plugged in.
struct Port;
impl Port {
    fn plug(ctx: &mut Ctx, on: bool) {
        for pin in ["DP", "DM"].map(|n| ctx.pin(n)).into_iter().flatten() {
            if on { ctx.drive(pin, 0.0, 15e3) } else { ctx.release(pin) }
        }
    }
}
impl Part for Port {
    fn start(&mut self, ctx: &mut Ctx) {
        Self::plug(ctx, true);
    }
    fn set(&mut self, ctx: &mut Ctx, _key: &str, value: &Value) -> Result<(), String> {
        Self::plug(ctx, value == true);
        Ok(())
    }
}

struct Supply;
impl Part for Supply {
    fn start(&mut self, ctx: &mut Ctx) {
        for (name, volts) in [("OUT", 3.3), ("GND", 0.0)] {
            for pin in ctx.pins_named(name) {
                ctx.drive(pin, volts, 0.01);
            }
        }
    }
}

/// SPI chip that answers each byte with the previous one plus one, starting from 0xA0 after select.
#[derive(Default)]
struct Echo {
    pins: Vec<PinId>,
    next: u8,
    heard: Vec<u8>,
}
impl Part for Echo {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = ["CS", "SCK", "SDI", "SDO"].iter().filter_map(|n| ctx.pin(n)).collect();
    }
    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        Some(self)
    }
    fn describe(&self) -> Value {
        json!(self.heard)
    }
}
impl SpiTarget for Echo {
    fn pins(&self) -> [PinId; 4] {
        [self.pins[0], self.pins[1], self.pins[2], self.pins[3]]
    }
    fn max_hz(&self) -> u32 {
        24_000_000
    }
    fn supports_mode(&self, mode: u8) -> bool {
        matches!(mode, 0 | 3)
    }
    fn select(&mut self, _ctx: &mut Ctx, _selected: bool) {
        self.next = 0xA0;
    }
    fn exchange(&mut self, _ctx: &mut Ctx, mosi: u8) -> u8 {
        self.heard.push(mosi);
        std::mem::replace(&mut self.next, mosi.wrapping_add(1))
    }
}

/// I2C chip at 0x76 with 256 registers holding their own number.
#[derive(Default)]
struct Register {
    pins: Vec<PinId>,
    pointer: u8,
    pointed: bool,
    writes: Vec<(u8, u8)>,
    stops: u32,
}
impl Part for Register {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pins = ["SCL", "SDA"].iter().filter_map(|n| ctx.pin(n)).collect();
    }
    fn i2c(&mut self) -> Option<&mut dyn I2cTarget> {
        Some(self)
    }
    fn describe(&self) -> Value {
        json!({ "writes": self.writes, "stops": self.stops, "pointer": self.pointer })
    }
}
impl I2cTarget for Register {
    fn pins(&self) -> [PinId; 2] {
        [self.pins[0], self.pins[1]]
    }
    fn start(&mut self, _ctx: &mut Ctx, address: u8, _read: bool) -> bool {
        self.pointed = false;
        address == 0x76
    }
    fn write(&mut self, _ctx: &mut Ctx, value: u8) -> bool {
        if std::mem::replace(&mut self.pointed, true) {
            self.writes.push((self.pointer, value));
            self.pointer = self.pointer.wrapping_add(1);
        } else {
            self.pointer = value;
        }
        true
    }
    fn read(&mut self, _ctx: &mut Ctx) -> u8 {
        self.pointer = self.pointer.wrapping_add(1);
        self.pointer.wrapping_sub(1)
    }
    fn stop(&mut self, _ctx: &mut Ctx) {
        self.stops += 1;
    }
}

/// One wire that can drive a level or voltage, send characters and waves, and remembers what it hears.
#[derive(Default)]
struct Wire {
    pin: Option<PinId>,
    levels: Vec<bool>,
    serial: Vec<(u8, u32, Ns)>,
    waves: Vec<Rc<Wave>>,
}
impl Part for Wire {
    fn start(&mut self, ctx: &mut Ctx) {
        self.pin = ctx.pin("W");
    }
    fn on_level(&mut self, _ctx: &mut Ctx, _pin: PinId, level: Level) {
        self.levels.push(level == Level::High);
    }
    fn on_serial(&mut self, ctx: &mut Ctx, _pin: PinId, byte: SerialByte) {
        self.serial.push((byte.value, byte.baud, ctx.now()));
    }
    fn on_wave(&mut self, _ctx: &mut Ctx, _pin: PinId, wave: &Rc<Wave>) {
        self.waves.push(wave.clone());
    }
    fn describe(&self) -> Value {
        let waves: Vec<Value> = self
            .waves
            .iter()
            .map(|w| json!({ "start": w.start, "length": w.length, "idle_high": w.idle_high, "edges": w.edges }))
            .collect();
        json!({ "levels": self.levels, "serial": self.serial, "waves": waves })
    }
    fn set(&mut self, ctx: &mut Ctx, key: &str, value: &Value) -> Result<(), String> {
        let pin = self.pin.ok_or("not wired")?;
        match key {
            "volts" => match value.as_f64() {
                Some(volts) => ctx.drive(pin, volts, 50.0),
                None => ctx.release(pin),
            },
            "send" => {
                let (value, baud) = (value["value"].as_u64().unwrap_or(0) as u8, value["baud"].as_u64().unwrap_or(0) as u32);
                ctx.send_serial(pin, SerialByte::new(value, baud));
            }
            "wave" => {
                let edges = serde_json::from_value(value["edges"].clone()).map_err(|e| e.to_string())?;
                let start = ctx.now() + value["delay"].as_u64().unwrap_or(0);
                ctx.send_wave(pin, Wave { start, length: value["length"].as_u64().unwrap_or(0), idle_high: true, edges });
            }
            _ => return Err("no such setting".into()),
        }
        Ok(())
    }
}
