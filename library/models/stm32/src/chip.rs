//! The chip as the entry of the library describes it (`[params.chip]`): what lies where, which interrupt, DMA request and clock gate
//! belongs to it, and what each pad can carry. Nothing about a particular chip stands in the code; what a whole family has in common
//! (registers of the clock tree, flash, DMA) does.
use crate::signal::Signal;
use cortexm::Identity;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

pub(crate) const PORTS: usize = 11;
pub(crate) const SPIS: usize = 6;
pub(crate) const I2CS: usize = 4;
/// USART1 to USART8 or UART8, then the low-power ones.
pub(crate) const USARTS: usize = 10;
pub(crate) const ADCS: usize = 3;
pub(crate) const TIMS: usize = 20;
const LOW_POWER_USART: usize = 8;

/// A block of registers. Numbers are zero-based: `Spi(0)` is SPI1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    /// Nothing there: a bus error.
    None,
    /// Exists in the chip but not here. Reads as zero and is reported once. The number leads to its name.
    Unmodelled(u8),
    Tim(u8),
    Rtc,
    Wwdg,
    Iwdg,
    Spi(u8),
    Usart(u8),
    I2c(u8),
    Pwr,
    Adc,
    Syscfg,
    Exti,
    Gpio(u8),
    Crc,
    Rcc,
    Flash,
    Dma(u8),
    /// The battery-backed SRAM.
    Backup,
    Otg,
    Rng,
    /// The pin remapping and the pad selection of the F1.
    Afio,
    /// Backup registers of the F1.
    Bkp,
    /// The full-speed device controller with a packet memory of its own, and that memory.
    UsbDevice,
    UsbMemory,
}

/// What differs from family to family: the registers of the clock tree, the flash, the DMA, the pads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    F1,
    F4,
}

impl Family {
    /// Frequency of the internal oscillator the chip starts with.
    pub fn hsi_hz(self) -> u64 {
        match self {
            Self::F1 => 8_000_000,
            Self::F4 => 16_000_000,
        }
    }
    /// The slow one behind the watchdog: DS5319 table 25, DS8626 table 42, typical.
    pub fn lsi_hz(self) -> u64 {
        match self {
            Self::F1 => 40_000,
            Self::F4 => 32_000,
        }
    }
    /// The enable registers in the order of `Rcc::enr`: those of the AHBs, then APB1 and APB2.
    fn gates(self) -> [&'static str; 5] {
        match self {
            Self::F1 => ["AHBENR", "", "", "APB1ENR", "APB2ENR"],
            Self::F4 => ["AHB1ENR", "AHB2ENR", "AHB3ENR", "APB1ENR", "APB2ENR"],
        }
    }
}

/// The field of `AFIO_MAPR` that moves the signals of a unit of the F1 to other pads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Remap {
    pub second: bool,
    pub shift: u8,
    pub mask: u32,
}
/// A signal that a pad of the F1 can carry, and the values of the remap field (as a bit mask) with which it does.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Candidate {
    pub signal: Signal,
    pub remap: Option<Remap>,
    pub values: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Core {
    M0,
    M0Plus,
    M3,
    M4F,
}

/// What asks for interrupts. Several of these can share a line of the interrupt controller.
pub(crate) mod line {
    pub const WWDG: usize = 0;
    pub const FLASH: usize = 1;
    pub const RCC: usize = 2;
    /// One for each converter.
    pub const ADC: usize = 3;
    pub const USB: usize = 6;
    pub const RNG: usize = 7;
    pub const EXTI: usize = 8;
    pub const DMA: usize = 48;
    pub const USART: usize = DMA + 16;
    pub const SPI: usize = USART + super::USARTS;
    pub const I2C_EVENT: usize = SPI + super::SPIS;
    pub const I2C_ERROR: usize = I2C_EVENT + super::I2CS;
    /// Update, capture and compare, trigger, break of each timer.
    pub const TIM: usize = I2C_ERROR + super::I2CS;
    pub const COUNT: usize = TIM + 4 * super::TIMS;
}
const NO_VECTOR: u8 = 0xFF;
const WORDS: usize = line::COUNT.div_ceil(64);

