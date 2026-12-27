//! `Soc`: every peripheral of the ESP32-S3, the address map that finds them, and the board they drive.
//!
//! # Who looks after which file
//!
//! | Agent | Files |
//! |---|---|
//! | espsoc | `lib` `soc` `system` `clock` `events` `interrupt` `memory` `bench`, and to come: `machine` `cache` `flash` `rtc` `efuse` `systimer` `timer_group` `crypto/*` `guard` (permission control, world controller, assist debug) |
//! | espio | `gpio` (GPIO matrix, IO MUX, RTC IO, sigma delta) `uart` `i2c` `spi` (SPI2, SPI3) `gdma` `i2s` `ledc` `rmt` `pcnt` `mcpwm` `adc` (SENS, `APB_SARADC`, temperature sensor) `usb_serial_jtag` |
//!
//! In the files of the other half change only what a call across needs. Each peripheral may grow into a folder of its own.
//!
//! # How a peripheral is put in
//!
//! A peripheral is a plain struct in its own module, a field of `Soc`, and five methods in an `impl Soc` block next to
//! the struct (`uart_*` as an example; `n` counts instances from 0):
//!
//! - `uart_reset(mem, n)`: registers to their reset values, event cancelled, interrupt off, pads let go. Called at chip
//!   reset and when the firmware sets the reset bit in `SYSTEM_PERIP_RST_EN`.
//! - `uart_read(mem, n, offset) -> u32` and `uart_write(mem, n, offset, value)`: one 32-bit register at a multiple of 4,
//!   offset from the start of the block. Never called while the clock gate is off or the reset bit is set.
//! - `uart_event(mem, n)`: the time asked for with `self.events.set(slot::UART + n, tick)` has come. `self.now` is that
//!   tick; ask again for the next one.
//! - what the board does to a pin: `gpio_level` and `gpio_serial` in `gpio.rs`, which pass it on.
//!
//! What they work with:
//!
//! - **Time**: `self.now` in ticks of 480 MHz (`clock.rs`), `self.ns()` board time, `self.clocks.apb` ticks per APB cycle.
//!   Nothing polls: state between events is computed from `now` when a register is read.
//! - **Interrupts**: `self.set_source(source::UART + n, raw & ena != 0)` after every change of either.
//! - **Board**: `self.fabric`. Only `gpio.rs` drives pads; peripherals ask it which pad carries their signal and pass that
//!   `PinId` (or `None`) to the byte transfers of the fabric. After any call that touches it: `self.pump(mem)`.
//! - **DMA**: `gdma_take` and `gdma_give` in `gdma.rs`, which walk the descriptor lists in `mem`. Memory is reached with
//!   `mem.read` and `mem.write`, which know SRAM and the mapped PSRAM.
//! - **Findings**: `self.report_feature(unit, "what")` for a mode without a model, `self.fabric.report` for the rest.
use crate::adc::Adc;
use crate::clock::{Clocks, Ticks, ns, ticks_at};
use crate::events::{Events, NEVER, slot};
use crate::gdma::Gdma;
use crate::gpio::Gpio;
use crate::i2c::I2c;
use crate::i2s::I2s;
use crate::interrupt::Matrix;
use crate::ledc::Ledc;
use crate::mcpwm::Mcpwm;
use crate::memory::{BusError, Memory};
use crate::pcnt::Pcnt;
use crate::rmt::Rmt;
use crate::spi::Spi;
use crate::system::System;
use crate::uart::Uart;
use crate::usb_serial_jtag::UsbSerialJtag;
use board::{Fabric, Ns, PartId, PinEvent, Severity};

