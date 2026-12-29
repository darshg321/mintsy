//! `Soc`: every peripheral of the chip, the bus that decodes their addresses, and the board they drive.
//!
//! The peripherals are plain structs in their own modules. Work that crosses them (a DMA stream feeding an SPI
//! that talks to a chip on the board) is written as `impl Soc` blocks next to the peripheral it belongs to.
use crate::adc::Adcs;
use crate::chip::{Block, Chip, Family, Gate, I2CS, SPIS, TIMS, USARTS, Unit, Vector, line};
use crate::clock::Clock;
use crate::dma::Dma;
use crate::events::{Events, NEVER, slot};
use crate::exti::Exti;
use crate::flash::Flash;
use crate::flash_pages::Pages;
use crate::gpio::Gpio;
use crate::i2c::I2c;
use crate::misc::{Crc, Rng};
use crate::pads_f1::Afio;
use crate::rcc::{Rcc, ResetCause};
use crate::rtc::Rtc;
use crate::rtc_f1::Counter;
use crate::signal::Signal;
use crate::spi::Spi;
use crate::timer::Timer;
use crate::usart::Usart;
use crate::usb_device::UsbDevice;
use crate::watchdog::{Iwdg, Wwdg};
use board::{Ahead, Fabric, Kind, Ns, PartId, PinEvent, PinId, Severity};
use cortexm::{Bus, BusError, Cycles, Memory, Width};
use otg::Otg;

/// The reset bit of all three ADCs, APB2RSTR bit 8.
const ADC_RESET: Gate = Gate { register: 4, bit: 8 };

pub struct Soc {
    /// The board, for as long as the chip runs. An empty one otherwise.
    pub(crate) fabric: Box<Fabric>,
    pub(crate) part: PartId,
    pub(crate) chip: Chip,
    /// Reference of the microcontroller on the board, for findings.
    pub(crate) mcu_name: String,
    /// Cycle of the access or event being handled.
    pub(crate) now: Cycles,
    /// Cycles during which the chip ran but the core did not: it was held in reset, or stalled by the flash. The
    /// core's cycle counter lags behind `now` by this much.
    pub(crate) skew: Cycles,
    /// `skew` has just grown under a running core. It has to stop there: what it was allowed to run counted without that.
    pub(crate) is_stalled: bool,
    /// Nothing has happened by itself since the core began a round of a loop, see `Bus::came_round`.
    pub(crate) is_quiet: bool,
    pub(crate) clock: Clock,
    pub(crate) events: Events,
    pub(crate) irq: [u32; cortexm::IRQ_WORDS],
    /// Which of the lines that share an interrupt with others want it.
    pending: [u64; line::COUNT.div_ceil(64)],
    pub(crate) gpio: Gpio,
    pub(crate) exti: Exti,
    pub(crate) rcc: Rcc,
    pub(crate) flash: Flash,
    /// What the F1 has in place of `flash`, `rtc` and SYSCFG.
    pub(crate) pages: Pages,
    pub(crate) counter: Counter,
    pub(crate) afio: Afio,
    pub(crate) dma: Dma,
    pub(crate) spi: [Spi; SPIS],
    pub(crate) i2c: [I2c; I2CS],
    pub(crate) usart: [Usart; USARTS],
    pub(crate) tim: [Timer; TIMS],
    pub(crate) adc: Adcs,
    /// The pin that full scale of the converters is measured against.
    pub(crate) reference: Option<PinId>,
    pub(crate) rtc: Rtc,
    backup: Vec<u32>,
    pub(crate) iwdg: Iwdg,
    pub(crate) wwdg: Wwdg,
    pub(crate) crc: Crc,
    pub(crate) rng: Rng,
    pub(crate) otg: Otg,
    /// The other USB controller, in the chips that have it: `Chip::has_usb_device`.
    pub(crate) usb_device: UsbDevice,
    /// Units already reported as not simulated or used without their clock.
    reported: Vec<Unit>,
    /// Board event time the `BOARD` slot was computed from.
    board_event: Option<Ns>,
    heard: Vec<PinEvent>,
    ahead: Ahead,
    /// Something happened at a pin that is no GPIO: a supply, the reset or the boot pin.
    pub(crate) disturbed: bool,
}

