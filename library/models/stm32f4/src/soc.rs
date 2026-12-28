//! `Soc`: every peripheral of the STM32F405, the bus that decodes their addresses, and the board they drive.
//!
//! The peripherals are plain structs in their own modules. Work that crosses them (a DMA stream feeding an SPI
//! that talks to a chip on the board) is written as `impl Soc` blocks next to the peripheral it belongs to.
use crate::adc::Adcs;
use crate::alternate::Signal;
use crate::clock::Clock;
use crate::dma::Dma;
use crate::events::{Events, NEVER, slot};
use crate::exti::Exti;
use crate::flash::Flash;
use crate::gpio::Gpio;
use crate::i2c::I2c;
use crate::misc::{Crc, Rng};
use crate::rcc::{HSI_HZ, Rcc, ResetCause};
use crate::rtc::Rtc;
use crate::spi::Spi;
use crate::timer::Timer;
use crate::usart::Usart;
use crate::watchdog::{Iwdg, Wwdg};
use board::{Ahead, Fabric, Kind, Ns, PartId, PinEvent, PinId, Severity};
use cortexm::{Bus, BusError, Cycles, Memory, Width};
use otg::Otg;

/// A block of registers. Numbers are zero-based: `Spi(0)` is SPI1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unit {
    /// Nothing there: a bus error.
    None,
    /// Exists in the chip but not here. Reads as zero and is reported once.
    Unmodelled,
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
    /// The 4 KiB of battery-backed SRAM.
    Backup,
}

/// The peripheral in each 1 KiB block from `0x4000_0000` (RM0090 table 1).
static MAP: [Unit; 256] = map();

const fn map() -> [Unit; 256] {
    use Unit::{Adc, Backup, Crc, Dma, Exti, Flash, Gpio, I2c, Iwdg, Pwr, Rcc, Rtc, Spi, Syscfg, Tim, Unmodelled, Usart, Wwdg};
    let mut map = [Unit::None; 256];
    // APB1: TIM2..7, TIM12..14, then the rest in address order
    let mut n = 0;
    while n < 6 {
        map[n] = Tim(n as u8 + 1);
        n += 1;
    }
    map[0x06] = Tim(11);
    map[0x07] = Tim(12);
    map[0x08] = Tim(13);
    map[0x0A] = Rtc;
    map[0x0B] = Wwdg;
    map[0x0C] = Iwdg;
    map[0x0D] = Unmodelled; // I2S2ext
    map[0x0E] = Spi(1);
    map[0x0F] = Spi(2);
    map[0x10] = Unmodelled; // I2S3ext
    map[0x11] = Usart(1);
    map[0x12] = Usart(2);
    map[0x13] = Usart(3);
    map[0x14] = Usart(4);
    map[0x15] = I2c(0);
    map[0x16] = I2c(1);
    map[0x17] = I2c(2);
    map[0x19] = Unmodelled; // CAN1, CAN2
    map[0x1A] = Unmodelled;
    map[0x1C] = Pwr;
    map[0x1D] = Unmodelled; // DAC
    // APB2
    map[0x40] = Tim(0);
    map[0x41] = Tim(7);
    map[0x44] = Usart(0);
    map[0x45] = Usart(5);
    map[0x48] = Adc;
    map[0x4B] = Unmodelled; // SDIO
    map[0x4C] = Spi(0);
    map[0x4E] = Syscfg;
    map[0x4F] = Exti;
    map[0x50] = Tim(8);
    map[0x51] = Tim(9);
    map[0x52] = Tim(10);
    // AHB1
    n = 0;
    while n < 9 {
        map[0x80 + n] = Gpio(n as u8);
        n += 1;
    }
    map[0x8C] = Crc;
    map[0x8E] = Rcc;
    map[0x8F] = Flash;
    n = 0x90;
    while n < 0x94 {
        map[n] = Backup;
        n += 1;
    }
    map[0x98] = Dma(0);
    map[0x99] = Dma(1);
    n = 0xA0;
    while n < 0xA5 {
        map[n] = Unmodelled; // Ethernet
        n += 1;
    }
    map
}