/// A block of registers. Numbers are zero-based, as in the manual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    /// Nothing there.
    None,
    /// Exists in the chip but not here: reads back what was written, and is reported once.
    Unmodelled,
    /// Wi-Fi and Bluetooth: registers of the radio, its baseband and its MAC.
    Radio,
    // system half
    /// SPI0 (the cache) and SPI1 (commands), both to the flash and the PSRAM.
    FlashSpi(u8),
    Efuse,
    RtcCntl,
    RtcI2c,
    TimerGroup(u8),
    Systimer,
    Syscon,
    Aes,
    Sha,
    Rsa,
    DigitalSignature,
    Hmac,
    System,
    Sensitive,
    Interrupt,
    Extmem,
    MmuTable,
    AssistDebug,
    World,
    PeriBackup,
    // pin half
    Uart(u8),
    Gpio,
    RtcIo,
    Sens,
    IoMux,
    I2s(u8),
    I2c(u8),
    Rmt,
    Pcnt,
    Ledc,
    Mcpwm(u8),
    Spi(u8),
    UsbSerialJtag,
    Gdma,
    ApbAdc,
}

pub(crate) const PERIPHERALS: u32 = 0x6000_0000;
const BLOCKS: usize = 0xD1;

/// The peripheral in each 4 KB block from `0x6000_0000` (TRM table 4-3, `soc/reg_base.h`).
static MAP: [Unit; BLOCKS] = map();

const fn map() -> [Unit; BLOCKS] {
    use Unit::{
        Aes, ApbAdc, AssistDebug, DigitalSignature, Efuse, Extmem, FlashSpi, Gdma, Gpio, Hmac, I2c, I2s, Interrupt, IoMux, Ledc,
        Mcpwm, MmuTable, None, Pcnt, PeriBackup, Radio, Rmt, Rsa, RtcCntl, Sensitive, Sha, Spi, Syscon, System, Systimer,
        TimerGroup, Uart, Unmodelled, UsbSerialJtag, World,
    };
    let mut map = [None; BLOCKS];
    map[0x00] = Uart(0);
    map[0x02] = FlashSpi(1);
    map[0x03] = FlashSpi(0);
    map[0x04] = Gpio; // sigma delta at + 0xF00
    map[0x05] = Radio; // FE2
    map[0x06] = Radio; // FE
    map[0x07] = Efuse;
    map[0x08] = RtcCntl; // with RTC IO, SENS and RTC I2C, see `unit_at`
    map[0x09] = IoMux;
    map[0x0B] = Unmodelled; // HINF, SDIO slave
    map[0x0C] = Unmodelled; // UHCI1
    map[0x0E] = Radio; // analog master that the radio and the PLL calibration share (`regi2c`)
    map[0x0F] = I2s(0);
    map[0x10] = Uart(1);
    map[0x11] = Radio; // BT
    map[0x13] = I2c(0);
    map[0x14] = Unmodelled; // UHCI0
    map[0x15] = Unmodelled; // SLCHOST
    map[0x16] = Rmt;
    map[0x17] = Pcnt;
    map[0x18] = Unmodelled; // SLC
    map[0x19] = Ledc;
    map[0x1C] = Radio; // NRX
    map[0x1D] = Radio; // BB
    map[0x1E] = Mcpwm(0);
    map[0x1F] = TimerGroup(0);
    map[0x20] = TimerGroup(1);
    // 0x21 and 0x22 are RTC slow memory
    map[0x23] = Systimer;
    map[0x24] = Spi(0);
    map[0x25] = Spi(1);
    map[0x26] = Syscon;
    map[0x27] = I2c(1);
    map[0x28] = Unmodelled; // SD/MMC host
    map[0x2A] = PeriBackup;
    map[0x2B] = Unmodelled; // TWAI
    map[0x2C] = Mcpwm(1);
    map[0x2D] = I2s(1);
    map[0x2E] = Uart(2);
    map[0x31] = Radio; // Bluetooth controller
    map[0x33] = Radio; // Wi-Fi MAC
    map[0x34] = Radio;
    map[0x35] = Radio; // WDEV
    map[0x38] = UsbSerialJtag;
    map[0x39] = Unmodelled; // USB_WRAP, the pads of USB OTG
    map[0x3A] = Aes;
    map[0x3B] = Sha;
    map[0x3C] = Rsa;
    map[0x3D] = DigitalSignature;
    map[0x3E] = Hmac;
    map[0x3F] = Gdma;
    map[0x40] = ApbAdc;
    map[0x41] = Unmodelled; // LCD and camera
    let mut n = 0x80;
    while n < 0xC0 {
        map[n] = Unmodelled; // USB OTG
        n += 1;
    }
    map[0xC0] = System;
    map[0xC1] = Sensitive;
    map[0xC2] = Interrupt;
    map[0xC4] = Extmem;
    map[0xC5] = MmuTable;
    map[0xCE] = AssistDebug;
    map[0xD0] = World;
    map
}