impl Soc {
    pub(crate) fn new(fabric: &Fabric, part: PartId, chip: Chip) -> Self {
        let crystal = |name: &str| fabric.pin_of(part, name).and_then(|pin| fabric.crystal_hz(pin));
        // the oscillator pads go by the name of their port, which is another one from family to family
        let hse = ["PH0", "PF0", "OSC_IN", "PD0"].into_iter().find_map(crystal);
        let rcc = Rcc::new(chip.family, hse, crystal("PC14"));
        let gpio = Gpio::new(|name| fabric.pin_of(part, name), |pin| fabric.meets_processor(pin));
        Self {
            mcu_name: fabric.part_name(part).to_owned(),
            fabric: Box::default(),
            part,
            now: 0,
            skew: 0,
            is_stalled: false,
            is_quiet: false,
            clock: Clock::new(chip.family.hsi_hz()),
            events: Events::new(),
            irq: [0; _],
            pending: [0; _],
            gpio,
            exti: Exti::default(),
            rcc,
            flash: Flash::new(),
            pages: Pages::new(),
            counter: Counter::new(),
            afio: Afio::default(),
            dma: Dma::new(),
            spi: std::array::from_fn(|_| Spi::new()),
            i2c: std::array::from_fn(|_| I2c::new()),
            usart: std::array::from_fn(|_| Usart::new()),
            tim: std::array::from_fn(|t| Timer::new(chip.shapes[t])),
            adc: Adcs::new(chip.family),
            reference: fabric.pin_of(part, "VREF+").or_else(|| fabric.pin_of(part, "VDDA")),
            rtc: Rtc::new(),
            backup: vec![0; 1024],
            iwdg: Iwdg::new(chip.family.lsi_hz()),
            wwdg: Wwdg::new(),
            crc: Crc::new(),
            rng: Rng::new(),
            otg: Otg::new(&otg::STM32F405),
            usb_device: UsbDevice::new(),
            reported: Vec::new(),
            chip,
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
        self.irq = [0; _];
        self.pending = [0; _];
        for n in 0..SPIS as u8 {
            self.reset_unit(mem, Unit::Spi(n));
        }
        for n in 0..I2CS as u8 {
            self.reset_unit(mem, Unit::I2c(n));
        }
        for n in 0..USARTS as u8 {
            self.reset_unit(mem, Unit::Usart(n));
        }
        for n in 0..TIMS as u8 {
            self.reset_unit(mem, Unit::Tim(n));
        }
        for unit in [Unit::Dma(0), Unit::Dma(1), Unit::Adc, Unit::Exti, Unit::Syscfg, Unit::Wwdg, Unit::Crc] {
            self.reset_unit(mem, unit);
        }
        self.rng = Rng::new();
        self.iwdg = Iwdg::new(self.chip.family.lsi_hz());
        self.otg.reset();
        self.usb_device.reset();
        self.flash_reset();
        self.pages = Pages::new();
        self.afio = Afio::default();
        self.rcc_reset(cause);
        if cause == ResetCause::PowerOn {
            self.rtc_backup_reset();
            self.counter = Counter::new();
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
            Unit::Afio => (0..=0x1C).step_by(4).for_each(|offset| self.afio_write(mem, offset, 0)),
            Unit::Wwdg => {
                self.wwdg = Wwdg::new();
                self.events.set(slot::WWDG, NEVER);
                self.set_irq(line::WWDG, false);
            }
            Unit::Crc => self.crc = Crc::new(),
            Unit::UsbDevice => {
                self.usb_device.reset();
                self.schedule_usb();
            }
            Unit::Otg => {
                self.otg.reset();
                self.schedule_usb();
            }
            _ => {}
        }
    }

    /// Board time of the access or event being handled.
    #[inline]
    pub(crate) fn ns(&self) -> Ns {
        self.clock.ns(self.now)
    }

    #[inline]
    pub(crate) fn set_irq(&mut self, line: usize, on: bool) {
        let vector = self.chip.vector(line);
        if !vector.exists() {
            return;
        }
        let on = if vector.group == 0xFF { on } else { self.share_irq(line, vector, on) };
        let (word, bit) = (usize::from(vector.number >> 5), 1 << (vector.number & 31));
        if on { self.irq[word] |= bit } else { self.irq[word] &= !bit }
    }

    /// Whether anyone wants an interrupt that several lines raise.
    fn share_irq(&mut self, line: usize, vector: Vector, on: bool) -> bool {
        let bit = 1 << (line % 64);
        let word = &mut self.pending[line / 64];
        *word = if on { *word | bit } else { *word & !bit };
        self.chip.group(vector).is_some_and(|group| group.iter().zip(&self.pending).any(|(mask, pending)| mask & pending != 0))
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
        self.is_quiet = false;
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
        if self.chip.has_usb_device {
            self.usb_device_schedule();
            return;
        }
        let at = self.otg.next_event().map_or(NEVER, |ns| self.clock.cycles_at(ns));
        self.events.set(slot::USB, at);
        let irq = self.otg.irq();
        self.set_irq(line::USB, irq);
    }

    /// Handle everything due up to `now`, in order.
    pub(crate) fn run_events(&mut self, mem: &mut Memory, now: Cycles) {
        while let Some((index, at)) = self.events.take_due(now) {
            self.now = self.now.max(at);
            self.is_quiet = false;
            match index {
                slot::BOARD => {
                    self.board_event = None;
                    self.fabric.advance_to(self.clock.ns(self.now));
                    self.pump(mem);
                }
                slot::USB => {
                    if self.chip.has_usb_device {
                        self.usb_device_event();
                    } else {
                        self.otg.tick(self.clock.ns(self.now));
                    }
                    self.schedule_usb();
                }
                slot::RCC => self.rcc_update(),
                slot::FLASH => self.flash_event(),
                slot::RTC if self.chip.family == Family::F1 => self.counter_update(),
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

    /// False if the firmware forgot to enable the peripheral's clock; its registers are dead then.
    #[inline]
    fn clocked(&mut self, block: Block) -> bool {
        if self.rcc.is_open(block.gate) {
            return true;
        }
        // ST's Arduino core tells the USB controller to let go of the cable before it switches it on, which is harmless
        if block.unit != Unit::Otg {
            self.report_unit(block.unit, Kind::Program, " is used while its RCC clock is off, so nothing happens");
        }
        false
    }

    /// True if the firmware left the peripheral's reset bit set, which keeps its registers at their reset values.
    #[inline]
    fn held_in_reset(&mut self, block: Block) -> bool {
        let gate = if block.unit == Unit::Adc { ADC_RESET } else { block.gate };
        let held = self.rcc.is_reset(gate);
        if held {
            self.report_unit(block.unit, Kind::Program, " is written while its RCC reset bit is still set, so nothing happens");
        }
        held
    }

    #[cold]
    fn report_unit(&mut self, unit: Unit, kind: Kind, what: &str) {
        if !self.reported.contains(&unit) {
            self.reported.push(unit);
            let name = self.chip.name(unit).to_owned();
            self.fabric.report(Severity::Warning, kind, &[&self.mcu_name, &name], || format!("{name}{what}"));
        }
    }

    /// The firmware uses a mode of a peripheral that has no model here.
    #[cold]
    pub(crate) fn report_feature(&mut self, unit: Unit, what: &str) {
        let (mcu, name) = (self.mcu_name.clone(), self.chip.name(unit).to_owned());
        self.fabric
            .report(Severity::Info, Kind::Library, &[&mcu, &name, what], || format!("{name} of {mcu}: not simulated: {what}"));
    }

    #[cold]
    fn report_unmodelled(&mut self, unit: Unit) {
        if !self.reported.contains(&unit) {
            self.reported.push(unit);
            let name = self.chip.name(unit);
            self.fabric.report(Severity::Info, Kind::Library, &[&self.mcu_name, name], || {
                format!("the firmware uses {name} of {}, which is not simulated", self.mcu_name)
            });
        }
    }

    /// One 32-bit register, at an aligned address.
    pub(crate) fn read_word(&mut self, mem: &mut Memory, address: u32) -> Result<u32, BusError> {
        let offset = address & 0x3FC;
        let block = self.chip.block(address);
        if !self.clocked(block) {
            return Ok(0);
        }
        Ok(match block.unit {
            Unit::Gpio(n) if self.chip.family == Family::F1 => self.pads_read(usize::from(n), offset),
            Unit::Gpio(n) => self.gpio.read(usize::from(n), offset),
            Unit::Tim(n) => self.timer_read(mem, usize::from(n), offset),
            Unit::Dma(n) if self.chip.family == Family::F1 => self.channels_read(mem, usize::from(n), offset),
            Unit::Dma(n) => self.dma_read(mem, usize::from(n), offset),
            Unit::Spi(n) => self.spi_read(mem, usize::from(n), offset),
            Unit::Usart(n) => self.usart_read(usize::from(n), offset),
            Unit::I2c(n) => self.i2c_read(mem, usize::from(n), offset),
            Unit::Adc if self.chip.family == Family::F1 => self.older_adc_read(address),
            Unit::Adc => self.adc_read(offset),
            Unit::Exti => self.exti_read(offset),
            Unit::Syscfg => self.syscfg_read(offset),
            Unit::Rcc => self.rcc_read(offset),
            Unit::Flash if self.chip.family == Family::F1 => self.pages_read(offset),
            Unit::Flash => self.flash_read(offset),
            Unit::Afio => self.afio_read(offset),
            Unit::Bkp => self.backup[(offset / 4) as usize],
            Unit::UsbDevice => self.usb_device_read(offset),
            Unit::UsbMemory => self.usb_device.memory_read(address),
            Unit::Pwr => self.pwr_read(offset),
            Unit::Rtc if self.chip.family == Family::F1 => self.counter_read(offset),
            Unit::Rtc => self.rtc_read(offset),
            Unit::Iwdg => self.iwdg.read(offset, self.clock.ns(self.now)),
            Unit::Wwdg => self.wwdg_read(offset),
            Unit::Crc => self.crc.read(offset),
            Unit::Backup => self.backup[(address >> 2 & 0x3FF) as usize],
            Unit::Otg => {
                let value = self.otg.read(address & 0x3_FFFC, self.ns());
                self.schedule_usb();
                value
            }
            Unit::Rng => self.rng.read(offset, self.rcc.usb_hz().is_some()),
            Unit::Unmodelled(_) => {
                self.report_unmodelled(block.unit);
                0
            }
            Unit::None => return Err(BusError),
        })
    }

    pub(crate) fn write_word(&mut self, mem: &mut Memory, address: u32, value: u32) -> Result<(), BusError> {
        let offset = address & 0x3FC;
        let block = self.chip.block(address);
        if !self.clocked(block) || self.held_in_reset(block) {
            return Ok(());
        }
        match block.unit {
            Unit::Gpio(n) if self.chip.family == Family::F1 => self.pads_write(mem, usize::from(n), offset, value),
            Unit::Gpio(n) => self.gpio_write(mem, usize::from(n), offset, value),
            Unit::Tim(n) => self.timer_write(mem, usize::from(n), offset, value),
            Unit::Dma(n) if self.chip.family == Family::F1 => self.channels_write(mem, usize::from(n), offset, value),
            Unit::Dma(n) => self.dma_write(mem, usize::from(n), offset, value),
            Unit::Spi(n) => self.spi_write(mem, usize::from(n), offset, value),
            Unit::Usart(n) => self.usart_write(mem, usize::from(n), offset, value),
            Unit::I2c(n) => self.i2c_write(mem, usize::from(n), offset, value),
            Unit::Adc if self.chip.family == Family::F1 => self.older_adc_write(address, value),
            Unit::Adc => self.adc_write(offset, value),
            Unit::Exti => self.exti_write(offset, value),
            Unit::Syscfg => self.syscfg_write(mem, offset, value),
            Unit::Rcc => self.rcc_write(mem, offset, value),
            Unit::Flash if self.chip.family == Family::F1 => self.pages_write(mem, offset, value),
            Unit::Flash => self.flash_write_register(mem, offset, value),
            Unit::Afio => self.afio_write(mem, offset, value),
            Unit::Bkp => {
                if self.rcc.pwr_cr >> 8 & 1 != 0 {
                    self.backup[(offset / 4) as usize] = value & 0xFFFF;
                }
            }
            Unit::UsbDevice => self.usb_device_write(offset, value),
            Unit::UsbMemory => self.usb_device.memory_write(address, value),
            Unit::Pwr => self.pwr_write(offset, value),
            Unit::Rtc if self.chip.family == Family::F1 => self.counter_write(offset, value),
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
            Unit::Otg => {
                let now = self.ns();
                self.otg.write(address & 0x3_FFFC, value, now);
                self.schedule_usb();
            }
            Unit::Rng => {
                self.rng.write(offset, value);
                self.set_irq(line::RNG, false);
            }
            Unit::Unmodelled(_) => self.report_unmodelled(block.unit),
            Unit::None => return Err(BusError),
        }
        Ok(())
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
        let word = match self.chip.block(address).unit {
            // BSRR takes the halves it gets; the missing one does nothing
            Unit::Gpio(_) if address & 0x3FC == if self.chip.family == Family::F1 { 0x10 } else { 0x18 } => value << shift,
            Unit::Gpio(_) | Unit::Rcc | Unit::Flash | Unit::Dma(_) | Unit::Crc | Unit::Backup | Unit::Rng => {
                self.read_word(mem, aligned)? & !(mask << shift) | value << shift
            }
            Unit::None | Unit::Otg => value << shift,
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
        if address.wrapping_sub(self.chip.flash_at) < self.chip.flash_bytes {
            if self.chip.family == Family::F1 {
                self.pages_program(mem, address, width, value);
            } else {
                self.flash_program(mem, address, width, value);
            }
            return Ok(());
        }
        if self.chip.family == Family::F1 && address & !15 == self.chip.system.option {
            self.pages_program(mem, address, width, value);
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
    /// What only an event or the program changes. All others bring something up to the moment of the read, or do something.
    fn steady(&self, address: u32, _now: Cycles) -> Cycles {
        let offset = address & 0x3FC;
        match self.chip.block(address).unit {
            Unit::Gpio(_) | Unit::Afio | Unit::Exti | Unit::Syscfg => NEVER,
            Unit::Usart(n) if offset != 0x04 => self.usart_steady(usize::from(n)),
            Unit::Spi(n) if offset != 0x0C => self.spi_steady(usize::from(n)),
            _ => 0,
        }
    }
    fn begin_round(&mut self, _now: Cycles) {
        self.is_quiet = true;
    }
    fn came_round(&mut self, stored: bool, _now: Cycles) -> Cycles {
        if stored || !self.is_quiet { 0 } else { NEVER }
    }

    fn tick(&mut self, mem: &mut Memory, now: Cycles) {
        self.run_events(mem, now + self.skew);
    }

    #[inline]
    fn irq_lines(&self) -> [u32; cortexm::IRQ_WORDS] {
        self.irq
    }
}
