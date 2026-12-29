//! `Soc`: every peripheral of the ESP32-S3, the address map that finds them, and the board they drive.
//!
//! # Who looks after which file
//!
//! | Agent | Files |
//! |---|---|
//! | espsoc | `lib` `soc` `unit` `bus` `chip` `firmware` `console` `system` `clock` `counter` `events` `interrupt` `memory` `cache` `flash` `nor` `psram` `rtc` `sleep` `reset` `efuse` `systimer` `timer_group` `crypto/*` `plain` (permission control and other registers without effect) `bench` |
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
use crate::bus::Timeline;
use crate::cache::Cache;
use crate::chips::Chip;
use crate::clock::{Clocks, TICK_HZ, Ticks, ns, ticks_at};
use crate::console::Console;
use crate::crypto::{Aes, Rsa, Sha};
use crate::efuse::{Efuse, Identity};
use crate::events::{Events, NEVER, slot};
use crate::flash::{FlashSpi, Memories, Rounds};
use crate::gdma::Gdma;
use crate::gpio::Gpio;
use crate::i2c::I2c;
use crate::i2s::I2s;
use crate::interrupt::Matrix;
use crate::lcd_cam::LcdCam;
use crate::ledc::Ledc;
use crate::mcpwm::Mcpwm;
use crate::memory::{Blocks, BusError, Memory};
use crate::pcnt::Pcnt;
use crate::plain::{Random, Regi2c};
use crate::radio::Radio;
use crate::reset::{Request, ResetCause, ResetDepth};
use crate::rmt::Rmt;
use crate::rtc::Rtc;
use crate::sleep::Sleep;
use crate::spi::Spi;
use crate::supply::Meter;
use crate::system::System;
use crate::systimer::Systimer;
use crate::timer_group::TimerGroup;
use crate::uart::Uart;
pub(crate) use crate::unit::Unit;
use crate::unit::{BLOCKS, PERIPHERALS};
use crate::usb_otg::UsbOtg;
use crate::usb_serial_jtag::UsbSerialJtag;
use board::{Ahead, Fabric, Kind, Ns, PartId, PinEvent, PinId, Severity, Story};

/// So many lost accesses to a block that is switched off are a mistake worth telling. Drivers of ESP-IDF themselves write to a
/// register or two too early or too late.
const IGNORED: u8 = 20;

/// Registers without a model that are read again and again, one or two in turn.
#[derive(Debug, Clone, Copy)]
struct Poll {
    addresses: [u32; 2],
    since: Ticks,
    reads: u32,
    /// The register that this has been said about.
    told: Option<u32>,
}

/// So many reads in a row over so long a time are a loop that waits for something. Drivers that do give up are quicker.
const POLL_READS: u32 = 1000;
const POLL_TIME: Ticks = TICK_HZ / 10;