impl Unit {
    /// Bus (AHB1, AHB2, AHB3, APB1, APB2) and bit in the RCC enable and reset registers. `None`: always clocked.
    pub fn clock_bit(self) -> Option<(usize, u32)> {
        Some(match self {
            Self::Gpio(n) => (0, u32::from(n)),
            Self::Crc => (0, 12),
            Self::Backup => (0, 18),
            Self::Dma(n) => (0, 21 + u32::from(n)),
            Self::Tim(n @ 1..=6) => (3, u32::from(n) - 1),
            Self::Tim(n @ 11..=13) => (3, u32::from(n) - 5),
            Self::Wwdg => (3, 11),
            Self::Spi(n @ 1..=2) => (3, 13 + u32::from(n)),
            Self::Usart(n @ 1..=4) => (3, 16 + u32::from(n)),
            Self::I2c(n) => (3, 21 + u32::from(n)),
            Self::Pwr => (3, 28),
            Self::Tim(0) => (4, 0),
            Self::Tim(7) => (4, 1),
            Self::Usart(0) => (4, 4),
            Self::Usart(5) => (4, 5),
            Self::Spi(0) => (4, 12),
            Self::Syscfg => (4, 14),
            Self::Tim(n @ 8..=10) => (4, 8 + u32::from(n)),
            _ => return None, // the ADCs have one bit each and are checked separately
        })
    }

    pub fn with_clock_bit(bus: usize, bit: u32) -> Option<Self> {
        if (bus, bit) == (4, 8) {
            return Some(Self::Adc); // one reset bit for all three
        }
        MAP.iter().copied().find(|u| u.clock_bit() == Some((bus, bit)))
    }

    fn name(self) -> String {
        match self {
            Self::Usart(n @ 3..=4) => format!("UART{}", n + 1),
            Self::Gpio(n) => format!("GPIO{}", char::from(b'A' + n)),
            Self::Tim(n) => format!("TIM{}", n + 1),
            Self::Spi(n) => format!("SPI{}", n + 1),
            Self::Usart(n) => format!("USART{}", n + 1),
            Self::I2c(n) => format!("I2C{}", n + 1),
            Self::Dma(n) => format!("DMA{}", n + 1),
            other => format!("{other:?}").to_uppercase(),
        }
    }
}

pub struct Soc {
    /// The board, for as long as the chip runs. An empty one otherwise.
    pub(crate) fabric: Box<Fabric>,
    pub(crate) part: PartId,
    /// The supply pin that is the converters' reference.
    pub(crate) vdda: Option<PinId>,
    /// Reference of the microcontroller on the board, for findings.
    pub(crate) mcu_name: String,
    /// Cycle of the access or event being handled.
    pub(crate) now: Cycles,
    /// Cycles during which the chip ran but the core did not: it was held in reset, or stalled by the flash. The
    /// core's cycle counter lags behind `now` by this much.
    pub(crate) skew: Cycles,
    /// `skew` has just grown under a running core. It has to stop there: what it was allowed to run counted without that.
    pub(crate) is_stalled: bool,
    pub(crate) clock: Clock,
    pub(crate) events: Events,
    pub(crate) irq: [u32; 4],
    pub(crate) gpio: Gpio,
    pub(crate) exti: Exti,
    pub(crate) rcc: Rcc,
    pub(crate) flash: Flash,
    pub(crate) dma: Dma,
    pub(crate) spi: [Spi; 3],
    pub(crate) i2c: [I2c; 3],
    pub(crate) usart: [Usart; 6],
    pub(crate) tim: [Timer; 14],
    pub(crate) adc: Adcs,
    pub(crate) rtc: Rtc,
    backup: Vec<u32>,
    pub(crate) iwdg: Iwdg,
    pub(crate) wwdg: Wwdg,
    pub(crate) crc: Crc,
    pub(crate) rng: Rng,
    pub(crate) otg: Otg,
    /// Blocks already reported as unmodelled or used without their clock.
    reported: [u32; 8],
    /// Board event time the `BOARD` slot was computed from.
    board_event: Option<Ns>,
    heard: Vec<PinEvent>,
    ahead: Ahead,
    /// Something happened at a pin that is no GPIO: a supply, the reset or the boot pin.
    pub(crate) disturbed: bool,
}