impl Unit {
    /// Register (0 or 1) and bit in `SYSTEM_PERIP_CLK_EN` and `SYSTEM_PERIP_RST_EN`. `None`: always clocked.
    pub const fn clock_bit(self) -> Option<(usize, u32)> {
        Some(match self {
            Self::FlashSpi(_) => (0, 1),
            Self::Uart(0) => (0, 2),
            Self::I2s(0) => (0, 4),
            Self::Uart(1) => (0, 5),
            Self::Spi(0) => (0, 6),
            Self::I2c(0) => (0, 7),
            Self::Rmt => (0, 9),
            Self::Pcnt => (0, 10),
            Self::Ledc => (0, 11),
            Self::TimerGroup(0) => (0, 13),
            Self::Efuse => (0, 14),
            Self::TimerGroup(_) => (0, 15),
            Self::Spi(_) => (0, 16),
            Self::Mcpwm(0) => (0, 17),
            Self::I2c(_) => (0, 18),
            Self::Mcpwm(_) => (0, 20),
            Self::I2s(_) => (0, 21),
            Self::ApbAdc => (0, 28),
            Self::Systimer => (0, 29),
            Self::PeriBackup => (1, 0),
            Self::Aes => (1, 1),
            Self::Sha => (1, 2),
            Self::Rsa => (1, 3),
            Self::DigitalSignature => (1, 4),
            Self::Hmac => (1, 5),
            Self::Gdma => (1, 6),
            Self::Uart(_) => (1, 9),
            Self::UsbSerialJtag => (1, 10),
            _ => return None,
        })
    }

    pub fn with_clock_bit(register: usize, bit: u32) -> impl Iterator<Item = Self> {
        MAP.iter().copied().filter(move |u| u.clock_bit() == Some((register, bit)))
    }

    pub fn name(self) -> String {
        match self {
            Self::Uart(n) => format!("UART{n}"),
            Self::FlashSpi(n) => format!("SPI{n}"),
            Self::Spi(n) => format!("SPI{}", n + 2),
            Self::I2c(n) => format!("I2C{n}"),
            Self::I2s(n) => format!("I2S{n}"),
            Self::Mcpwm(n) => format!("MCPWM{n}"),
            Self::TimerGroup(n) => format!("timer group {n}"),
            Self::UsbSerialJtag => "USB serial/JTAG".to_owned(),
            other => format!("{other:?}").to_uppercase(),
        }
    }
}

/// How much of the chip a reset takes with it (TRM 7.1.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ResetDepth {
    /// CPUs, peripherals and the digital system. The RTC part keeps its registers and memory.
    Core,
    /// The digital system and the RTC part, but not the power management unit.
    System,
    /// Everything: power-on, brown-out, EN.
    Chip,
}