pub(crate) struct Soc {
    pub chip: &'static Chip,
    /// The board while the chip runs, an empty one otherwise (see `Processor::run_until`).
    pub fabric: Box<Fabric>,
    pub part: PartId,
    /// Reference of the chip on the board, for findings.
    pub name: String,
    pub blocks: Blocks,
    /// Tick of the access or event being handled.
    pub now: Ticks,
    /// The core that makes the access being handled.
    pub core: usize,
    pub clocks: Clocks,
    pub timeline: Timeline,
    /// The next event, as a tick and as the cycle at which the cores have to look after it.
    pub deadline: (Ticks, corekit::Cycles),
    /// The core that does not run now sleeps, so it should learn of its interrupts soon.
    pub other_sleeps: bool,
    pub console: Console,
    pub events: Events,
    pub matrix: Matrix,
    pub system: System,
    pub systimer: Systimer,
    pub timer_group: [TimerGroup; 2],
    pub rtc: Rtc,
    pub efuse: Efuse,
    pub cache: Cache,
    pub flash_spi: [FlashSpi; 2],
    pub rounds: Rounds,
    /// Flash and PSRAM inside the module.
    pub memories: Memories,
    pub sha: Sha,
    pub aes: Aes,
    pub rsa: Rsa,
    pub regi2c: Regi2c,
    pub random: Random,
    /// The running core has to stop before its next instruction: clock, stall or reset have changed.
    pub stop: bool,
    /// These cores wait for the cache, which the other one has frozen.
    pub held: [bool; 2],
    pub reset_request: Option<Request>,
    pub sleep: Option<Sleep>,
    /// The strapping pins chose to boot from flash, which the watchdogs guard.
    pub flash_boot: bool,
    pub radio: Radio,
    pub meter: Meter,
    /// The pin that the supply current goes into; a bare chip has several and draws it all here.
    pub supply_pin: Option<PinId>,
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
    pub lcd_cam: LcdCam,
    pub usb: UsbSerialJtag,
    pub otg: UsbOtg,
    /// Registers of blocks without a model, so that they read back what was written.
    scratch: Vec<(u32, Box<[u32; 1024]>)>,
    /// Blocks already reported as unmodelled.
    reported: [u32; BLOCKS.div_ceil(32)],
    poll: Poll,
    /// The blocks that have a clock gate and a reset bit, with register and number of these.
    pub gates: Vec<(usize, (usize, u32))>,
    /// Blocks without clock or in reset, one bit each: kept up to date by `gates_changed`, asked at every access.
    dead: [u64; BLOCKS.div_ceil(64)],
    /// Accesses to blocks without clock or in reset.
    ignored: [u8; BLOCKS],
    /// Board event time the `BOARD` slot was computed from.
    board_event: Option<Ns>,
    heard: Vec<PinEvent>,
    ahead: Ahead,
}

impl Soc {
    pub fn new(
        chip: &'static Chip,
        fabric: &Fabric,
        part: PartId,
        blocks: Blocks,
        memories: Memories,
        identity: &Identity,
        seed: u32,
    ) -> Self {
        let gpio = Gpio::new(chip, fabric, part);
        let usb = UsbSerialJtag::new(fabric.part_name(part), identity.mac);
        Self {
            chip,
            name: fabric.part_name(part).to_owned(),
            fabric: Box::default(),
            blocks,
            part,
            now: 0,
            core: 0,
            clocks: Clocks::RESET,
            timeline: Timeline::new(Clocks::RESET.cpu),
            deadline: (NEVER, corekit::Cycles::MAX),
            other_sleeps: false,
            console: Console::default(),
            events: Events::new(),
            matrix: Matrix::new(),
            system: System::new(chip),
            systimer: Systimer::new(),
            timer_group: [TimerGroup::new(), TimerGroup::new()],
            rtc: Rtc::new(chip),
            efuse: Efuse::new(identity),
            cache: Cache::new(chip),
            flash_spi: [FlashSpi::new(), FlashSpi::new()],
            rounds: Rounds::default(),
            memories,
            sha: Sha::new(),
            aes: Aes::new(),
            rsa: Rsa::new(),
            regi2c: Regi2c::new(),
            random: Random::new(seed),
            stop: false,
            held: [false; 2],
            reset_request: None,
            sleep: None,
            flash_boot: true,
            radio: Radio::default(),
            meter: Meter::default(),
            supply_pin: None,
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
            adc: Adc::new(chip),
            lcd_cam: LcdCam::default(),
            usb,
            otg: UsbOtg::new(),
            scratch: Vec::new(),
            reported: [0; BLOCKS.div_ceil(32)],
            poll: Poll { addresses: [0; 2], since: 0, reads: 0, told: None },
            gates: chip.map.iter().enumerate().filter_map(|(block, unit)| Some((block, (chip.clock_bit)(*unit)?))).collect(),
            dead: [0; BLOCKS.div_ceil(64)],
            ignored: [0; BLOCKS],
            board_event: None,
            heard: Vec::new(),
            ahead: Ahead::default(),
        }
    }

    /// Board time of the access or event being handled.
    #[inline]
    pub fn ns(&self) -> Ns {
        ns(self.now)
    }