impl Soc {
    pub(crate) fn new(fabric: &Fabric, part: PartId) -> Self {
        let crystal = |name: &str| fabric.pin_of(part, name).and_then(|pin| fabric.crystal_hz(pin));
        let rcc = Rcc::new(crystal("PH0"), crystal("PC14"));
        let gpio = Gpio::new(|name| fabric.pin_of(part, name), |pin| fabric.meets_processor(pin));
        Self {
            mcu_name: fabric.part_name(part).to_owned(),
            fabric: Box::default(),
            part,
            vdda: fabric.pin_of(part, "VDDA"),
            now: 0,
            skew: 0,
            is_stalled: false,
            clock: Clock::new(HSI_HZ),
            events: Events::new(),
            irq: [0; 4],
            gpio,
            exti: Exti::default(),
            rcc,
            flash: Flash::new(),
            dma: Dma::new(),
            spi: std::array::from_fn(|_| Spi::new()),
            i2c: std::array::from_fn(|_| I2c::new()),
            usart: std::array::from_fn(|_| Usart::new()),
            tim: std::array::from_fn(Timer::new),
            adc: Adcs::new(),
            rtc: Rtc::new(),
            backup: vec![0; 1024],
            iwdg: Iwdg::new(),
            wwdg: Wwdg::new(),
            crc: Crc::new(),
            rng: Rng::new(),
            otg: Otg::new(&otg::STM32F405),
            reported: [0; 8],
            board_event: None,
            heard: Vec::new(),
            ahead: Ahead::default(),
            disturbed: false,
        }
    }

    /// Reset every peripheral. Flash contents survive, and so does the backup domain unless power went away.
    pub(crate) fn reset(&mut self, mem: &mut Memory, now: Cycles, cause: ResetCause) {
        self.now = now;
        self.events = Events::new();
        self.board_event = None;
        self.irq = [0; 4];
        for n in 0..3 {
            self.reset_unit(mem, Unit::Spi(n));
            self.reset_unit(mem, Unit::I2c(n));
        }
        for n in 0..6 {
            self.reset_unit(mem, Unit::Usart(n));
        }
        for n in 0..14 {
            self.reset_unit(mem, Unit::Tim(n));
        }
        for unit in [Unit::Dma(0), Unit::Dma(1), Unit::Adc, Unit::Exti, Unit::Syscfg, Unit::Wwdg, Unit::Crc] {
            self.reset_unit(mem, unit);
        }
        self.rng = Rng::new();
        self.iwdg = Iwdg::new();
        self.otg.reset();
        self.flash_reset();
        self.rcc_reset(cause);
        if cause == ResetCause::PowerOn {
            self.rtc_backup_reset();
            self.backup.fill(0);
        }
        self.rtc_clock_changed();
        self.gpio_reset(mem);
        self.schedule_usb();
    }

    pub(crate) fn reset_unit(&mut self, mem: &mut Memory, unit: Unit) {
        match unit {
            Unit::Tim(n) => self.timer_reset(mem, usize::from(n)),
            Unit::Spi(n) => self.spi_reset(mem, usize::from(n)),
            Unit::Usart(n) => self.usart_reset(mem, usize::from(n)),
            Unit::I2c(n) => self.i2c_reset(usize::from(n)),
            Unit::Dma(n) => self.dma_reset(usize::from(n)),
            Unit::Adc => self.adc_reset(),
            Unit::Gpio(n) => self.gpio_reset_port(mem, usize::from(n)),
            Unit::Exti => self.exti_reset(),
            Unit::Syscfg => self.syscfg_reset(mem),
            Unit::Wwdg => {
                self.wwdg = Wwdg::new();
                self.events.set(slot::WWDG, NEVER);
                self.set_irq(0, false);
            }
            Unit::Crc => self.crc = Crc::new(),
            _ => {}
        }
    }

    /// Board time of the access or event being handled.
    #[inline]
    pub(crate) fn ns(&self) -> Ns {
        self.clock.ns(self.now)
    }

    #[inline]
    pub(crate) fn set_irq(&mut self, number: usize, on: bool) {
        let (word, bit) = (number >> 5, 1 << (number & 31));
        if on { self.irq[word] |= bit } else { self.irq[word] &= !bit }
    }