pub(crate) struct Soc {
    /// The board while the chip runs, an empty one otherwise (see `Processor::run_until`).
    pub fabric: Box<Fabric>,
    pub part: PartId,
    /// Reference of the chip on the board, for findings.
    pub name: String,
    /// Tick of the access or event being handled.
    pub now: Ticks,
    /// The core that makes the access being handled.
    pub core: usize,
    pub clocks: Clocks,
    pub events: Events,
    pub matrix: Matrix,
    pub system: System,
    pub gpio: Gpio,
    pub uart: [Uart; 3],
    pub i2c: [I2c; 2],
    pub spi: [Spi; 2],
    pub gdma: Gdma,
    pub i2s: [I2s; 2],
    pub ledc: Ledc,
    pub rmt: Rmt,
    pub pcnt: Pcnt,
    pub mcpwm: [Mcpwm; 2],
    pub adc: Adc,
    pub usb: UsbSerialJtag,
    /// Registers of blocks without a model, so that they read back what was written.
    scratch: Vec<(u32, Box<[u32; 1024]>)>,
    /// Blocks already reported as unmodelled or used without their clock.
    reported: [u32; BLOCKS.div_ceil(32)],
    /// Board event time the `BOARD` slot was computed from.
    board_event: Option<Ns>,
    heard: Vec<PinEvent>,
}

impl Soc {
    pub fn new(fabric: Box<Fabric>, part: PartId) -> Self {
        let gpio = Gpio::new(&fabric, part);
        let usb = UsbSerialJtag::new(fabric.part_name(part));
        Self {
            name: fabric.part_name(part).to_owned(),
            fabric,
            part,
            now: 0,
            core: 0,
            clocks: Clocks::RESET,
            events: Events::new(),
            matrix: Matrix::new(),
            system: System::new(),
            gpio,
            uart: std::array::from_fn(|_| Uart::default()),
            i2c: std::array::from_fn(|_| I2c::default()),
            spi: std::array::from_fn(|_| Spi::default()),
            gdma: Gdma::default(),
            i2s: std::array::from_fn(|_| I2s::default()),
            ledc: Ledc::default(),
            rmt: Rmt::default(),
            pcnt: Pcnt::default(),
            mcpwm: std::array::from_fn(|_| Mcpwm::default()),
            adc: Adc::default(),
            usb,
            scratch: Vec::new(),
            reported: [0; BLOCKS.div_ceil(32)],
            board_event: None,
            heard: Vec::new(),
        }
    }

    /// Board time of the access or event being handled.
    #[inline]
    pub fn ns(&self) -> Ns {
        ns(self.now)
    }

    /// Reset the peripherals. Flash and PSRAM keep their contents.
    pub fn reset(&mut self, mem: &mut Memory, depth: ResetDepth) {
        self.events = Events::new();
        self.board_event = None;
        self.interrupt_reset();
        self.system_reset();
        self.scratch.clear();
        for unit in MAP {
            self.reset_unit(mem, unit);
        }
        self.gpio_reset(mem);
        self.adc_reset(mem);
        self.usb_reset(mem);
        if depth > ResetDepth::Core {
            self.rtc_io_reset(mem);
        }
        self.pump(mem);
        if depth == ResetDepth::Chip {
            self.gpio_sample_straps();
        }
    }

    /// The reset bit of one peripheral. Blocks that no bit resets are not listed.
    pub fn reset_unit(&mut self, mem: &mut Memory, unit: Unit) {
        match unit {
            Unit::Uart(n) => self.uart_reset(mem, usize::from(n)),
            Unit::I2c(n) => self.i2c_reset(mem, usize::from(n)),
            Unit::Spi(n) => self.spi_reset(mem, usize::from(n)),
            Unit::I2s(n) => self.i2s_reset(mem, usize::from(n)),
            Unit::Mcpwm(n) => self.mcpwm_reset(mem, usize::from(n)),
            Unit::Gdma => self.gdma_reset(mem),
            Unit::Ledc => self.ledc_reset(mem),
            Unit::Rmt => self.rmt_reset(mem),
            Unit::Pcnt => self.pcnt_reset(mem),
            _ => {}
        }
    }

