//! Clock sources and the prescaler, sleep, the watchdog, MCUCR (chapters "System Clock and Clock Options", "Power Management and Sleep Modes"
//! and "System Control and Reset").
use crate::chip::Chip;
use crate::events::slot;
use crate::soc::Soc;
use avr::Cycles;
use board::Ns;

/// The oscillator of the watchdog, nominal.
pub(crate) const WATCHDOG_HZ: u64 = 128_000;
const RC_HZ: u64 = 8_000_000;
/// "Within four clock cycles": what a timed sequence allows.
const SEQUENCE: Cycles = 4;
/// The two delays that SUT can add to a reset.
const SHORT: Ns = 4_100_000;
const LONG: Ns = 65_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClockSource {
    /// Something drives XTAL1.
    External,
    Crystal,
    /// The calibrated RC oscillator or another one inside, with its frequency.
    Internal(u64),
    /// Values of CKSEL that are reserved.
    Reserved,
}

/// CKSEL and SUT (tables "Device Clocking Options Select" and "Start-up Times").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Clocking {
    pub source: ClockSource,
    /// Cycles until the oscillator counts as stable, after a reset and after power-down.
    pub cycles: Cycles,
    /// Additional delay after a reset.
    pub delay: Ns,
}

impl Clocking {
    pub fn new(chip: &Chip, low: u8) -> Self {
        let (cksel, sut) = (low & 15, low >> 4 & 3);
        let tiny = chip.name.starts_with("ATtiny");
        let [u2, u4] = ["U2", "U4"].map(|end| chip.name.ends_with(end));
        let source = match cksel {
            0 => ClockSource::External,
            1 if tiny => ClockSource::Internal(16_000_000), // the PLL
            2 => ClockSource::Internal(RC_HZ),
            3 if tiny => ClockSource::Internal(6_400_000),
            3 if !u2 && !u4 => ClockSource::Internal(WATCHDOG_HZ),
            4 if tiny => ClockSource::Internal(WATCHDOG_HZ),
            4 | 5 if !tiny && !u2 => ClockSource::Crystal,
            6 if tiny => ClockSource::Crystal,
            6 | 7 if !tiny && !u4 => ClockSource::Crystal,
            8.. => ClockSource::Crystal,
            _ => ClockSource::Reserved,
        };
        let slow = matches!(cksel, 4..=6) && matches!(source, ClockSource::Crystal) && (cksel != 6 || tiny);
        let (cycles, delay) = match source {
            // crystals of 32 kHz: 1K or 32K cycles
            ClockSource::Crystal if slow => {
                (if cksel & 1 != 0 { 32_768 } else { 1024 }, [0, SHORT, LONG, LONG][usize::from(sut)])
            }
            ClockSource::Crystal => match (cksel & 1, sut) {
                (0, 0) => (258, SHORT),
                (0, 1) => (258, LONG),
                (0, 2) => (1024, 0),
                (0, _) => (1024, SHORT),
                (_, 0) => (1024, LONG),
                (_, 1) => (16_384, 0),
                (_, 2) => (16_384, SHORT),
                _ => (16_384, LONG),
            },
            _ => (6, [0, SHORT, LONG, LONG][usize::from(sut)]),
        };
        Self { source, cycles, delay }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sleep {
    Awake,
    Idle,
    /// ADC noise reduction.
    Quiet,
    /// Power-down, and power-save, where only Timer/Counter 2 with its crystal goes on.
    Down,
    /// The oscillator stays on.
    Standby,
}

#[derive(Debug)]
pub(crate) struct Power {
    enable: Option<(u16, u8)>,
    mode: Option<(u16, u8)>,
    pub sleep: Sleep,
    since: Cycles,
    pub clocking: Clocking,
    /// Frequency before the prescaler.
    pub oscillator: u64,
    prescaler: u16,
    /// End of the time in which CLKPR, WDTCSR and IVSEL may be written.
    prescaler_open: Cycles,
    watchdog_open: Cycles,
    vector_open: Cycles,
    watchdog: u16,
    status: (u16, u8),
    /// WDTON.
    pub always_on: bool,
    restarted: Ns,
    /// The watchdog resets the chip.
    pub bitten: bool,
    pub boot_start: u32,
}

impl Power {
    pub fn new(chip: &Chip) -> Self {
        Self {
            enable: chip.field(&["SMCR", "MCUCR"], "SE"),
            mode: chip.field(&["SMCR", "MCUCR"], "SM"),
            sleep: Sleep::Awake,
            since: 0,
            clocking: Clocking { source: ClockSource::Internal(RC_HZ), cycles: 6, delay: 0 },
            oscillator: RC_HZ,
            prescaler: chip.address("CLKPR"),
            prescaler_open: 0,
            watchdog_open: 0,
            vector_open: 0,
            watchdog: chip.address("WDTCSR").max(chip.address("WDTCR")),
            status: chip.field(&["MCUSR"], "WDRF").unwrap_or((0, 0)),
            always_on: false,
            restarted: 0,
            bitten: false,
            boot_start: 0,
        }
    }
}

const WDIF: u8 = 0x80;
const WDIE: u8 = 0x40;
const WDCE: u8 = 0x10;
const WDE: u8 = 0x08;

impl Soc {
    // ---- sleep -------------------------------------------------------------------------------------------
    pub fn fall_asleep(&mut self) -> bool {
        if self.power.enable.is_none_or(|(address, mask)| self.reg(address) & mask == 0) {
            return false;
        }
        let mode = self.power.mode.map_or(0, |(address, mask)| (self.reg(address) & mask) >> mask.trailing_zeros());
        self.power.sleep = match mode {
            0 => Sleep::Idle,
            1 => Sleep::Quiet,
            6 | 7 => Sleep::Standby,
            _ => Sleep::Down,
        };
        self.power.since = self.now;
        if self.power.sleep != Sleep::Idle {
            self.timers_freeze(true);
            self.events.pause(slot::SPI..slot::ADC);
            self.events.pause(slot::USART..slot::TIMER);
            if self.power.sleep == Sleep::Quiet {
                self.adc_quiet();
            } else {
                self.events.pause(slot::ADC..slot::USART);
            }
        }
        true
    }
    /// Cycles until the clock runs again.
    pub fn wake_up(&mut self) -> Cycles {
        let asleep = std::mem::replace(&mut self.power.sleep, Sleep::Awake);
        if asleep != Sleep::Idle && asleep != Sleep::Awake {
            let slept = self.now - self.power.since;
            self.timers_freeze(false);
            self.events.resume(slot::SPI..slot::TIMER, slept);
        }
        match asleep {
            Sleep::Down => self.power.clocking.cycles,
            Sleep::Standby => 6,
            _ => 0,
        }
    }
    pub fn io_clock_is_off(&self) -> bool {
        !matches!(self.power.sleep, Sleep::Awake | Sleep::Idle)
    }

    // ---- clock -------------------------------------------------------------------------------------------
    /// CLKPCE alone opens the register for four cycles, a write without it closes it again.
    pub fn prescaler_write(&mut self, address: u16, value: u8) {
        if value == 0x80 {
            self.power.prescaler_open = self.now + SEQUENCE;
        } else if value & 0x80 == 0 && self.now <= self.power.prescaler_open {
            self.set_reg(address, value & 15);
            self.power.prescaler_open = 0;
            self.set_clock(self.cpu_hz());
        }
    }
    /// What the oscillator and CLKPR give.
    pub fn cpu_hz(&self) -> u64 {
        self.power.oscillator >> self.reg(self.power.prescaler).min(8)
    }
    pub fn preset_prescaler(&mut self, value: u8) {
        self.set_reg(self.power.prescaler, value);
    }
    pub fn oscillator_write(&mut self, address: u16, value: u8) {
        if value != self.reg(address) && matches!(self.power.clocking.source, ClockSource::Internal(_)) {
            self.unmodelled("the calibration register of the RC oscillator");
        }
        self.set_reg(address, value);
    }
    pub fn power_write(&mut self, address: u16, value: u8) {
        self.set_reg(address, value);
    }

    // ---- PLL ---------------------------------------------------------------------------------------------
    /// PLLCSR and PLLFRQ. The PLL counts as locked at once; a real one needs up to 100 us.
    pub fn pll_write(&mut self, address: u16, value: u8) {
        const PLOCK: u8 = 1;
        const PLLE: u8 = 2;
        let is_control = self.chip.address("PLLCSR") == address;
        self.set_reg(address, if is_control { value & !PLOCK | u8::from(value & PLLE != 0) * PLOCK } else { value });
        self.timers_reclock_pll();
    }
    /// What the PLL gives in hertz. The ATtiny multiplies its RC oscillator by eight; the ATmega32U4 makes a multiple of 8 MHz of the crystal,
    /// divided by two with PINDIV (tables "PLL Input" and "PDIV", Atmel-7766 section 6.11).
    pub fn pll_hz(&self) -> Option<u32> {
        let control = self.reg(self.chip.address("PLLCSR"));
        if control & 2 == 0 {
            return None;
        }
        // the ATmega16U2 makes 48 MHz of 8 or 16 MHz and nothing else
        if let Some((_, halved)) = self.chip.field(&["PLLCSR"], "PLLP") {
            let input = self.power.oscillator / if control & halved & 4 != 0 { 2 } else { 1 };
            return Some(input as u32 * 6);
        }
        if self.chip.address("PLLFRQ") == 0 {
            return Some(64_000_000);
        }
        let input = self.power.oscillator / if control & 0x10 != 0 { 2 } else { 1 };
        let megahertz = match self.reg(self.chip.address("PLLFRQ")) & 15 {
            n @ 3..=5 => 40 + u64::from(n - 3) * 8,
            n @ 7..=10 => 72 + u64::from(n - 7) * 8,
            _ => return None,
        };
        Some((input * megahertz / 8) as u32)
    }
    /// The clock that Timer/Counter 1 of the ATtiny or 4 of the ATmega32U4 gets from the PLL (PCKE, PLLTM).
    pub fn pll_for_timers(&self) -> Option<u32> {
        let frequency = self.chip.address("PLLFRQ");
        if frequency == 0 {
            return self.pll_hz().filter(|_| self.reg(self.chip.address("PLLCSR")) & 4 != 0);
        }
        // divided by 1, 1.5 or 2
        match self.reg(frequency) >> 4 & 3 {
            0 => None,
            1 => self.pll_hz(),
            2 => self.pll_hz().map(|hz| hz / 3 * 2),
            _ => self.pll_hz().map(|hz| hz / 2),
        }
    }

    // ---- MCUCR -------------------------------------------------------------------------------------------
    pub fn mcucr_write(&mut self, address: u16, value: u8) {
        const IVCE: u8 = 1;
        const IVSEL: u8 = 2;
        let (old, has_vectors) = (self.reg(address), !self.chip.boot.is_empty());
        if !has_vectors {
            self.set_reg(address, value);
            self.ports_enable();
        } else if value & IVCE != 0 {
            self.power.vector_open = self.now + SEQUENCE;
            self.set_reg(address, value & !(IVCE | IVSEL) | old & IVSEL);
        } else if self.now <= self.power.vector_open {
            self.set_reg(address, value);
            self.vectors = if value & IVSEL != 0 { self.power.boot_start } else { 0 };
        } else {
            self.set_reg(address, value & !IVSEL | old & IVSEL);
        }
        self.ports_apply(); // PUD
    }

    // ---- watchdog ----------------------------------------------------------------------------------------
    fn watchdog_period(&self) -> Ns {
        let value = self.reg(self.power.watchdog);
        let select = value & 7 | value >> 2 & 8;
        (2048_u64 << select.min(9)) * 1_000_000_000 / WATCHDOG_HZ
    }
    pub fn watchdog_schedule(&mut self) {
        let on = self.reg(self.power.watchdog) & (WDE | WDIE) != 0;
        let at = if on { self.clock.cycles_at(self.power.restarted + self.watchdog_period()) } else { crate::events::NEVER };
        self.events.set(slot::WATCHDOG, at);
    }
    pub fn watchdog_restart(&mut self) {
        self.power.restarted = self.ns();
        self.watchdog_schedule();
    }
    /// After a reset: off, unless WDRF or the fuse keep it on.
    pub fn watchdog_reset(&mut self) {
        let forced = self.power.always_on || self.reg(self.power.status.0) & self.power.status.1 != 0;
        self.set_reg(self.power.watchdog, if forced { WDE } else { 0 });
        self.watchdog_restart();
    }
    pub fn watchdog_write(&mut self, address: u16, value: u8) {
        let old = self.reg(address);
        let flag = if value & WDIF != 0 { 0 } else { old & WDIF };
        if value & (WDCE | WDE) == WDCE | WDE {
            self.power.watchdog_open = self.now + SEQUENCE;
        }
        let open = self.now <= self.power.watchdog_open && value & WDCE == 0;
        // without the timed sequence the prescaler stays, and WDE can be set but not cleared
        let mut new = if open { value & !(WDCE | WDIF) } else { value & (WDIE | WDE) | old & (WDE | 0x27) };
        if self.reg(self.power.status.0) & self.power.status.1 != 0 {
            new |= WDE;
        }
        if self.power.always_on {
            new = new & !WDIE | WDE;
        }
        self.set_reg(address, new | flag);
        self.relist(address);
        if old & (WDE | WDIE) == 0 {
            self.power.restarted = self.ns();
        }
        self.watchdog_schedule();
    }
    pub fn watchdog_event(&mut self) {
        let address = self.power.watchdog;
        let value = self.reg(address);
        self.power.restarted = self.ns();
        if value & WDIE != 0 && value & WDIF == 0 {
            let source = self.chip.interrupt(&["WDT"]);
            self.raise(self.source(source));
        } else if value & WDE != 0 {
            (self.power.bitten, self.stop) = (true, true);
            return;
        }
        self.watchdog_schedule();
    }
    /// The interrupt of the watchdog runs: with WDE set the next time-out resets.
    pub fn watchdog_taken(&mut self) {
        let value = self.reg(self.power.watchdog);
        if value & WDE != 0 {
            self.set_reg(self.power.watchdog, value & !WDIE);
            self.relist(self.power.watchdog);
        }
    }
}