    /// Handle what the board did to our pins, then note when it next needs time. Call after touching the fabric.
    pub(crate) fn pump(&mut self, mem: &mut Memory) {
        let now = self.ns();
        loop {
            while let Some(event) = self.ahead.take(now) {
                self.hear(mem, &event);
            }
            if !self.fabric.has_events(self.part) {
                break;
            }
            let mut heard = std::mem::take(&mut self.heard); // keeps its storage from call to call
            self.fabric.swap_events(self.part, &mut heard);
            for event in &heard {
                // another processor had its turn first and is ahead of us
                if event.at() > now { self.ahead.keep(*event) } else { self.hear(mem, event) }
            }
            self.heard = heard;
        }
        let next = [self.fabric.next_event(), self.ahead.next()].into_iter().flatten().min();
        if next != self.board_event {
            self.board_event = next;
            let at = next.map_or(NEVER, |ns| self.clock.cycles_at(ns));
            self.events.set(slot::BOARD, at);
        }
    }

    fn hear(&mut self, mem: &mut Memory, event: &PinEvent) {
        match event {
            PinEvent::Level { pin, level, .. } => self.gpio_level(mem, *pin, *level),
            // timers, EXTI and polled inputs all work on edges
            PinEvent::Clock { pin, .. } => self.fabric.want_edges(*pin, true),
            PinEvent::Serial { pin, byte, .. } => {
                if let Some((port, pin)) = self.gpio.locate(*pin) {
                    self.usart_hear(mem, self.gpio.signal_at(port, pin), *byte);
                }
            }
        }
    }

    /// The core clock changed, so moments kept in nanoseconds fall on other cycles.
    pub(crate) fn clock_moved(&mut self) {
        self.board_event = None;
        let next = [self.fabric.next_event(), self.ahead.next()].into_iter().flatten().min();
        self.events.set(slot::BOARD, next.map_or(NEVER, |ns| self.clock.cycles_at(ns)));
        self.schedule_usb();
        self.rtc_clock_changed();
        for n in 0..self.usart.len() {
            self.usart_listen(n);
        }
    }

    pub(crate) fn schedule_usb(&mut self) {
        let at = self.otg.next_event().map_or(NEVER, |ns| self.clock.cycles_at(ns));
        self.events.set(slot::USB, at);
        let irq = self.otg.irq();
        self.set_irq(67, irq);
    }

    /// Handle everything due up to `now`, in order.
    pub(crate) fn run_events(&mut self, mem: &mut Memory, now: Cycles) {
        while let Some((index, at)) = self.events.take_due(now) {
            self.now = self.now.max(at);
            match index {
                slot::BOARD => {
                    self.board_event = None;
                    self.fabric.advance_to(self.clock.ns(self.now));
                    self.pump(mem);
                }
                slot::USB => {
                    self.otg.tick(self.clock.ns(self.now));
                    self.schedule_usb();
                }
                slot::RCC => self.rcc_update(),
                slot::FLASH => self.flash_event(),
                slot::RTC => self.rtc_event(),
                slot::WWDG => self.wwdg_event(),
                slot::COPY => self.dma_copy(mem),
                slot::SPI..slot::I2C => self.spi_event(mem, index - slot::SPI),
                slot::I2C..slot::USART => self.i2c_event(mem, index - slot::I2C),
                slot::USART..slot::ADC => self.usart_event(mem, index - slot::USART),
                slot::ADC..slot::TIM => self.adc_event(mem, index - slot::ADC),
                _ => self.timer_event(mem, index - slot::TIM),
            }
        }
        self.now = self.now.max(now);
    }

    pub(crate) fn unit_at(address: u32) -> Unit {
        MAP.get((address.wrapping_sub(0x4000_0000) >> 10) as usize).copied().unwrap_or(Unit::None)
    }

    /// False if the firmware forgot to enable the peripheral's clock; its registers are dead then.
    #[inline]
    fn clocked(&mut self, unit: Unit) -> bool {
        match unit.clock_bit() {
            Some((bus, bit)) if self.rcc.enr[bus] >> bit & 1 == 0 => {
                self.report_unit(unit, Kind::Program, " is used while its RCC clock is off, so nothing happens");
                false
            }
            _ => true,
        }
    }