    /// Handle what the board did to our pins, then note when it next needs time. Call after touching the fabric.
    pub fn pump(&mut self, mem: &mut Memory) {
        while self.fabric.has_events(self.part) {
            let mut heard = std::mem::take(&mut self.heard); // keeps its storage from call to call
            self.fabric.swap_events(self.part, &mut heard);
            for event in &heard {
                match event {
                    PinEvent::Level { pin, level, .. } => self.gpio_level(mem, *pin, *level),
                    PinEvent::Serial { pin, byte, .. } => self.gpio_serial(mem, *pin, *byte),
                    // counters, interrupts and polled inputs all work on edges
                    PinEvent::Clock { pin, .. } => self.fabric.want_edges(*pin, true),
                }
            }
            self.heard = heard;
        }
        let next = self.fabric.next_event();
        if next != self.board_event {
            self.board_event = next;
            self.events.set(slot::BOARD, next.map_or(NEVER, ticks_at));
        }
    }

    /// Handle everything due up to `now`, in order.
    pub fn run_events(&mut self, mem: &mut Memory, now: Ticks) {
        while let Some((index, at)) = self.events.take_due(now) {
            self.now = self.now.max(at);
            match index {
                slot::BOARD => {
                    self.board_event = None;
                    self.fabric.advance_to(ns(self.now));
                    self.pump(mem);
                }
                slot::GPIO => self.gpio_event(mem),
                slot::UART..slot::I2C => self.uart_event(mem, index - slot::UART),
                slot::I2C..slot::SPI => self.i2c_event(mem, index - slot::I2C),
                slot::SPI..slot::GDMA => self.spi_event(mem, index - slot::SPI),
                slot::GDMA..slot::I2S => self.gdma_event(mem, index - slot::GDMA),
                slot::I2S..slot::LEDC => self.i2s_event(mem, index - slot::I2S),
                slot::LEDC => self.ledc_event(mem),
                slot::RMT => self.rmt_event(mem),
                slot::PCNT => self.pcnt_event(mem),
                slot::MCPWM..slot::ADC => self.mcpwm_event(mem, index - slot::MCPWM),
                slot::ADC => self.adc_event(mem),
                slot::USB => self.usb_event(mem),
                _ => {}
            }
        }
        self.now = self.now.max(now);
    }

    pub fn unit_at(address: u32) -> Unit {
        let unit = MAP.get((address.wrapping_sub(PERIPHERALS) >> 12) as usize).copied().unwrap_or(Unit::None);
        if unit != Unit::RtcCntl {
            return unit;
        }
        [Unit::RtcCntl, Unit::RtcIo, Unit::Sens, Unit::RtcI2c][(address >> 10 & 3) as usize]
    }

    /// False if the firmware forgot to switch the peripheral on or left it in reset; its registers are dead then.
    #[inline]
    fn alive(&mut self, unit: Unit) -> bool {
        let Some((register, bit)) = unit.clock_bit() else { return true };
        if self.system.clk_en[register] >> bit & 1 == 0 {
            self.report_unit(unit, "mcu-clock-off", " is used while its clock is off, so nothing happens");
            return false;
        }
        if self.system.rst_en[register] >> bit & 1 != 0 {
            self.report_unit(unit, "mcu-reset-held", " is used while its reset bit is still set, so nothing happens");
            return false;
        }
        true
    }

    /// The peripheral has its clock and is out of reset. For what reaches it from outside.
    pub fn is_clocked(&self, unit: Unit) -> bool {
        let running = |(register, bit): (usize, u32)| {
            self.system.clk_en[register] >> bit & 1 != 0 && self.system.rst_en[register] >> bit & 1 == 0
        };
        unit.clock_bit().is_none_or(running)
    }

    #[cold]
    fn report_unit(&mut self, unit: Unit, code: &'static str, what: &str) {
        let Some(block) = MAP.iter().position(|u| *u == unit) else { return };
        if self.first_report(block) {
            let name = unit.name();
            self.fabric.report(Severity::Warning, code, &[&self.name, &name], || format!("{name}{what}"));
        }
    }

    fn first_report(&mut self, block: usize) -> bool {
        let (word, bit) = (block / 32, 1 << (block % 32));
        let first = self.reported[word] & bit == 0;
        self.reported[word] |= bit;
        first
    }