    /// Reset as much of the chip as the cause takes with it (TRM 7.1.3). The memories are up to the caller.
    pub fn reset(&mut self, mem: &mut Memory, cause: ResetCause, cores: [bool; 2]) {
        for (recorded, _) in self.rtc.causes.iter_mut().zip(cores).filter(|(_, concerned)| *concerned) {
            *recorded = cause;
        }
        self.stop = true;
        self.gpio_dedicated_reset(mem, cores);
        let depth = cause.depth();
        if depth == ResetDepth::Cpu {
            // the permission control is locked "until the next CPU reset" (TRM 15.8, C3 TRM 14.8)
            if cores[0]
                && let Some((base, table)) = self.chip.plain.first()
            {
                self.scratch.retain(|(block, _)| *block != base >> 12);
                self.plain_reset(*base, table);
            }
            self.pump(mem);
            return;
        }
        let causes = self.rtc.causes;
        self.sleep = None;
        self.events = Events::new();
        self.board_event = None;
        self.interrupt_reset();
        self.system_reset();
        self.scratch.clear();
        for (base, table) in self.chip.plain {
            self.plain_reset(*base, table);
        }
        for unit in self.chip.map {
            self.reset_unit(mem, unit);
        }
        self.cache_reset(mem);
        self.gpio_reset(mem);
        self.adc_reset(mem);
        self.usb_reset(mem);
        self.rtc_reset(depth);
        self.rtc_hold(mem);
        // who has the USB pads is kept there, and outlives a reset of the core
        let has_otg = self.rtc.gives_usb_to_otg();
        self.usb_select_phy(mem, has_otg);
        self.rtc.causes = causes;
        if depth > ResetDepth::Core {
            self.rtc_io_reset(mem);
        }
        self.pump(mem);
        if depth == ResetDepth::Chip {
            self.gpio_sample_straps();
        }
    }