    /// True if the firmware left the peripheral's reset bit set, which keeps its registers at their reset values.
    #[inline]
    fn held_in_reset(&mut self, unit: Unit) -> bool {
        let (bus, bit) = if unit == Unit::Adc { (4, 8) } else { unit.clock_bit().unwrap_or((0, 31)) };
        let held = self.rcc.rstr[bus] >> bit & 1 != 0;
        if held {
            self.report_unit(unit, Kind::Program, " is written while its RCC reset bit is still set, so nothing happens");
        }
        held
    }

    #[cold]
    fn report_unit(&mut self, unit: Unit, kind: Kind, what: &str) {
        let Some(block) = MAP.iter().position(|u| *u == unit) else { return };
        if self.reported[block / 32] >> (block % 32) & 1 == 0 {
            self.reported[block / 32] |= 1 << (block % 32);
            let name = unit.name();
            self.fabric.report(Severity::Warning, kind, &[&self.mcu_name, &name], || format!("{name}{what}"));
        }
    }

    /// The firmware uses a mode of a peripheral that has no model here.
    #[cold]
    pub(crate) fn report_feature(&mut self, unit: Unit, what: &str) {
        let (mcu, name) = (self.mcu_name.clone(), unit.name());
        self.fabric
            .report(Severity::Warning, Kind::Library, &[&mcu, &name, what], || format!("{name} of {mcu}: not simulated: {what}"));
    }

    #[cold]
    fn report_unmodelled(&mut self, address: u32) {
        let block = (address >> 10) as usize & 0xFF;
        if self.reported[block / 32] >> (block % 32) & 1 == 0 {
            self.reported[block / 32] |= 1 << (block % 32);
            let place = format!("0x{:08X}", address & !0x3FF);
            self.fabric.report(Severity::Info, Kind::Library, &[&self.mcu_name, &place], || {
                format!("the firmware uses the peripheral at {place}, which is not simulated")
            });
        }
    }

    /// One 32-bit register, at an aligned address.
    pub(crate) fn read_word(&mut self, mem: &mut Memory, address: u32) -> Result<u32, BusError> {
        let offset = address & 0x3FC;
        let unit = Self::unit_at(address);
        if !self.clocked(unit) {
            return Ok(0);
        }
        Ok(match unit {
            Unit::Gpio(n) => self.gpio.read(usize::from(n), offset),
            Unit::Tim(n) => self.timer_read(mem, usize::from(n), offset),
            Unit::Dma(n) => self.dma_read(mem, usize::from(n), offset),
            Unit::Spi(n) => self.spi_read(mem, usize::from(n), offset),
            Unit::Usart(n) => self.usart_read(usize::from(n), offset),
            Unit::I2c(n) => self.i2c_read(mem, usize::from(n), offset),
            Unit::Adc => self.adc_read(offset),
            Unit::Exti => self.exti_read(offset),
            Unit::Syscfg => self.syscfg_read(offset),
            Unit::Rcc => self.rcc_read(offset),
            Unit::Flash => self.flash_read(offset),
            Unit::Pwr => self.pwr_read(offset),
            Unit::Rtc => self.rtc_read(offset),
            Unit::Iwdg => self.iwdg.read(offset, self.clock.ns(self.now)),
            Unit::Wwdg => self.wwdg_read(offset),
            Unit::Crc => self.crc.read(offset),
            Unit::Backup => self.backup[(address >> 2 & 0x3FF) as usize],
            Unit::Unmodelled => {
                self.report_unmodelled(address);
                0
            }
            Unit::None => return self.read_elsewhere(address),
        })
    }