/// Where a `line` arrives at the core.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Vector {
    pub number: u8,
    /// Index into `Chip::shared`, 0xFF for a line that has the interrupt to itself.
    pub group: u8,
}
impl Vector {
    const NONE: Self = Self { number: NO_VECTOR, group: 0xFF };
    pub fn exists(self) -> bool {
        self.number != NO_VECTOR
    }
}

/// Who asks a DMA stream for data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Request {
    /// Not wired, or wired to something without a model.
    None,
    SpiRx(u8),
    SpiTx(u8),
    I2cRx(u8),
    I2cTx(u8),
    UsartRx(u8),
    UsartTx(u8),
    Adc(u8),
    /// Timer and the set of its events that request (bit n = `source` n).
    Timer(u8, u8),
}

/// What a timer can do.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Shape {
    /// Capture/compare channels: 0, 1, 2 or 4.
    pub channels: usize,
    pub wide: bool,
    /// Has a main output enable and a repetition counter (TIM1, TIM8).
    pub advanced: bool,
}

/// One bit in the enable, reset and sleep registers of the RCC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Gate {
    /// Which of the family's registers.
    pub register: u8,
    pub bit: u8,
}
impl Gate {
    pub const NONE: Self = Self { register: 0, bit: 0xFF };
}

/// A peripheral of this chip.
#[derive(Debug, Clone)]
struct Place {
    name: String,
    unit: Unit,
    at: u32,
    gate: Gate,
}

/// What answers in one block of 1 KiB.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Block {
    pub unit: Unit,
    pub gate: Gate,
}
impl Block {
    pub const EMPTY: Self = Self { unit: Unit::None, gate: Gate::NONE };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) struct Ram {
    pub at: u32,
    pub kib: u32,
    /// False for memory that hangs on the data bus of the core alone.
    #[serde(default = "yes")]
    pub dma: bool,
}
fn yes() -> bool {
    true
}

/// Limits of the datasheet. Megahertz as whole hertz.
#[derive(Debug, Clone)]
pub(crate) struct Limits {
    pub hclk: u64,
    /// APB1 and APB2.
    pub apb: [u64; 2],
    /// One flash wait state for each of these.
    pub wait_state: u64,
    pub vdd: [f64; 2],
}

/// Factory data in the memory of ST's bootloader.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct System {
    pub at: u32,
    pub kib: u32,
    pub option: u32,
    pub flash_kib: u32,
    pub uid: u32,
    #[serde(default)]
    pub vrefint: u32,
    /// The temperature sensor at 30 °C and at 110 °C.
    #[serde(default)]
    pub cold: u32,
    #[serde(default)]
    pub hot: u32,
}

/// Blocks of 1 KiB, 512 from each of these: `0x4000_0000`, `0x4800_0000`, `0x5000_0000`, `0x5800_0000`.
const BLOCKS: usize = 2048;