    /// The firmware uses a mode of a peripheral that has no model here.
    #[cold]
    pub fn report_feature(&mut self, unit: Unit, what: &str) {
        let (chip, name) = (self.name.clone(), unit.name());
        self.fabric.report(Severity::Warning, "mcu-unmodelled", &[&chip, &name, what], || {
            format!("{name} of {chip}: not simulated: {what}")
        });
    }

    #[cold]
    fn report_unmodelled(&mut self, address: u32) {
        let block = ((address - PERIPHERALS) >> 12) as usize;
        if self.first_report(block) {
            let place = format!("0x{:08X}", address & !0xFFF);
            self.fabric.report(Severity::Info, "mcu-unmodelled", &[&self.name, &place], || {
                format!("the firmware uses the peripheral at {place}, which is not simulated")
            });
        }
    }

    /// A register of a block without a model: what was last written, 0 at first.
    pub fn scratch_read(&self, address: u32) -> u32 {
        let (block, word) = (address >> 12, (address >> 2 & 0x3FF) as usize);
        self.scratch.iter().find(|(b, _)| *b == block).map_or(0, |(_, words)| words[word])
    }
    pub fn scratch_write(&mut self, address: u32, value: u32) {
        let (block, word) = (address >> 12, (address >> 2 & 0x3FF) as usize);
        if let Some((_, words)) = self.scratch.iter_mut().find(|(b, _)| *b == block) {
            words[word] = value;
        } else {
            let mut words = Box::new([0; 1024]);
            words[word] = value;
            self.scratch.push((block, words));
        }
    }

    /// For blocks that have a file but no model yet.
    pub fn stub_read(&mut self, unit: Unit, offset: u32) -> u32 {
        let address = Self::address_of(unit) + offset;
        self.report_unmodelled(address);
        self.scratch_read(address)
    }
    pub fn stub_write(&mut self, unit: Unit, offset: u32, value: u32) {
        let address = Self::address_of(unit) + offset;
        self.report_unmodelled(address);
        self.scratch_write(address, value);
    }
    fn address_of(unit: Unit) -> u32 {
        PERIPHERALS + (MAP.iter().position(|u| *u == unit).unwrap_or(0) << 12) as u32
    }

    /// One 32-bit register, at an aligned address.
    pub fn read_word(&mut self, mem: &mut Memory, address: u32) -> Result<u32, BusError> {
        let unit = Self::unit_at(address);
        if !self.alive(unit) {
            return Ok(0);
        }
        let (offset, short) = (address & 0xFFC, address & 0x3FC);
        Ok(match unit {
            Unit::Gpio => self.gpio_read(mem, offset),
            Unit::Uart(n) => self.uart_read(mem, usize::from(n), offset),
            Unit::I2c(n) => self.i2c_read(mem, usize::from(n), offset),
            Unit::Spi(n) => self.spi_read(mem, usize::from(n), offset),
            Unit::I2s(n) => self.i2s_read(mem, usize::from(n), offset),
            Unit::Mcpwm(n) => self.mcpwm_read(mem, usize::from(n), offset),
            Unit::Gdma => self.gdma_read(mem, offset),
            Unit::Ledc => self.ledc_read(mem, offset),
            Unit::Rmt => self.rmt_read(mem, offset),
            Unit::Pcnt => self.pcnt_read(mem, offset),
            Unit::IoMux => self.io_mux_read(mem, offset),
            Unit::RtcIo => self.rtc_io_read(mem, short),
            Unit::Sens => self.sens_read(mem, short),
            Unit::ApbAdc => self.apb_adc_read(mem, offset),
            Unit::UsbSerialJtag => self.usb_read(mem, offset),
            Unit::System => self.system_read(mem, offset),
            Unit::Interrupt => self.interrupt_read(mem, offset),
            Unit::None => return Err(BusError),
            _ => {
                self.report_unmodelled(address);
                self.scratch_read(address)
            }
        })
    }