    pub(crate) fn write_word(&mut self, mem: &mut Memory, address: u32, value: u32) -> Result<(), BusError> {
        let offset = address & 0x3FC;
        let unit = Self::unit_at(address);
        if !self.clocked(unit) || self.held_in_reset(unit) {
            return Ok(());
        }
        match unit {
            Unit::Gpio(n) => self.gpio_write(mem, usize::from(n), offset, value),
            Unit::Tim(n) => self.timer_write(mem, usize::from(n), offset, value),
            Unit::Dma(n) => self.dma_write(mem, usize::from(n), offset, value),
            Unit::Spi(n) => self.spi_write(mem, usize::from(n), offset, value),
            Unit::Usart(n) => self.usart_write(mem, usize::from(n), offset, value),
            Unit::I2c(n) => self.i2c_write(mem, usize::from(n), offset, value),
            Unit::Adc => self.adc_write(offset, value),
            Unit::Exti => self.exti_write(offset, value),
            Unit::Syscfg => self.syscfg_write(mem, offset, value),
            Unit::Rcc => self.rcc_write(mem, offset, value),
            Unit::Flash => self.flash_write_register(mem, offset, value),
            Unit::Pwr => self.pwr_write(offset, value),
            Unit::Rtc => self.rtc_write(offset, value),
            Unit::Iwdg => {
                let now = self.ns();
                self.iwdg.write(offset, value, now);
                self.rcc.start_lsi(now); // the watchdog switches the LSI on by itself
            }
            Unit::Wwdg => self.wwdg_write(offset, value),
            Unit::Crc => self.crc.write(offset, value),
            Unit::Backup => {
                if self.rcc.pwr_cr >> 8 & 1 != 0 {
                    self.backup[(address >> 2 & 0x3FF) as usize] = value; // DBP opens it
                }
            }
            Unit::Unmodelled => self.report_unmodelled(address),
            Unit::None => return self.write_elsewhere(address, value),
        }
        Ok(())
    }

    /// AHB2 and beyond: USB OTG FS and the random number generator. DBGMCU belongs to the core's private range.
    fn read_elsewhere(&mut self, address: u32) -> Result<u32, BusError> {
        match address {
            0x5000_0000..=0x5003_FFFF => {
                if self.rcc.enr[1] >> 7 & 1 == 0 {
                    return Ok(0);
                }
                let value = self.otg.read(address - 0x5000_0000, self.ns());
                self.schedule_usb();
                Ok(value)
            }
            0x5006_0800..=0x5006_0BFF => {
                let clock_ok = self.rcc.usb_hz().is_some();
                Ok(if self.rcc.enr[1] >> 6 & 1 != 0 { self.rng.read(address & 0x3FC, clock_ok) } else { 0 })
            }
            0x4004_0000..=0x4007_FFFF | 0x5005_0000..=0x5005_03FF | 0xA000_0000..=0xA000_0FFF => {
                self.report_unmodelled(address); // USB OTG HS, DCMI, FSMC
                Ok(0)
            }
            _ => Err(BusError),
        }
    }

    fn write_elsewhere(&mut self, address: u32, value: u32) -> Result<(), BusError> {
        match address {
            0x5000_0000..=0x5003_FFFF => {
                if self.rcc.enr[1] >> 7 & 1 != 0 {
                    let now = self.ns();
                    self.otg.write(address - 0x5000_0000, value, now);
                    self.schedule_usb();
                }
                Ok(())
            }
            0x5006_0800..=0x5006_0BFF => {
                self.rng.write(address & 0x3FC, value);
                self.set_irq(80, false);
                Ok(())
            }
            0x4004_0000..=0x4007_FFFF | 0x5005_0000..=0x5005_03FF | 0xA000_0000..=0xA000_0FFF => {
                self.report_unmodelled(address);
                Ok(())
            }
            _ => Err(BusError),
        }
    }

    /// A write of any width to a peripheral.
    fn write_sized(&mut self, mem: &mut Memory, address: u32, width: Width, value: u32) -> Result<(), BusError> {
        let aligned = address & !3;
        let shift = (address & 3) * 8;
        let mask = match width {
            Width::Word => return self.write_word(mem, aligned, value),
            Width::Half => 0xFFFF,
            Width::Byte => 0xFF,
        };
        let value = value & mask;
        let word = match Self::unit_at(address) {
            // BSRR takes the halves it gets; the missing one does nothing
            Unit::Gpio(_) if address & 0x3FC == 0x18 => value << shift,
            Unit::Gpio(_) | Unit::Rcc | Unit::Flash | Unit::Dma(_) | Unit::Crc | Unit::Backup => {
                self.read_word(mem, aligned)? & !(mask << shift) | value << shift
            }
            Unit::None => value << shift,
            // the APB bridges repeat a narrow write across the word (RM0090 2.1.7)
            _ => value * if width == Width::Byte { 0x0101_0101 } else { 0x0001_0001 },
        };
        self.write_word(mem, aligned, word)
    }