/// Everything the rest of the program has to know about this chip.
pub struct Chip {
    pub(crate) family: Family,
    places: Vec<Place>,
    map: Box<[Block; BLOCKS]>,
    /// Beyond `0x6000_0000`: first address, last address, place.
    far: Vec<(u32, u32, usize)>,
    vectors: [Vector; line::COUNT],
    shared: Vec<[u64; WORDS]>,
    /// DMA request by stream and channel.
    pub(crate) requests: [[Request; 8]; 16],
    /// Signal by pad (port * 16 + pin) and function number.
    alternates: Vec<[Signal; 16]>,
    /// The F1 has no function numbers: what each pad can carry there.
    pub(crate) candidates: Vec<Vec<Candidate>>,
    /// Address of each converter.
    pub(crate) adc_at: [u32; ADCS],
    /// Pad (port * 16 + pin) behind each input channel.
    pub(crate) inputs: [[Option<u8>; 16]; ADCS],
    pub(crate) shapes: [Shape; TIMS],
    /// On which APB they are: 0 or 1.
    pub(crate) tim_bus: [u8; TIMS],
    pub(crate) tim_gates: [Gate; TIMS],
    pub(crate) usart_bus: [u8; USARTS],
    pub(crate) spi_bus: [u8; SPIS],
    pub(crate) has_usb_device: bool,
    pub(crate) flash_at: u32,
    pub(crate) flash_bytes: u32,
    /// Start and size of each flash sector, as offsets.
    pub(crate) sectors: Vec<(u32, u32)>,
    pub(crate) ram: Vec<Ram>,
    pub(crate) system: System,
    pub(crate) limits: Limits,
    /// All bits of the enable registers that belong to a peripheral. Ethernet, whose current the datasheets count apart, is not in it.
    pub(crate) gates: [u32; 5],
    /// Bits of `PWR_CR` that exist: the later F4 have scales, an over-drive and an under-drive.
    pub(crate) pwr_bits: u32,
    pub(crate) core: Core,
    pub(crate) identity: Identity,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Description {
    core: String,
    interrupts: u8,
    #[serde(rename = "priority_bits")]
    _priority_bits: u8,
    id: u32,
    flash: Extent,
    sectors: Vec<String>,
    ram: Vec<Ram>,
    system: System,
    units: BTreeMap<String, UnitRow>,
    pins: BTreeMap<String, String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Extent {
    at: u32,
    kib: u32,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UnitRow {
    kind: String,
    at: u32,
    #[serde(default = "one")]
    kib: u32,
    gate: Option<String>,
    remap: Option<String>,
    irq: Option<Irq>,
    #[serde(default)]
    dma: BTreeMap<String, String>,
}
fn one() -> u32 {
    1
}
#[derive(Deserialize)]
#[serde(untagged)]
enum Irq {
    One(u8),
    Many(BTreeMap<String, u8>),
}

impl Chip {
    /// From the params of the part.
    pub fn new(params: &Map<String, Value>) -> Result<Self, String> {
        let description = params.get("chip").ok_or("its entry in the library does not describe the chip ([params.chip])")?;
        let d = Description::deserialize(description).map_err(|e| format!("[params.chip]: {e}"))?;
        let core = match d.core.as_str() {
            "cm0" => Core::M0,
            "cm0p" => Core::M0Plus,
            "cm3" => Core::M3,
            "cm4" => Core::M4F,
            other => return Err(format!("[params.chip]: core '{other}' is not simulated")),
        };
        let number = |key: &str| {
            params.get(key).and_then(Value::as_f64).ok_or_else(|| format!("its entry in the library lacks the figure '{key}'"))
        };
        let hertz = |key: &str| number(key).map(|mhz| (mhz * 1e6) as u64);
        let limits = Limits {
            hclk: hertz("hclk_mhz")?,
            apb: [hertz("apb1_mhz")?, hertz("apb2_mhz")?],
            wait_state: hertz("wait_state_mhz")?,
            vdd: [number("vdd_min")?, number("vdd_max")?],
        };
        let flash_bytes = params.get("flash_kib").and_then(Value::as_u64).map_or(d.flash.kib, |kib| kib as u32) * 1024;
        let family = match d.units.get("RCC").map(|row| row.kind.as_str()) {
            Some(kind) if kind.starts_with("rcc_f4") => Family::F4,
            Some("rcc_f1") => Family::F1,
            _ => return Err("[params.chip.units]: no RCC of a kind that is known".to_owned()),
        };
        let mut chip = Self {
            family,
            places: Vec::new(),
            map: Box::new([Block::EMPTY; BLOCKS]),
            far: Vec::new(),
            vectors: [Vector::NONE; line::COUNT],
            shared: Vec::new(),
            requests: [[Request::None; 8]; 16],
            alternates: vec![[Signal::None; 16]; PORTS * 16],
            candidates: vec![Vec::new(); PORTS * 16],
            adc_at: [0; ADCS],
            inputs: [[None; 16]; ADCS],
            shapes: [Shape::default(); TIMS],
            tim_bus: [0; TIMS],
            tim_gates: [Gate::NONE; TIMS],
            usart_bus: [0; USARTS],
            spi_bus: [0; SPIS],
            has_usb_device: false,
            flash_at: d.flash.at,
            flash_bytes,
            sectors: sectors(&d.sectors, flash_bytes)?,
            ram: d.ram,
            system: d.system,
            limits,
            gates: [0; 5],
            pwr_bits: if d.units.get("PWR").is_some_and(|row| row.kind == "pwr_f405") { 0x43F3 } else { 0xF_FFF3 },
            core,
            identity: Identity { interrupts: d.interrupts, device_id: 0x100F_6000 | d.id },
        };
        for (name, row) in &d.units {
            chip.add_unit(name, row).map_err(|e| format!("[params.chip.units] {name}: {e}"))?;
        }
        if chip.vectors.iter().any(|v| v.exists() && v.number >= d.interrupts) {
            return Err("[params.chip.units]: an interrupt number beyond the last one".to_owned());
        }
        chip.share_vectors();
        for (pad, signals) in &d.pins {
            chip.add_pad(pad, signals, &d.units).map_err(|e| format!("[params.chip.pins] {pad}: {e}"))?;
        }
        Ok(chip)
    }

    fn add_unit(&mut self, name: &str, row: &UnitRow) -> Result<(), String> {
        let place = self.places.len();
        let unit = unit(name, &row.kind).unwrap_or(Unit::Unmodelled(place as u8));
        let gate = row.gate.as_deref().map_or(Ok(Gate::NONE), |text| gate(self.family, text))?;
        if gate != Gate::NONE && name != "ETH" {
            self.gates[usize::from(gate.register)] |= 1 << gate.bit;
        }
        self.places.push(Place { name: name.to_owned(), unit, at: row.at, gate });
        // the ADCs share a block and have a gate each, which `adc` looks at
        let block = Block { unit, gate: if self.family == Family::F4 && unit == Unit::Adc { Gate::NONE } else { gate } };
        for kib in 0..row.kib {
            let Some(number) = block_of(row.at + kib * 1024) else {
                self.far.push((row.at, row.at + row.kib * 1024 - 1, place));
                break;
            };
            self.map[number] = block;
        }
        let bus = u8::from(row.gate.as_deref().is_some_and(|gate| gate.starts_with("APB2")));
        match unit {
            Unit::Tim(n) => {
                self.tim_bus[usize::from(n)] = bus;
                self.tim_gates[usize::from(n)] = gate;
                self.shapes[usize::from(n)] = shape(&row.kind).ok_or("unknown kind of timer")?;
            }
            Unit::Adc => {
                let n = index(name, "ADC", ADCS).ok_or("too many converters")?;
                self.adc_at[usize::from(n)] = row.at;
            }
            Unit::Usart(n) => self.usart_bus[usize::from(n)] = bus,
            Unit::Spi(n) => self.spi_bus[usize::from(n)] = bus,
            Unit::UsbDevice => self.has_usb_device = true,
            _ => {}
        }
        match &row.irq {
            Some(Irq::One(number)) => {
                for line in lines(self.family, unit, name, "") {
                    self.vectors[line].number = *number;
                }
            }
            Some(Irq::Many(numbers)) => {
                for (signal, number) in numbers {
                    for line in lines(self.family, unit, name, signal) {
                        self.vectors[line].number = *number;
                    }
                }
            }
            None => {}
        }
        for (signal, ways) in &row.dma {
            for way in ways.split(' ') {
                let numbers: Vec<usize> = way.split('.').filter_map(|n| n.parse().ok()).collect();
                let new = request(unit, name, signal);
                let (stream, channel) = match numbers[..] {
                    [controller @ 1..=2, stream @ 0..=7, channel @ 0..=7] => ((controller - 1) * 8 + stream, channel),
                    // a channel of the older DMA hears everyone who is wired to it
                    [controller @ 1..=2, channel @ 1..=7] => {
                        let stream = (controller - 1) * 8 + channel - 1;
                        let is_same = |known: &Request| {
                            *known == Request::None
                                || matches!((known, new), (Request::Timer(a, _), Request::Timer(b, _)) if *a == b)
                        };
                        let free = self.requests[stream].iter().position(is_same).ok_or("too many requests at one channel")?;
                        (stream, free)
                    }
                    _ => return Err(format!("'{way}' is no controller, stream and channel")),
                };
                let slot = &mut self.requests[stream][channel];
                match (new, &mut *slot) {
                    (Request::Timer(t, new), Request::Timer(there, events)) if *there == t => *events |= new,
                    (Request::None, _) => {}
                    (new, _) => *slot = new,
                }
            }
        }
        Ok(())
    }

    /// Lines with the same number raise it together.
    fn share_vectors(&mut self) {
        for first in 0..line::COUNT {
            let number = self.vectors[first].number;
            let same = |v: &Vector| v.number == number;
            if number == NO_VECTOR || self.vectors[first].group != 0xFF || self.vectors.iter().filter(|v| same(v)).count() < 2 {
                continue;
            }
            let mut mask = [0; WORDS];
            for (index, vector) in self.vectors.iter_mut().enumerate().filter(|(_, v)| same(v)) {
                mask[index / 64] |= 1 << (index % 64);
                vector.group = self.shared.len() as u8;
            }
            self.shared.push(mask);
        }
    }

    fn add_pad(&mut self, pad: &str, signals: &str, units: &BTreeMap<String, UnitRow>) -> Result<(), String> {
        let place = pad_index(pad).ok_or("is no pad like PA0")?;
        for entry in signals.split(' ') {
            let (name, function) = entry.split_once(':').map_or((entry, None), |(name, function)| (name, Some(function)));
            if let Some((adc, channel)) = name.strip_prefix("ADC").and_then(|rest| rest.split_once("_IN")) {
                let place_of = |text: &str| text.parse::<usize>().ok();
                if let (Some(adc @ 1..=ADCS), Some(channel @ 0..16)) = (place_of(adc), place_of(channel)) {
                    self.inputs[adc - 1][channel] = Some(place);
                }
                continue;
            }
            let Some(function) = function else { continue };
            if self.family == Family::F1 {
                let signal = Signal::named(name);
                let values = function
                    .split('/')
                    .filter_map(|value| value.parse::<u32>().ok())
                    .fold(0, |set, value| set | 1 << value.min(15));
                let unit = name.rsplit_once('_').and_then(|(unit, _)| units.get(unit));
                let remap = unit.and_then(|unit| unit.remap.as_deref()).map(remap).transpose()?;
                if signal != Signal::None {
                    self.candidates[usize::from(place)].push(Candidate { signal, remap, values });
                }
                continue;
            }
            let function: usize = function.parse().map_err(|_| format!("'{entry}' has no function number"))?;
            let signal = Signal::named(name);
            if signal != Signal::None {
                *self.alternates[usize::from(place)].get_mut(function).ok_or("a function number above 15")? = signal;
            }
        }
        Ok(())
    }

    /// The peripheral at an address, and its clock gate.
    #[inline]
    pub(crate) fn block(&self, address: u32) -> Block {
        match block_of(address) {
            Some(number) => self.map[number],
            None => self.far_block(address),
        }
    }
    #[cold]
    fn far_block(&self, address: u32) -> Block {
        let place =
            self.far.iter().find(|(first, last, _)| (*first..=*last).contains(&address)).map(|(.., place)| &self.places[*place]);
        place.map_or(Block::EMPTY, |place| Block { unit: place.unit, gate: place.gate })
    }
    fn place(&self, unit: Unit) -> Option<&Place> {
        self.places.iter().find(|place| place.unit == unit)
    }
    /// As ST calls it, "UART4".
    pub(crate) fn name(&self, unit: Unit) -> &str {
        if unit == Unit::Adc { "ADC" } else { self.place(unit).map_or("?", |place| &place.name) }
    }
    /// Its clock gate, `Gate::NONE` for what always has a clock.
    pub(crate) fn gate(&self, unit: Unit) -> Gate {
        self.place(unit).map_or(Gate::NONE, |place| place.gate)
    }
    /// Address of its first register, 0 if there is none.
    pub(crate) fn at(&self, unit: Unit) -> u32 {
        self.place(unit).map_or(0, |place| place.at)
    }
    pub(crate) fn behind_gate(&self, register: usize, bit: u32) -> Option<Unit> {
        let gate = Gate { register: register as u8, bit: bit as u8 };
        let known = |place: &&Place| place.gate == gate && !matches!(place.unit, Unit::Unmodelled(_));
        self.places.iter().find(known).map(|place| place.unit)
    }

    /// Which converter this gate or reset bit belongs to.
    pub(crate) fn adc_behind(&self, register: usize, bit: u32) -> usize {
        let gate = Gate { register: register as u8, bit: bit as u8 };
        let place = self.places.iter().find(|place| place.unit == Unit::Adc && place.gate == gate);
        place.and_then(|place| self.adc_at.iter().position(|at| *at == place.at)).unwrap_or(0)
    }

    #[inline]
    pub(crate) fn vector(&self, line: usize) -> Vector {
        self.vectors[line]
    }
    /// All lines that arrive at the same interrupt.
    pub(crate) fn group(&self, vector: Vector) -> Option<&[u64; WORDS]> {
        self.shared.get(usize::from(vector.group))
    }

    pub(crate) fn alternate(&self, port: usize, pin: usize, function: usize) -> Signal {
        self.alternates[port * 16 + pin][function]
    }
    pub(crate) fn sector_of(&self, offset: u32) -> usize {
        self.sectors.partition_point(|(start, _)| *start <= offset).saturating_sub(1)
    }
    /// The high half of the addresses of memory that no DMA reaches, or one that does not exist.
    pub(crate) fn private_ram(&self) -> u32 {
        self.ram.iter().find(|ram| !ram.dma).map_or(0xFFFF_0000, |ram| ram.at & 0xFFFF_0000)
    }
}

/// Which lines of a unit a name from the vector table stands for. "" means all of them.
fn lines(family: Family, unit: Unit, name: &str, signal: &str) -> Vec<usize> {
    let at = |base: usize, n: u8| vec![base + usize::from(n)];
    match (unit, signal) {
        (Unit::Wwdg, _) => vec![line::WWDG],
        (Unit::Flash, "" | "GLOBAL") => vec![line::FLASH],
        (Unit::Rcc, "" | "GLOBAL" | "RCC") => vec![line::RCC],
        (Unit::Adc, _) => index(name, "ADC", ADCS).map(|n| line::ADC + usize::from(n)).into_iter().collect(),
        (Unit::Rng, _) => vec![line::RNG],
        (Unit::Usart(n), "" | "GLOBAL") => at(line::USART, n),
        (Unit::Spi(n), "" | "GLOBAL") => at(line::SPI, n),
        (Unit::I2c(n), "EV") => at(line::I2C_EVENT, n),
        (Unit::I2c(n), "ER") => at(line::I2C_ERROR, n),
        (Unit::I2c(n), _) => vec![line::I2C_EVENT + usize::from(n), line::I2C_ERROR + usize::from(n)],
        (Unit::Dma(n), _) => {
            let stream = signal.strip_prefix("CH").and_then(|n| n.parse::<usize>().ok());
            // streams count from 0, the channels of the older DMA from 1
            let stream = if family == Family::F1 { stream.and_then(|s| s.checked_sub(1)) } else { stream };
            stream.filter(|s| *s < 8).map(|s| line::DMA + usize::from(n) * 8 + s).into_iter().collect()
        }
        (Unit::Tim(n), _) => {
            let first = line::TIM + usize::from(n) * 4;
            match signal {
                "CC" => vec![first + 1],
                "TRG" | "COM" => vec![first + 2],
                "BRK" => vec![first + 3],
                "UP" | "" => vec![first], // without a name: one interrupt for everything
                _ => Vec::new(),
            }
        }
        (Unit::Exti, _) => {
            signal.strip_prefix("EXTI").and_then(|n| n.parse::<usize>().ok()).map(|n| line::EXTI + n).into_iter().collect()
        }
        // events that pass through the edge detector on their way (RM0090 table 61 and its text)
        (Unit::Pwr, _) => vec![line::EXTI + 16],
        (Unit::Rtc, "ALARM") => vec![line::EXTI + 17],
        (Unit::Rtc, "TAMP" | "STAMP") => vec![line::EXTI + 21],
        (Unit::Rtc, "WKUP") => vec![line::EXTI + 22],
        (Unit::Otg, "GLOBAL") | (Unit::UsbDevice, "LP") => vec![line::USB],
        (Unit::Otg, "WKUP") => vec![line::EXTI + 18],
        (Unit::Unmodelled(_), "WKUP") if name == "ETH" => vec![line::EXTI + 19],
        (Unit::Unmodelled(_), "WKUP") if name == "USB_OTG_HS" => vec![line::EXTI + 20],
        _ => Vec::new(),
    }
}

/// Timer events that can request a transfer, as bits. They stand in the order of `dma::source`.
fn request(unit: Unit, name: &str, signal: &str) -> Request {
    match (unit, signal) {
        (Unit::Spi(n), "RX") => Request::SpiRx(n),
        (Unit::Spi(n), "TX") => Request::SpiTx(n),
        (Unit::I2c(n), "RX") => Request::I2cRx(n),
        (Unit::I2c(n), "TX") => Request::I2cTx(n),
        (Unit::Usart(n), "RX") => Request::UsartRx(n),
        (Unit::Usart(n), "TX") => Request::UsartTx(n),
        (Unit::Adc, _) => {
            name.strip_prefix("ADC").and_then(|n| n.parse::<u8>().ok()).map_or(Request::None, |n| Request::Adc(n - 1))
        }
        (Unit::Tim(n), _) => {
            let events = ["UP", "CH1", "CH2", "CH3", "CH4", "COM", "TRIG"];
            events.iter().position(|e| *e == signal).map_or(Request::None, |bit| Request::Timer(n, 1 << bit))
        }
        _ => Request::None,
    }
}

/// "TIM12" -> 11
fn index(name: &str, prefix: &str, most: usize) -> Option<u8> {
    let number: usize = name.strip_prefix(prefix)?.parse().ok()?;
    (1..=most).contains(&number).then(|| number as u8 - 1)
}

/// Number of a USART, also as part of a signal: "UART4", "LPUART1".
pub(crate) fn usart_index(name: &str) -> Option<u8> {
    index(name, "USART", LOW_POWER_USART)
        .or_else(|| index(name, "UART", LOW_POWER_USART))
        .or_else(|| index(name, "LPUART", USARTS - LOW_POWER_USART).map(|n| n + LOW_POWER_USART as u8))
}
pub(crate) fn tim_index(name: &str) -> Option<u8> {
    index(name, "TIM", TIMS)
}
pub(crate) fn spi_index(name: &str) -> Option<u8> {
    index(name, "SPI", SPIS)
}
pub(crate) fn i2c_index(name: &str) -> Option<u8> {
    index(name, "I2C", I2CS)
}

/// The model behind a kind of registers, `None` for what is not simulated.
fn unit(name: &str, kind: &str) -> Option<Unit> {
    Some(match kind {
        "gpio_v1" | "gpio_v2" => {
            let letter = name.strip_prefix("GPIO")?.bytes().next()?;
            Unit::Gpio(letter.checked_sub(b'A').filter(|port| usize::from(*port) < PORTS)?)
        }
        "usart_v1" | "usart_v2" => Unit::Usart(usart_index(name)?),
        "spi_v1" | "spi_v1_i2s" | "spi_v2_i2s" => Unit::Spi(spi_index(name)?),
        "i2c_v1" => Unit::I2c(i2c_index(name)?),
        "adc_v1_f4" => Unit::Adc,
        "dma_v2" | "bdma_v1" => Unit::Dma(index(name, "DMA", 2)?),
        "otg_v1" if name == "USB_OTG_FS" => Unit::Otg,
        "rtc_v2_f4" | "rtc_v1" => Unit::Rtc,
        "afio_f1" => Unit::Afio,
        "bkp_v1" => Unit::Bkp,
        "usb_v1" => Unit::UsbDevice,
        "usbram_16x1_512" => Unit::UsbMemory,
        "adc_v1_f1" => Unit::Adc,
        "wwdg_v1" => Unit::Wwdg,
        "iwdg_v1" => Unit::Iwdg,
        "exti_v1" => Unit::Exti,
        "syscfg_f4" => Unit::Syscfg,
        "crc_v1" => Unit::Crc,
        "rng_v1" => Unit::Rng,
        "sram" => Unit::Backup,
        _ if kind.starts_with("pwr_f4") || kind == "pwr_f1" => Unit::Pwr,
        _ if kind.starts_with("rcc_") => Unit::Rcc,
        _ if kind.starts_with("flash_v2_f4") || kind == "flash_v1_f1" => Unit::Flash,
        _ if kind.starts_with("tim_") => Unit::Tim(tim_index(name)?),
        _ => return None,
    })
}

fn shape(kind: &str) -> Option<Shape> {
    let (channels, wide, advanced) = match kind {
        "tim_adv" => (4, false, true),
        "tim_gp16" => (4, false, false),
        "tim_gp32" => (4, true, false),
        "tim_basic" => (0, false, false),
        "tim_1ch" => (1, false, false),
        "tim_2ch" => (2, false, false),
        "tim_1ch_cmp" => (1, false, true),
        "tim_2ch_cmp" => (2, false, true),
        _ => return None,
    };
    Some(Shape { channels, wide, advanced })
}

/// "APB1ENR.17"
fn gate(family: Family, text: &str) -> Result<Gate, String> {
    let wrong = || format!("unknown clock gate '{text}'");
    let (register, bit) = text.split_once('.').ok_or_else(wrong)?;
    let register = family.gates().iter().position(|name| *name == register).ok_or_else(wrong)?;
    let bit = bit.parse().ok().filter(|bit| *bit < 32).ok_or_else(wrong)?;
    Ok(Gate { register: register as u8, bit })
}

/// "MAPR.8.2": register, lowest bit, number of bits.
fn remap(text: &str) -> Result<Remap, String> {
    let parts: Vec<&str> = text.split('.').collect();
    let number = |n: usize| parts.get(n).and_then(|text| text.parse::<u8>().ok()).filter(|n| *n < 32);
    match (parts.first(), number(1), number(2)) {
        (Some(name @ (&"MAPR" | &"MAPR2")), Some(shift), Some(bits)) => {
            Ok(Remap { second: *name == "MAPR2", shift, mask: (1 << bits) - 1 })
        }
        _ => Err(format!("unknown remap field '{text}'")),
    }
}

/// "PA5" -> 5, "PB0" -> 16
pub(crate) fn pad_index(name: &str) -> Option<u8> {
    let bytes = name.as_bytes();
    let port = bytes.get(1)?.checked_sub(b'A').filter(|port| bytes[0] == b'P' && usize::from(*port) < PORTS)?;
    let pin: u8 = name.get(2..)?.parse().ok().filter(|pin| *pin < 16)?;
    Some(port * 16 + pin)
}

#[inline]
fn block_of(address: u32) -> Option<usize> {
    // the upper bits say which half and which bus, those between them are zero
    (address & 0xE7F8_0000 == 0x4000_0000).then_some(((address >> 27 & 3) << 9 | address >> 10 & 0x1FF) as usize)
}

/// `["4x16", "1x64"]`: count and KiB. Those beyond the flash of this part are left out.
fn sectors(rows: &[String], flash_bytes: u32) -> Result<Vec<(u32, u32)>, String> {
    let mut start = 0;
    let mut all = Vec::new();
    for row in rows {
        let (count, kib) = row
            .split_once('x')
            .and_then(|(count, kib)| Some((count.parse::<u32>().ok()?, kib.parse::<u32>().ok()?)))
            .ok_or_else(|| format!("[params.chip] sectors: '{row}' is no count and size like 4x16"))?;
        for _ in 0..count {
            all.push((start, kib * 1024));
            start += kib * 1024;
        }
    }
    if flash_bytes == 0 || flash_bytes > start {
        return Err(format!("[params.chip] sectors: they make {} KiB, the flash has {}", start / 1024, flash_bytes / 1024));
    }
    all.retain(|(start, _)| *start < flash_bytes);
    Ok(all)
}