    pub fn write_word(&mut self, mem: &mut Memory, address: u32, value: u32) -> Result<(), BusError> {
        let unit = Self::unit_at(address);
        if !self.alive(unit) {
            return Ok(());
        }
        let (offset, short) = (address & 0xFFC, address & 0x3FC);
        match unit {
            Unit::Gpio => self.gpio_write(mem, offset, value),
            Unit::Uart(n) => self.uart_write(mem, usize::from(n), offset, value),
            Unit::I2c(n) => self.i2c_write(mem, usize::from(n), offset, value),
            Unit::Spi(n) => self.spi_write(mem, usize::from(n), offset, value),
            Unit::I2s(n) => self.i2s_write(mem, usize::from(n), offset, value),
            Unit::Mcpwm(n) => self.mcpwm_write(mem, usize::from(n), offset, value),
            Unit::Gdma => self.gdma_write(mem, offset, value),
            Unit::Ledc => self.ledc_write(mem, offset, value),
            Unit::Rmt => self.rmt_write(mem, offset, value),
            Unit::Pcnt => self.pcnt_write(mem, offset, value),
            Unit::IoMux => self.io_mux_write(mem, offset, value),
            Unit::RtcIo => self.rtc_io_write(mem, short, value),
            Unit::Sens => self.sens_write(mem, short, value),
            Unit::ApbAdc => self.apb_adc_write(mem, offset, value),
            Unit::UsbSerialJtag => self.usb_write(mem, offset, value),
            Unit::System => self.system_write(mem, offset, value),
            Unit::Interrupt => self.interrupt_write(mem, offset, value),
            Unit::None => return Err(BusError),
            _ => {
                self.report_unmodelled(address);
                self.scratch_write(address, value);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench;

    /// `soc/reg_base.h` of ESP-IDF, which is where the firmware gets its addresses from.
    #[test]
    fn addresses_find_their_peripheral() {
        for (address, unit) in [
            (0x6000_0000, Unit::Uart(0)),
            (0x6000_2000, Unit::FlashSpi(1)),
            (0x6000_3000, Unit::FlashSpi(0)),
            (0x6000_4F00, Unit::Gpio),
            (0x6000_7000, Unit::Efuse),
            (0x6000_80BC, Unit::RtcCntl),
            (0x6000_8400, Unit::RtcIo),
            (0x6000_8800, Unit::Sens),
            (0x6000_8C00, Unit::RtcI2c),
            (0x6000_9000, Unit::IoMux),
            (0x6000_F000, Unit::I2s(0)),
            (0x6001_3000, Unit::I2c(0)),
            (0x6001_F000, Unit::TimerGroup(0)),
            (0x6002_0000, Unit::TimerGroup(1)),
            (0x6002_1000, Unit::None), // memory, not registers
            (0x6002_3000, Unit::Systimer),
            (0x6002_4000, Unit::Spi(0)),
            (0x6002_6000, Unit::Syscon),
            (0x6002_7000, Unit::I2c(1)),
            (0x6002_D000, Unit::I2s(1)),
            (0x6003_8000, Unit::UsbSerialJtag),
            (0x6003_F000, Unit::Gdma),
            (0x600C_2800, Unit::Interrupt),
            (0x600C_5000, Unit::MmuTable),
            (0x600D_0000, Unit::World),
            (0x600D_1000, Unit::None),
            (0x5FFF_FFFC, Unit::None),
        ] {
            assert_eq!(Soc::unit_at(address), unit, "{address:#x}");
        }
    }

    #[test]
    fn a_peripheral_without_its_clock_is_dead_and_reported() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, 0x6001_3000, 0x55).unwrap(); // I2C0: gated after reset
        assert_eq!(soc.read_word(&mut mem, 0x6001_3000), Ok(0));
        assert_eq!(soc.fabric.findings()[0].code, "mcu-clock-off");
    }
}