    fn read_sized(&mut self, mem: &mut Memory, address: u32, width: Width) -> Result<u32, BusError> {
        let word = self.read_word(mem, address & !3)? >> ((address & 3) * 8);
        Ok(match width {
            Width::Word => word,
            Width::Half => word & 0xFFFF,
            Width::Byte => word & 0xFF,
        })
    }

    /// The firmware has given both USB pads to the USB core.
    pub(crate) fn usb_routed(&self) -> bool {
        self.gpio.pad(Signal::UsbDm).is_some() && self.gpio.pad(Signal::UsbDp).is_some()
    }
    /// The 48 MHz clock is as exact as full-speed USB needs it, 0.25 %.
    pub(crate) fn usb_clock_ok(&self) -> bool {
        self.rcc.usb_hz().is_some_and(|hz| hz.abs_diff(48_000_000) <= 120_000)
    }
}

/// Bit-band alias: which byte or word, and which bit of it.
const fn bit_band(address: u32, region: u32) -> (u32, u32) {
    let offset = address & 0x01FF_FFFF;
    (region + (offset >> 5), offset >> 2 & 7)
}

impl Bus for Soc {
    #[inline]
    fn read(&mut self, mem: &mut Memory, address: u32, width: Width, now: Cycles) -> Result<u32, BusError> {
        if address >> 25 == 0x2200_0000 >> 25 {
            // SRAM bits: Betaflight decodes ESC telemetry through this alias, so it comes first
            let (byte, bit) = bit_band(address, 0x2000_0000);
            return Ok(u32::from(mem.read_u8(byte)? >> bit & 1));
        }
        let now = now + self.skew;
        if now >= self.events.next() {
            self.run_events(mem, now);
        }
        self.now = self.now.max(now);
        if address >> 25 == 0x4200_0000 >> 25 {
            let (byte, bit) = bit_band(address, 0x4000_0000);
            return Ok(self.read_word(mem, byte & !3)? >> ((byte & 3) * 8 + bit) & 1);
        }
        self.read_sized(mem, address, width)
    }

    fn write(&mut self, mem: &mut Memory, address: u32, width: Width, value: u32, now: Cycles) -> Result<(), BusError> {
        if address >> 25 == 0x2200_0000 >> 25 {
            let (byte, bit) = bit_band(address, 0x2000_0000);
            let old = mem.read_u8(byte)?;
            return mem.write_u8(byte, old & !(1 << bit) | ((value & 1) as u8) << bit);
        }
        let now = now + self.skew;
        if now >= self.events.next() {
            self.run_events(mem, now);
        }
        self.now = self.now.max(now);
        if address >> 25 == 0x4200_0000 >> 25 {
            let (byte, bit) = bit_band(address, 0x4000_0000);
            let shift = (byte & 3) * 8 + bit;
            let old = self.read_word(mem, byte & !3)?;
            return self.write_word(mem, byte & !3, old & !(1 << shift) | (value & 1) << shift);
        }
        if (crate::machine::FLASH_BASE..crate::machine::FLASH_BASE + crate::machine::FLASH_SIZE).contains(&address) {
            self.flash_program(mem, address, width, value);
            return Ok(());
        }
        self.write_sized(mem, address, width, value)
    }

    #[inline]
    fn deadline(&self) -> Cycles {
        if self.is_stalled { 0 } else { self.events.next().saturating_sub(self.skew) }
    }
    #[inline]
    fn is_stalled(&self) -> bool {
        self.is_stalled
    }

    fn tick(&mut self, mem: &mut Memory, now: Cycles) {
        self.run_events(mem, now + self.skew);
    }

    #[inline]
    fn irq_lines(&self) -> [u32; 4] {
        self.irq
    }
}