    /// The supply is gone or `CHIP_PU` is low: everything goes back to its reset state and stays there, watchdogs included, and the
    /// computer at the other end of the USB cable sees the device leave.
    pub fn switch_off(&mut self, mem: &mut Memory) {
        self.reset(mem, ResetCause::Chip, [true; 2]);
        self.gpio_usb(mem, None);
        self.reset_request = None;
        self.events = Events::new();
        self.board_event = None;
        self.pump(mem);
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
            Unit::LcdCam => self.lcd_cam_reset(),
            // one bit for both
            Unit::UsbWrap => self.otg_reset(mem),
            Unit::Systimer => self.systimer_reset(),
            Unit::TimerGroup(n) => self.timer_group_reset(usize::from(n)),
            Unit::FlashSpi(_) => self.flash_reset(mem),
            Unit::Sha => self.sha_reset(),
            Unit::Aes => self.aes_reset(),
            Unit::Rsa => self.rsa_reset(),
            _ => {}
        }
    }

    /// Handle what the board did to our pins, then note when it next needs time. Call after touching the fabric.
    pub fn pump(&mut self, mem: &mut Memory) {
        let now = ns(self.now);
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
        self.check_wakeup();
        let next = [self.fabric.next_event(), self.ahead.next()].into_iter().flatten().min();
        if next != self.board_event {
            self.board_event = next;
            self.events.set(slot::BOARD, next.map_or(NEVER, ticks_at));
        }
    }

    fn hear(&mut self, mem: &mut Memory, event: &PinEvent) {
        match event {
            PinEvent::Level { pin, level, .. } => self.gpio_level(mem, *pin, *level),
            PinEvent::Serial { pin, byte, .. } => self.gpio_serial(mem, *pin, *byte),
            // counters, interrupts and polled inputs all work on edges
            PinEvent::Clock { pin, .. } => self.fabric.want_edges(*pin, true),
        }
    }

    /// Handle everything due up to `now`, in order.
    pub fn run_events(&mut self, mem: &mut Memory, now: Ticks) {
        while let Some((index, at)) = self.events.take_due(now) {
            self.now = self.now.max(at);
            self.rounds.others = true;
            match index {
                slot::BOARD => {
                    self.board_event = None;
                    self.fabric.advance_to(ns(self.now));
                    self.pump(mem);
                }
                slot::RTC => self.rtc_event(),
                slot::SYSTIMER => self.systimer_event(),
                slot::TIMER_GROUP..slot::FREE => self.timer_group_event(index - slot::TIMER_GROUP),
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
                slot::USB_OTG => self.otg_event(mem),
                slot::LCD_CAM => self.lcd_cam_event(),
                _ => {}
            }
        }
        self.now = self.now.max(now);
    }

    /// `PERIP_CLK_EN` or `PERIP_RST_EN` was written.
    pub fn gates_changed(&mut self) {
        self.dead = [0; BLOCKS.div_ceil(64)];
        for (block, gate) in &self.gates {
            self.dead[block / 64] |= u64::from(!self.system.runs(*gate)) << (block % 64);
        }
    }
    #[inline]
    fn alive(&mut self, unit: Unit, address: u32) -> bool {
        let block = (address.wrapping_sub(PERIPHERALS) >> 12) as usize;
        self.dead.get(block / 64).is_none_or(|word| word >> (block % 64) & 1 == 0) || self.is_alive(unit, address)
    }

    /// False if the firmware forgot to switch the peripheral on or left it in reset; its registers are dead then.
    #[cold]
    fn is_alive(&mut self, unit: Unit, address: u32) -> bool {
        let Some((register, bit)) = (self.chip.clock_bit)(unit) else { return true };
        if self.system.clk_en[register] >> bit & 1 == 0 {
            self.report_unit(unit, Kind::Program, " is used while its clock is off, so nothing happens");
            return false;
        }
        // UART_CLK_CONF holds the reset of the core of the UART, which the ROM and ESP-IDF set during the outer one
        let own_reset = matches!(unit, Unit::Uart(_)) && address & 0xFFF == 0x78;
        if self.system.rst_en[register] >> bit & 1 != 0 && !own_reset {
            self.report_unit(unit, Kind::Program, " is used while its reset bit is still set, so nothing happens");
            return false;
        }
        true
    }

    /// The peripheral has its clock and is out of reset. For what reaches it from outside.
    pub fn is_clocked(&self, unit: Unit) -> bool {
        (self.chip.clock_bit)(unit).is_none_or(|gate| self.system.runs(gate))
    }

    #[cold]
    fn report_unit(&mut self, unit: Unit, kind: Kind, what: &str) {
        let Some(block) = self.chip.map.iter().position(|u| *u == unit) else { return };
        self.ignored[block] = self.ignored[block].saturating_add(1);
        // the bootloader sets up the converters for its random numbers with their clock off, which is not the user's mistake
        if self.ignored[block] == IGNORED && unit != Unit::ApbAdc {
            let name = unit.name();
            self.fabric.report(Severity::Warning, kind, &[&self.name, &name], || format!("{name}{what}"));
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
        self.fabric
            .report(Severity::Info, Kind::Library, &[&chip, &name, what], || format!("{name} of {chip}: not simulated: {what}"));
    }

    #[cold]
    fn report_unmodelled(&mut self, address: u32) {
        let block = ((address - PERIPHERALS) >> 12) as usize;
        // what the ROM does while it waits for a download is not the firmware's doing
        if self.flash_boot && self.first_report(block) {
            let (chip, place) = (self.name.clone(), self.unit(address).describe(address));
            self.fabric.report(Severity::Info, Kind::Library, &[&chip, &place], || {
                format!("the firmware of {chip} uses {place}, which is not simulated: nothing comes out of it")
            });
        }
    }

    /// The firmware reads a register behind which there is nothing. If it waits for that to change, it hangs, and nobody could
    /// tell why. That is a limit of the simulation and says nothing about the board.
    pub fn note_poll(&mut self, address: u32) {
        let poll = &mut self.poll;
        if !poll.addresses.contains(&address) {
            let told = poll.told;
            *poll = Poll { addresses: [address, poll.addresses[0]], since: self.now, reads: 0, told: None };
            if let Some(register) = told {
                let (chip, register) = (self.name.clone(), format!("0x{register:08X}"));
                self.fabric.settled(Kind::Library, &[&chip, &register]);
            }
            return;
        }
        poll.reads = poll.reads.saturating_add(1);
        if poll.reads >= POLL_READS && self.now - poll.since >= POLL_TIME {
            poll.since = self.now; // not at every read from now on
            let (chip, place) = (self.name.clone(), self.unit(address).describe(address));
            let register = format!("0x{address:08X}");
            // Whether it needs the answer is not known: many ask with a limit, and go on without one.
            self.fabric.report(Severity::Info, Kind::Library, &[&chip, &register], || {
                Story::new(format!(
                    "the firmware of {chip} asks {place} again and again. That is not simulated, so it gets no answer"
                ))
                .shows("register", &register)
            });
            self.poll.told = Some(address);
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
        let address = self.address_of(unit) + offset;
        self.report_unmodelled(address);
        self.note_poll(address);
        self.scratch_read(address)
    }
    pub fn stub_write(&mut self, unit: Unit, offset: u32, value: u32) {
        let address = self.address_of(unit) + offset;
        self.report_unmodelled(address);
        self.scratch_write(address, value);
    }
    /// The peripheral at an address.
    #[inline]
    pub fn unit(&self, address: u32) -> Unit {
        Unit::at(self.chip, address)
    }
    fn address_of(&self, unit: Unit) -> u32 {
        PERIPHERALS + (self.chip.map.iter().position(|u| *u == unit).unwrap_or(0) << 12) as u32
    }

    /// Reading this register again gives the same value and changes nothing, until something is written or an event comes. The
    /// core then need not go round a loop that waits for it. In doubt `false`, which only costs time.
    pub fn is_steady(&self, address: u32) -> bool {
        let block = (address.wrapping_sub(PERIPHERALS) >> 12) as usize;
        if self.dead.get(block / 64).is_none_or(|word| word >> (block % 64) & 1 != 0) {
            return false; // these reads are counted for a finding
        }
        let unit = self.unit(address);
        let offset = self.offset_here(unit, address);
        match unit {
            // the FIFOs
            Unit::Uart(_) => offset != 0x00,
            Unit::I2c(_) => offset != 0x1C,
            // USR ends with an event, but there is one for both controllers
            Unit::FlashSpi(n) => {
                let end = self.flash_spi[usize::from(n)].done_at;
                offset != 0 || end <= self.now || self.deadline.0 <= end
            }
            // frames and tokens of the bus are counted when somebody looks
            Unit::UsbSerialJtag => offset == 0x04,
            // the calibration of the slow clock looks at the time
            Unit::TimerGroup(_) => !matches!(offset, 0x68 | 0x6C | 0x80),
            Unit::Spi(_)
            | Unit::Gpio
            | Unit::IoMux
            | Unit::RtcIo
            | Unit::Gdma
            | Unit::I2s(_)
            | Unit::Pcnt
            | Unit::Sens
            | Unit::ApbAdc
            | Unit::LcdCam
            | Unit::System
            | Unit::Interrupt
            | Unit::RtcCntl
            | Unit::Efuse
            | Unit::Extmem
            | Unit::MmuTable
            | Unit::Sha
            | Unit::Aes
            | Unit::Rsa => true,
            // counters that run by themselves, and blocks whose waits are reported when they last
            _ => false,
        }
    }

    /// One 32-bit register, at an aligned address.
    #[inline]
    pub fn read_word(&mut self, mem: &mut Memory, address: u32) -> Result<u32, BusError> {
        let unit = self.unit(address);
        if !self.alive(unit, address) {
            return Ok(0);
        }
        match self.chip.layout.and_then(|layout| layout(unit)) {
            Some(layout) => self.read_translated(mem, layout, unit, address),
            None => self.read_unit(mem, unit, address),
        }
    }

    /// The same, with an address that counts as in the ESP32-S3.
    #[inline(always)]
    pub fn read_unit(&mut self, mem: &mut Memory, unit: Unit, address: u32) -> Result<u32, BusError> {
        let (offset, short) = (address & 0xFFC, address & 0x3FC);
        Ok(match unit {
            Unit::Gpio if self.chip.signals.is_some() && (0x154..0x6FC).contains(&offset) => self.matrix_read(address),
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
            Unit::LcdCam => self.lcd_cam_read(offset),
            Unit::UsbSerialJtag => self.usb_read(mem, offset),
            Unit::UsbOtg => self.otg_read(mem, address & 0x3_FFFC),
            Unit::UsbWrap => self.wrap_read(offset),
            Unit::System => self.system_read(mem, offset),
            Unit::Interrupt => self.interrupt_read(mem, offset),
            Unit::Systimer => self.systimer_read(offset),
            Unit::TimerGroup(n) => self.timer_group_read(usize::from(n), offset),
            Unit::RtcCntl => self.rtc_read(short),
            Unit::Efuse => self.efuse_read(short),
            Unit::Extmem => self.cache_read(offset),
            Unit::MmuTable => self.mmu_read(offset),
            Unit::FlashSpi(n) => self.flash_read(usize::from(n), offset),
            Unit::Sha => self.sha_read(offset),
            Unit::Aes => self.aes_read(offset),
            Unit::Rsa => self.rsa_read(offset),
            Unit::Syscon if address == self.chip.random => self.random.next(),
            Unit::Sensitive | Unit::AssistDebug | Unit::World | Unit::Syscon => self.scratch_read(address),
            Unit::Radio => self.radio_read(address),
            Unit::Hmac | Unit::DigitalSignature => 0,
            Unit::None => return Err(BusError),
            _ => {
                self.report_unmodelled(address);
                self.note_poll(address);
                self.scratch_read(address)
            }
        })
    }

    pub fn write_word(&mut self, mem: &mut Memory, address: u32, value: u32) -> Result<(), BusError> {
        let unit = self.unit(address);
        self.rounds.others |= !matches!(unit, Unit::FlashSpi(_));
        if !self.alive(unit, address) {
            return Ok(());
        }
        match self.chip.layout.and_then(|layout| layout(unit)) {
            Some(layout) => self.write_translated(mem, layout, unit, address, value),
            None => self.write_unit(mem, unit, address, value),
        }
    }

    #[inline]
    pub fn write_unit(&mut self, mem: &mut Memory, unit: Unit, address: u32, value: u32) -> Result<(), BusError> {
        let (offset, short) = (address & 0xFFC, address & 0x3FC);
        if let Some(signals) = self.chip.signals.filter(|_| unit == Unit::Gpio && (0x154..0x6FC).contains(&offset)) {
            self.matrix_write(mem, signals, address, value);
            return Ok(());
        }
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
            Unit::LcdCam => self.lcd_cam_write(mem, offset, value),
            Unit::UsbSerialJtag => self.usb_write(mem, offset, value),
            Unit::UsbOtg => self.otg_write(mem, address & 0x3_FFFC, value),
            Unit::UsbWrap => self.wrap_write(mem, offset, value),
            Unit::System => self.system_write(mem, offset, value),
            Unit::Interrupt => self.interrupt_write(mem, offset, value),
            Unit::Systimer => self.systimer_write(offset, value),
            Unit::TimerGroup(n) => self.timer_group_write(usize::from(n), offset, value),
            Unit::RtcCntl => self.rtc_write(mem, short, value),
            Unit::Efuse => self.efuse_write(short, value),
            Unit::Extmem => self.cache_write(mem, offset, value),
            Unit::MmuTable => self.mmu_write(mem, offset, value),
            Unit::FlashSpi(n) => self.flash_write(mem, usize::from(n), offset, value),
            Unit::Sha => self.sha_write(mem, offset, value),
            Unit::Aes => self.aes_write(mem, offset, value),
            Unit::Rsa => self.rsa_write(offset, value),
            Unit::Sensitive | Unit::AssistDebug | Unit::World | Unit::Syscon => self.scratch_write(address, value),
            Unit::Radio => self.radio_write(address, value),
            // They work with keys burnt into eFuse, of which there are none: never busy, and the result is all zeros.
            Unit::Hmac | Unit::DigitalSignature => self.report_feature(unit, "keys in eFuse and what is computed with them"),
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
    use crate::bench;

    use super::{BLOCKS, IGNORED, PERIPHERALS, POLL_READS, POLL_TIME, Soc, TICK_HZ};

    #[test]
    fn a_peripheral_without_its_clock_is_dead_and_reported() {
        let (mut soc, mut mem) = bench::bare();
        for _ in 0..IGNORED {
            assert_eq!(soc.fabric.findings().len(), 0);
            soc.write_word(&mut mem, 0x6001_3000, 0x55).unwrap(); // I2C0: gated after reset
        }
        assert_eq!(soc.read_word(&mut mem, 0x6001_3000), Ok(0));
        assert_eq!(soc.fabric.findings()[0].kind.name(), "program");
    }

    /// Whatever `is_steady` promises has to hold: read everything twice, at two moments without an event in between.
    #[test]
    fn steady_registers_read_the_same_later() {
        let (mut soc, mut mem) = bench::bare();
        soc.write_word(&mut mem, 0x600C_0018, u32::MAX).unwrap(); // all clocks on, nothing in reset
        soc.write_word(&mut mem, 0x600C_001C, u32::MAX).unwrap();
        soc.write_word(&mut mem, 0x600C_0020, 0).unwrap();
        soc.write_word(&mut mem, 0x600C_0024, 0).unwrap();
        soc.write_word(&mut mem, 0x6000_2000, 1 << 18).unwrap(); // a flash command that takes its time
        let mut steady = 0;
        for address in (PERIPHERALS..PERIPHERALS + (BLOCKS as u32) * 0x1000).step_by(4) {
            if !soc.is_steady(address) {
                continue;
            }
            let first = soc.read_word(&mut mem, address);
            let next = soc.events.next();
            soc.now += (next - soc.now).min(TICK_HZ / 10) / 2;
            assert_eq!(soc.read_word(&mut mem, address), first, "{address:#x}");
            steady += 1;
        }
        assert!(steady > 10_000, "{steady}");
        assert!(!soc.is_steady(0x6002_3044) && !soc.is_steady(0x6000_0000) && !soc.is_steady(0x3FC8_0000));
    }

    /// Bad firmware reaches every address. Reads, and writes of patterns that start and stop everything, must not hurt.
    #[test]
    fn no_register_can_stop_the_simulator() {
        for value in [0, u32::MAX, 0x8000_0001, 0x5A5A_A5A5] {
            let (mut soc, mut mem) = bench::bare();
            for address in (PERIPHERALS..PERIPHERALS + (BLOCKS as u32) * 0x1000).step_by(4) {
                // clocks and resets stay as they are, or nothing would be reached
                if address & !0xF == 0x600C_0010 || address & !0xF == 0x600C_0020 {
                    continue;
                }
                if address & 0xFFF == 0 {
                    for (gate, bits) in [(0x18, u32::MAX), (0x1C, u32::MAX), (0x20, 0), (0x24, 0)] {
                        soc.write_word(&mut mem, 0x600C_0000 + gate, bits).unwrap();
                    }
                }
                let _ = (soc.read_word(&mut mem, address), soc.write_word(&mut mem, address, value));
                let _ = soc.read_word(&mut mem, address);
                let later = soc.now + TICK_HZ / 1_000_000;
                soc.run_events(&mut mem, later);
            }
        }
    }

    /// A driver without a time-out, here for the SD/MMC host.
    #[test]
    fn waiting_for_what_is_not_there_is_reported() {
        let (mut soc, mut mem) = bench::bare();
        let status = 0x6002_8044;
        let codes = |soc: &Soc| soc.fabric.findings().iter().map(|f| f.kind.name()).collect::<Vec<_>>();
        for n in 0..2 * POLL_READS {
            soc.now = u64::from(n) * TICK_HZ / 1_000_000; // 2 ms
            soc.read_word(&mut mem, status).unwrap();
        }
        assert_eq!(codes(&soc), ["library"], "a driver may still give up");
        for _ in 0..3 {
            soc.now += POLL_TIME;
            soc.read_word(&mut mem, status).unwrap();
        }
        // what boardsim does not have is a limit of its own, no fault of the program
        assert_eq!(codes(&soc), ["library", "library"], "once");
        assert!(soc.fabric.findings()[1].message.contains("SD/MMC"), "{:?}", soc.fabric.findings());
    }
}
