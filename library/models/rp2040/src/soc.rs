//! Everything in the chip but the cores: the address map, the calendar of events, and what holds the parts together.
//!
//! The peripherals are brought up to the time of the core when it touches one of them, so everything that reaches the board does so in
//! the order of time. In between a core may run on until `deadline`, the next moment at which an interrupt can come.
use crate::adc::Adc;
use crate::clocks::{self, Change, Clocks};
use crate::dma::Dma;
use crate::gpio::Gpio;
use crate::i2c::I2c;
use crate::nor::Nor;
use crate::pio::Pio;
use crate::pwm::{Pwm, SLICES};
use crate::rounds::Round;
use crate::sio::Sio;
use crate::spi::Spi;
use crate::ssi::Ssi;
use crate::system::System;
use crate::time::{NEVER, Timeline};
use crate::timer::{Rtc, Timer, Watchdog};
use crate::uart::Uart;
use crate::usb::Usb;
use crate::xip::Xip;
use board::{Fabric, Kind, PartId, PinEvent, PinId, Severity};
use corekit::Events;
use cortexm::{Bus, BusError, Cpu, Cycles, Memory, Stop, V6m, Width};

/// Who has events. The order decides among those of the same cycle.
pub(crate) mod slot {
    pub const BOARD: usize = 0;
    pub const PIO: usize = 1;
    pub const DMA: usize = 3;
    /// Nothing happens, but an interrupt of the DMA may come.
    pub const DMA_BOUND: usize = 4;
    pub const TIMER: usize = 5;
    pub const WATCHDOG: usize = 6;
    pub const RTC: usize = 7;
    pub const PWM: usize = 8;
    pub const ADC: usize = 16;
    pub const UART: usize = 17;
    pub const SPI: usize = 19;
    pub const I2C: usize = 21;
    pub const USB: usize = 23;
    pub const SSI: usize = 24;
    pub const STREAM: usize = 25;
    pub const COUNT: usize = 26;
}

/// Bits of RESETS, in the order of 2.14.3.
pub(crate) mod block {
    pub const ADC: u32 = 0;
    pub const DMA: u32 = 2;
    pub const I2C0: u32 = 3;
    pub const IO_BANK0: u32 = 5;
    pub const IO_QSPI: u32 = 6;
    pub const PADS_BANK0: u32 = 8;
    pub const PADS_QSPI: u32 = 9;
    pub const PIO0: u32 = 10;
    pub const PLL_SYS: u32 = 12;
    pub const PWM: u32 = 14;
    pub const RTC: u32 = 15;
    pub const SPI0: u32 = 16;
    pub const TIMER: u32 = 21;
    pub const UART0: u32 = 22;
    pub const USB: u32 = 24;
}

pub(crate) struct Soc {
    pub fabric: Box<Fabric>,
    pub part: PartId,
    pub name: String,
    pub line: Timeline,
    /// The peripherals have been brought up to this cycle.
    pub now: Cycles,
    /// Which core runs, and until when its next SysTick may wait.
    pub core: usize,
    calendar: Events<{ slot::COUNT }>,
    /// The earliest event that may change an interrupt line.
    loud: Cycles,
    /// PIO blocks whose events cannot raise an interrupt.
    lines: [u32; 2],
    lines_old: bool,
    waited: Cycles,
    /// SEV of a core that the other has not heard yet.
    pub events: [Option<Cycles>; 2],
    /// Pin events of the board that lie ahead.
    ahead: board::Ahead,
    heard: Vec<PinEvent>,
    board_event: Option<board::Ns>,
    complaints: Vec<String>,
    /// The watchdog bites, or the program asked for it.
    pub wants_reset: bool,
    pub wants_sleep: bool,
    /// Cycles per tick of the clock that SysTick can count, 0 while it stands still.
    pub reference: Cycles,

    pub clocks: Clocks,
    pub system: System,
    pub gpio: Gpio,
    pub usb_pins: [Option<PinId>; 2],
    pub adc_supply: Option<PinId>,
    pub sio: Sio,
    pub pio: [Pio; 2],
    pub dma: Dma,
    pub timer: Timer,
    pub watchdog: Watchdog,
    pub rtc: Rtc,
    pub pwm: Pwm,
    pub adc: Adc,
    pub uart: [Uart; 2],
    pub spi: [Spi; 2],
    pub i2c: [I2c; 2],
    pub usb: Usb,
    pub ssi: Ssi,
    pub xip: Xip,
    /// The flash of a module that has it inside.
    pub nor: Option<Nor>,
    /// The core that does not run right now. It is brought up to date before anything happens on the bus.
    other: Option<Box<Other>>,
    /// Until then the other core has nothing to do on the bus. Never, if there is none.
    clear: Cycles,
    /// It sleeps, as in most programs, and its SysTick wakes it at this time. Until `rouse` its own time stands still.
    doze: Option<Cycles>,
    /// While it runs ahead: the time of the core whose turn it is. See `Bus::held_from`.
    held_from: Cycles,
    /// Loops of the two cores, and how often outputs have changed, see `rounds.rs`.
    pub rounds: [Round; 2],
    pub moves: u64,
}

/// How far the core on the bench may run ahead in its memory. Interrupts reach it so much later at most.
const AHEAD: Cycles = 100;

/// A core on the bench while the other one runs.
pub(crate) struct Other {
    pub cpu: Cpu<V6m>,
    pub index: usize,
    /// How its last stretch ended, if it was not just over.
    pub stop: Option<Stop>,
}

impl Soc {
    pub fn new(fabric: Box<Fabric>, part: PartId, name: String) -> Self {
        let clocks = Clocks::new();
        let line = Timeline::new(clocks.hz(clocks::SYS) as u64);
        Self {
            fabric,
            part,
            name,
            line,
            now: 0,
            core: 0,
            calendar: Events::new(),
            loud: NEVER,
            lines: [0; 2],
            lines_old: false,
            waited: 1,
            events: [None; 2],
            ahead: board::Ahead::default(),
            heard: Vec::new(),
            board_event: None,
            complaints: Vec::new(),
            wants_reset: false,
            wants_sleep: false,
            reference: 0,
            clocks,
            system: System::new(),
            gpio: Gpio::new(),
            usb_pins: [None; 2],
            adc_supply: None,
            sio: Sio::new(),
            pio: [Pio::new(), Pio::new()],
            dma: Dma::new(),
            timer: Timer::new(),
            watchdog: Watchdog::new(),
            rtc: Rtc::default(),
            pwm: Pwm::new(),
            adc: Adc::default(),
            uart: [Uart::new(), Uart::new()],
            spi: [Spi::new(), Spi::new()],
            i2c: [I2c::new(), I2c::new()],
            usb: Usb::new(),
            ssi: Ssi::new(),
            xip: Xip::new(),
            nor: None,
            other: None,
            clear: NEVER,
            doze: None,
            held_from: NEVER,
            rounds: Default::default(),
            moves: 0,
        }
    }

    /// Something the user should know, once per text. Of all that is said with the same word in `about` only the first is seen.
    pub fn complain(&mut self, about: &str, text: &str) {
        self.say(Severity::Warning, about, text);
    }
    /// The same, for what keeps the board from working.
    pub fn fail(&mut self, about: &str, text: &str) {
        self.say(Severity::Error, about, text);
    }
    fn say(&mut self, severity: Severity, about: &str, text: &str) {
        if self.complaints.iter().any(|known| known == text) || self.complaints.len() > 40 {
            return;
        }
        self.complaints.push(text.to_owned());
        let name = self.name.clone();
        self.fabric.report(severity, Kind::Program, &[&name, about], || format!("{name}: {text}"));
    }

    // ---- time ----------------------------------------------------------------------------------------------------------------------

    #[inline]
    pub fn due(&self, slot: usize) -> Cycles {
        self.calendar.at(slot)
    }
    /// When something may call an interrupt next.
    pub fn loud(&self) -> Cycles {
        self.loud
    }
    pub fn due_without(&self, slot: usize) -> Cycles {
        self.calendar.earliest(|other| other != slot)
    }
    /// When something happens next.
    #[inline]
    pub fn earliest(&self) -> Cycles {
        self.calendar.next()
    }
    pub fn set_due(&mut self, slot: usize, at: Cycles) {
        let old = self.calendar.at(slot);
        self.calendar.set(slot, at);
        if old == at || self.is_quiet(slot) {
        } else if at <= self.loud {
            self.set_loud(at);
        } else if old == self.loud {
            self.find_loud();
        }
    }
    /// What happens there cannot change an interrupt line.
    #[inline]
    fn is_quiet(&self, slot: usize) -> bool {
        match slot {
            slot::PIO | 2 => !self.pio_may_interrupt(slot - slot::PIO),
            slot::DMA => true,
            _ => false,
        }
    }
    fn find_loud(&mut self) {
        self.set_loud(self.calendar.earliest(|slot| !self.is_quiet(slot)));
    }
    fn set_loud(&mut self, at: Cycles) {
        self.loud = at;
        if let Some(alarm) = self.doze {
            self.clear = alarm.min(at);
        }
    }

    /// Everything that is due up to `now`, in order.
    #[inline]
    pub fn sync(&mut self, mem: &mut Memory, now: Cycles) {
        if self.clear < now {
            self.catch_up(mem, now);
        }
        if self.calendar.next() <= now {
            self.run_events(mem, now);
        }
        self.now = self.now.max(now);
    }
    /// The other core goes first where it lags behind: what the two do on the bus happens in the order of time. In plain memory
    /// they may be apart by as much as a turn, see `chip.rs`. So it goes on until it needs the bus itself, or else two busy cores would
    /// take turns with every access.
    #[inline(never)]
    fn catch_up(&mut self, mem: &mut Memory, until: Cycles) {
        let Some(mut other) = self.unseat() else { return };
        let me = std::mem::replace(&mut self.core, other.index);
        let waited = self.waited;
        self.held_from = until;
        let held = if other.stop.is_none() { other.go(mem, self, (until + AHEAD).min(self.loud.max(until))) } else { None };
        self.held_from = NEVER;
        if other.stop.is_some() {
            other.cpu.stall(until);
        }
        (self.core, self.waited) = (me, waited);
        let alarm = other.cpu.next_alarm();
        let dozes = other.stop.is_none() && other.sleeps(self, until);
        self.seat(Some(other));
        if dozes {
            self.doze = Some(alarm);
            self.set_loud(self.loud);
        } else if let Some(at) = held {
            self.clear = at;
        }
    }
    /// Something wakes the other core, now: the time that it has slept is made up for.
    fn rouse(&mut self) {
        if self.doze.take().is_some()
            && let Some(other) = &mut self.other
        {
            other.cpu.sleep_until(self.now);
            self.clear = other.cpu.cycles();
        }
    }
    /// The core that has to wait while the other one runs.
    pub fn seat(&mut self, other: Option<Box<Other>>) {
        self.clear = other.as_ref().map_or(NEVER, |other| other.cpu.cycles());
        self.other = other;
    }
    pub fn unseat(&mut self) -> Option<Box<Other>> {
        self.rouse();
        self.clear = NEVER;
        self.other.take()
    }
    #[inline(never)]
    fn run_events(&mut self, mem: &mut Memory, now: Cycles) {
        while let Some((slot, at)) = self.calendar.take_due(now) {
            self.now = self.now.max(at);
            if at == self.loud {
                self.find_loud();
            }
            match slot {
                slot::BOARD => {
                    self.board_event = None;
                    self.at_board();
                    self.pump();
                }
                slot::PIO | 2 => self.pio_event(slot - slot::PIO, now),
                slot::DMA => self.dma_event(mem, now),
                slot::DMA_BOUND => self.dma_bound(),
                slot::TIMER => self.timer_event(),
                slot::WATCHDOG => self.watchdog_event(),
                slot::RTC => self.rtc_event(),
                slot::PWM..slot::ADC => self.pwm_event(slot - slot::PWM),
                slot::ADC => self.adc_event(),
                slot::UART..slot::SPI => self.uart_event(slot - slot::UART),
                slot::SPI..slot::I2C => self.spi_event(slot - slot::SPI),
                slot::I2C..slot::USB => self.i2c_event(slot - slot::I2C),
                slot::USB => self.usb_event(),
                slot::SSI => self.ssi_event(),
                _ => self.xip_stream_event(),
            }
        }
    }

    // ---- the board -----------------------------------------------------------------------------------------------------------------

    /// Before anything is done to the board: its clock comes up to ours.
    #[inline]
    pub fn at_board(&mut self) {
        let now = self.line.ns(self.now);
        self.fabric.advance_to(now);
    }

    /// What the board did to our pins.
    pub fn pump(&mut self) {
        while self.ahead.next().is_some() || self.fabric.has_events(self.part) {
            let now = self.line.ns(self.now);
            while let Some(event) = self.ahead.take(now) {
                self.hear(&event);
            }
            if !self.fabric.has_events(self.part) {
                break;
            }
            let mut heard = std::mem::take(&mut self.heard);
            heard.clear();
            self.fabric.swap_events(self.part, &mut heard);
            for event in &heard {
                // another processor had its turn first and is ahead of us
                if event.at() > now { self.ahead.keep(*event) } else { self.hear(event) }
            }
            self.heard = heard;
        }
        let next = [self.fabric.next_event(), self.ahead.next()].into_iter().flatten().min();
        if next != self.board_event {
            self.board_event = next;
            self.set_due(slot::BOARD, next.map_or(NEVER, |at| self.line.cycle(at)));
        }
    }
    fn hear(&mut self, event: &PinEvent) {
        match event {
            PinEvent::Level { pin, level, .. } => {
                if self.usb_pins.contains(&Some(*pin)) {
                    self.usb_wires();
                } else {
                    self.gpio_level(*pin, *level);
                }
            }
            PinEvent::Serial { pin, byte, .. } => {
                if let Some(pad) = self.gpio_pad_of(*pin) {
                    self.uart_pad(pad, *byte);
                }
            }
            // counters, PIO and polled inputs all work on edges
            PinEvent::Clock { pin, .. } => self.fabric.want_edges(*pin, true),
        }
    }

    // ---- interrupts ----------------------------------------------------------------------------------------------------------------

    /// Some condition changed. The lines are worked out when a core looks at them.
    #[inline]
    pub fn irq_changed(&mut self) {
        self.lines_old = true;
    }
    /// The cores are about to run: something outside may have changed the lines.
    pub fn settle_lines(&mut self) {
        if self.lines_old {
            self.work_out_lines();
        }
    }
    /// The interrupts of a core.
    #[inline]
    pub fn lines_of(&self, core: usize) -> [u32; 4] {
        [self.lines[core], 0, 0, 0]
    }
    fn work_out_lines(&mut self) {
        self.lines_old = false;
        let bit = |on: bool, line: u32| u32::from(on) << line;
        let mut shared = (0..4).fold(0, |all, alarm| all | bit(self.timer.irq(alarm), alarm as u32));
        shared |= bit(self.pwm.irq(), 4) | bit(self.usb.port.device.irq(), 5);
        shared |=
            bit(self.pio[0].irq(0), 7) | bit(self.pio[0].irq(1), 8) | bit(self.pio[1].irq(0), 9) | bit(self.pio[1].irq(1), 10);
        shared |= bit(self.dma.irq(0), 11) | bit(self.dma.irq(1), 12);
        for index in 0..2 {
            shared |= bit(self.spi[index].irq(), 18 + index as u32) | bit(self.uart[index].irq(), 20 + index as u32);
            shared |= bit(self.i2c[index].irq(), 23 + index as u32);
        }
        shared |= bit(self.clocks.irq(), 17) | bit(self.adc.irq(), 22) | bit(self.rtc.irq(), 25);
        let before = self.lines;
        self.lines = std::array::from_fn(|core| {
            shared
                | bit(self.gpio.irq(core, false), 13)
                | bit(self.gpio.irq(core, true), 14)
                | bit(self.sio.irq(core), 15 + core as u32)
        });
        if self.lines[self.core ^ 1] != before[self.core ^ 1] {
            self.rouse();
        }
        self.find_loud();
    }

    // ---- clocks and resets ---------------------------------------------------------------------------------------------------------

    pub fn clocks_changed(&mut self, change: Change) {
        match change {
            Change::Nothing => {}
            Change::Dormant => self.wants_sleep = true,
            Change::Rates => {
                let sys = self.clocks.hz(clocks::SYS);
                // Without a clock nothing moves any more. The board goes on; the chip waits in `chip.rs`.
                let hz = if sys > 0.0 { sys.round() as u64 } else { self.line.hz() };
                if hz != self.line.hz() {
                    self.change_speed(hz);
                }
                self.timer_rates();
                self.rtc_schedule();
                self.clock_outputs();
                self.usb_changed();
                self.irq_changed();
            }
        }
    }
    /// The clocks run again after they stood still.
    pub fn wake_up(&mut self) {
        self.clocks_changed(Change::Rates);
        self.board_event = None;
        self.pump();
    }
    /// clk_sys has another frequency: what lies ahead in time stays there, in new cycles. What runs on clk_sys itself keeps its count.
    fn change_speed(&mut self, hz: u64) {
        let old = self.line;
        self.line.set_hz(self.now, hz);
        for slot in 0..slot::COUNT {
            let counts_cycles =
                matches!(slot, slot::PIO..=slot::DMA_BOUND | slot::PWM..slot::ADC | slot::I2C | 22 | slot::SSI | slot::STREAM);
            let at = self.due(slot);
            if at != NEVER && !counts_cycles {
                self.calendar.set(slot, self.line.cycle(old.ns(at)));
            }
        }
        self.pwm_rates();
        self.find_loud();
    }

    /// Blocks go into reset, or stay in it: their registers are back at the start.
    pub fn reset_blocks(&mut self, blocks: u32) {
        let has = |bit: u32| blocks >> bit & 1 != 0;
        if has(block::ADC) {
            self.adc_reset();
        }
        if has(block::DMA) {
            self.dma = Dma::new();
            self.set_due(slot::DMA, NEVER);
            self.dma_bound();
        }
        for index in 0..2 {
            let each = index as u32;
            if has(block::I2C0 + each) {
                self.i2c_reset(index);
            }
            if has(block::PIO0 + each) {
                self.pio_reset(index);
            }
            if has(block::SPI0 + each) {
                self.spi_reset(index);
            }
            if has(block::UART0 + each) {
                self.uart_reset(index);
            }
            if has(block::PLL_SYS + each) {
                self.clocks.reset_pll(index);
                self.clocks_changed(Change::Rates);
            }
        }
        if has(block::PWM) {
            self.pwm_reset();
        }
        if has(block::RTC) {
            self.rtc_reset();
        }
        if has(block::TIMER) {
            self.timer_reset();
        }
        if has(block::USB) {
            self.usb_reset();
        }
        if has(block::IO_BANK0) {
            self.gpio_reset(false, false);
        }
        if has(block::IO_QSPI) {
            self.gpio_reset(true, false);
        }
        for (block, qspi) in [(block::PADS_BANK0, false), (block::PADS_QSPI, true)] {
            if has(block) {
                self.gpio_reset(qspi, true);
            }
        }
        self.irq_changed();
    }

    /// Everything as after power-up. The time goes on.
    pub fn power_up(&mut self, mem: &mut Memory) {
        let crystal = self.clocks.crystal;
        (self.calendar, self.board_event) = (Events::new(), None);
        self.clocks = Clocks::new();
        self.clocks.crystal = crystal;
        let (scratch, reason) = (self.watchdog.scratch, self.watchdog.reason);
        self.watchdog = Watchdog::new();
        // these survive everything but a power cycle (4.7.5), which `chip.rs` sees to
        (self.watchdog.scratch, self.watchdog.reason) = (scratch, reason);
        self.system = System::new();
        self.sio = Sio::new();
        self.gpio.out[crate::gpio::function::SIO] = 0;
        self.gpio.oe[crate::gpio::function::SIO] = 0;
        self.events = [None; 2];
        self.change_speed(self.clocks.hz(clocks::SYS) as u64);
        self.xip_reset(mem);
        self.ssi_reset();
        self.reset_blocks(System::ALL_BLOCKS);
        self.clocks_changed(Change::Rates);
        self.irq_changed();
        self.pump();
    }

    // ---- the address map (2.2) -----------------------------------------------------------------------------------------------------

    /// A register, whatever the width. Also the cycles that the access takes beyond the first (2.1.3).
    fn io_word(&mut self, mem: &mut Memory, address: u32) -> Result<(u32, Cycles), BusError> {
        let offset = address & 0xFFC;
        if let Some(what) = self.system.fast_in_reset(address >> 20) {
            // the start-up code of the SDK looks at the USB controller to see whether it is off
            if address >> 20 != 0x501 {
                self.held_in_reset(what);
            }
            return Ok((0, 1));
        }
        Ok(match address >> 20 {
            0x400 => (self.apb_read((address >> 14) & 0x3F, offset).ok_or(BusError)?, 3),
            0x500 => (self.dma_read(offset), 1),
            0x501 => (if address & 0x1_0000 == 0 { self.usb_ram_read(offset) } else { self.usb_read(offset) }, 1),
            0x502 | 0x503 => (self.pio_read((address >> 20 & 1) as usize, offset), 1),
            0x504 => (self.xip_stream_take(), 1),
            0xD00 => (self.sio_read(offset), 0),
            0x100..=0x13F => self.xip_read(mem, address), // the aliases, and what the cache at 0x10 does not hold
            0x140..=0x14F => (self.xip_register(offset & 0x1F), 1),
            0x150..=0x15F => (mem.read_u32(0x1500_0000 | address & 0x3FFC)?, 1),
            0x180..=0x18F => (self.ssi_read(offset & 0xFF), 3),
            0x210 => (mem.read_u32(unstriped(address & !3).ok_or(BusError)?)?, 1),
            _ => return Err(BusError),
        })
    }

    fn io_store(&mut self, mem: &mut Memory, address: u32, width: Width, value: u32) -> Result<Cycles, BusError> {
        // Narrow writes reach registers with the value on all byte lanes (2.1.4).
        let (lanes, bits) = match width {
            Width::Byte => ((value & 0xFF) * 0x0101_0101, 0xFF),
            Width::Half => ((value & 0xFFFF) * 0x1_0001, 0xFFFF),
            Width::Word => (value, u32::MAX),
        };
        let mask = bits << ((address & 3) * 8);
        let (offset, alias) = (address & 0xFFC, (address >> 12) & 3);
        if self.system.fast_in_reset(address >> 20).is_some() {
            return Ok(1); // lost; programs do that on purpose, to be sure that something is off
        }
        Ok(match address >> 20 {
            // The ROM takes writes and forgets them. TinyUSB's driver relies on it: it writes through a null pointer.
            0x000 if address < 0x4000 => 1,
            0x400 => {
                let block = (address >> 14) & 0x3F;
                let plain = alias == 0 || clears_with_ones(address & !0x3003);
                let old = if plain { None } else { Some(self.apb_peek(block, offset)) };
                self.apb_write(block, offset, combine(old, lanes, alias)).ok_or(BusError)?;
                // the blocks without atomic registers of their own take two cycles more (2.1.2)
                if alias != 0 && matches!(block, 13..=18) { 6 } else { 4 }
            }
            0x500 => {
                let plain = alias == 0 || matches!(offset, 0x400 | 0x40C | 0x41C);
                let old = (!plain).then(|| self.dma_read(offset));
                self.dma_write(offset, combine(old, lanes, alias));
                1
            }
            0x501 if address & 0x1_0000 == 0 => {
                self.usb_ram_write(offset, lanes, mask);
                1
            }
            0x501 => {
                // registers whose ones clear do so through every alias (4.1.4: "write clear")
                let plain = alias == 0 || matches!(offset, 0x50 | 0x58 | 0x70);
                let old = if plain { None } else { Some(self.usb_read(offset)) };
                self.usb_write(offset, combine(old, lanes, alias));
                1
            }
            0x502 | 0x503 => {
                let block = (address >> 20 & 1) as usize;
                let plain = alias == 0 || matches!(offset, 0x08 | 0x10..=0x34);
                let old = if plain { None } else { Some(self.pio_read(block, offset)) };
                self.pio_write(block, offset, combine(old, lanes, alias));
                1
            }
            0xD00 => {
                self.sio_write(offset, lanes);
                0
            }
            0x100..=0x13F => {
                self.xip_write(mem, address)?;
                1
            }
            0x140..=0x14F => {
                self.xip_configure(mem, offset & 0x1F, lanes);
                1
            }
            0x150..=0x15F => return store(mem, 0x1500_0000 | address & 0x3FFF, width, value),
            0x180..=0x18F => {
                self.ssi_write(offset & 0xFF, lanes);
                4
            }
            0x210 => return store(mem, unstriped(address).ok_or(BusError)?, width, value),
            _ => return Err(BusError),
        })
    }

    /// Blocks on the slow bus, by their place: 16 KB each from 0x4000_0000.
    fn apb_read(&mut self, block: u32, offset: u32) -> Option<u32> {
        if let Some(what) = self.system.in_reset(block) {
            // the SDK looks whether a PLL runs already before it takes it out of reset
            if !matches!(block, 10 | 11) {
                self.held_in_reset(what);
            }
            return Some(0);
        }
        let now = self.now;
        Some(match block {
            0 | 1 | 3 | 4 | 12 | 25 | 27 => self.system_read(block, offset),
            2 => self.clocks.read(offset),
            5 => self.io_read(false, offset),
            6 => self.io_read(true, offset),
            7 => self.pads_read(false, offset),
            8 => self.pads_read(true, offset),
            9 => self.clocks.read_xosc(offset, now),
            10 | 11 => self.clocks.read_pll(block as usize - 10, offset, now),
            13 | 14 => self.uart_read(block as usize - 13, offset),
            15 | 16 => self.spi_read(block as usize - 15, offset),
            17 | 18 => self.i2c_read(block as usize - 17, offset),
            19 => self.adc_read(offset),
            20 => self.pwm_read(offset),
            21 => self.timer_read(offset),
            22 => self.watchdog_read(offset),
            23 => self.rtc_read(offset),
            24 => self.clocks.read_rosc(offset, now),
            _ => return None,
        })
    }
    /// For a read-modify-write: registers that do something when they are read are not used that way.
    fn apb_peek(&mut self, block: u32, offset: u32) -> u32 {
        let reads_have_effects =
            matches!((block, offset), (13 | 14, 0) | (15 | 16, 8) | (17 | 18, 0x10 | 0x40..=0x68) | (19 | 21, 0x0C));
        if reads_have_effects { 0 } else { self.apb_read(block, offset).unwrap_or(0) }
    }
    fn apb_write(&mut self, block: u32, offset: u32, value: u32) -> Option<()> {
        if self.system.in_reset(block).is_some() {
            return Some(());
        }
        let now = self.now;
        match block {
            0 | 1 | 3 | 4 | 12 | 25 | 27 => self.system_write(block, offset, value),
            2 => {
                let change = self.clocks.write(offset, value);
                self.clocks_changed(change);
            }
            5 => self.io_write(false, offset, value),
            6 => self.io_write(true, offset, value),
            7 => self.pads_write(false, offset, value),
            8 => self.pads_write(true, offset, value),
            9 => {
                let change = self.clocks.write_xosc(offset, value, now);
                self.clocks_changed(change);
                if self.clocks.misses_crystal() {
                    self.fail("crystal", "no crystal answers at XIN and XOUT, and its program waits for it");
                }
            }
            10 | 11 => {
                let (change, vco) = self.clocks.write_pll(block as usize - 10, offset, value, now);
                if let Some(vco) = vco {
                    let mhz = vco / 1e6;
                    self.complain("PLL", &format!("a PLL is set to {mhz:.0} MHz inside, but it only works from 750 to 1600 MHz"));
                }
                self.clocks_changed(change);
            }
            13 | 14 => self.uart_write(block as usize - 13, offset, value),
            15 | 16 => self.spi_write(block as usize - 15, offset, value),
            17 | 18 => self.i2c_register(block as usize - 17, offset, value),
            19 => self.adc_write(offset, value),
            20 => self.pwm_write(offset, value),
            21 => self.timer_write(offset, value),
            22 => self.watchdog_write(offset, value),
            23 => self.rtc_write(offset, value),
            24 => {
                let change = self.clocks.write_rosc(offset, value);
                self.clocks_changed(change);
            }
            _ => return None,
        }
        Some(())
    }
    fn held_in_reset(&mut self, what: &str) {
        self.complain(what, &format!("its program uses {what} while it is held in reset, which has no effect"));
    }

    // ---- the DMA as a bus master ---------------------------------------------------------------------------------------------------

    /// The value, as it lies in the low bits, and the cycles that the port is busy.
    pub fn master_read(&mut self, mem: &mut Memory, address: u32, width: Width) -> Result<(u32, Cycles), BusError> {
        let address = address & !(width.bytes() - 1);
        if matches!(address >> 28, 0 | 2) {
            let plain = match width {
                Width::Byte => mem.read_u8(address).map(u32::from),
                Width::Half => mem.read_u16(address).map(u32::from),
                Width::Word => mem.read_u32(address),
            };
            if let Ok(value) = plain {
                return Ok((value, 1));
            }
        }
        // the SIO hangs on the cores alone
        if address >> 28 == 0xD {
            return Err(BusError);
        }
        let (word, time) = self.io_word(mem, address & !3)?;
        Ok((narrow(word, address, width), time.max(1)))
    }
    pub fn master_write(&mut self, mem: &mut Memory, address: u32, width: Width, value: u32) -> Result<Cycles, BusError> {
        let address = address & !(width.bytes() - 1);
        if address >> 28 == 2
            && let Ok(time) = store(mem, address, width, value)
        {
            return Ok(time);
        }
        if address >> 28 == 0xD {
            return Err(BusError);
        }
        self.io_store(mem, address, width, value).map(|time| time.max(1))
    }

    /// The same register without an effect, for a debugger or a test.
    pub fn look(&mut self, mem: &mut Memory, address: u32) -> Option<u32> {
        self.io_word(mem, address & !3).ok().map(|(value, _)| value)
    }
}

/// Registers of the slow bus whose ones clear bits: writing them through "clear" does the same as writing them.
fn clears_with_ones(register: u32) -> bool {
    // INTR of IO_BANK0, IO_QSPI, PWM, TIMER; ARMED of the timer; UARTICR and SSPICR
    matches!(
        register,
        0x4001_40F0
            ..=0x4001_40FC
                | 0x4001_8030
                | 0x4005_00A4
                | 0x4005_4034
                | 0x4005_4020
                | 0x4003_4044
                | 0x4003_8044
                | 0x4003_C020
                | 0x4004_0020
    )
}

/// Normal, toggle, set, clear (2.1.2). `None`: the register takes the value itself through every alias.
fn combine(old: Option<u32>, value: u32, alias: u32) -> u32 {
    match (old, alias) {
        (None, _) | (_, 0) => value,
        (Some(old), 1) => old ^ value,
        (Some(old), 2) => old | value,
        (Some(old), _) => old & !value,
    }
}

/// SRAM0 to SRAM3 one after the other, where they are otherwise striped word by word (2.2.2.5).
fn unstriped(address: u32) -> Option<u32> {
    let offset = address & 0xF_FFFF;
    let (bank, within) = (offset >> 16, offset & 0xFFFF);
    (bank < 4).then_some(0x2000_0000 | (within & !3) << 2 | bank << 2 | within & 3)
}

fn narrow(word: u32, address: u32, width: Width) -> u32 {
    let word = word >> ((address & 3) * 8);
    match width {
        Width::Byte => word & 0xFF,
        Width::Half => word & 0xFFFF,
        Width::Word => word,
    }
}

fn store(mem: &mut Memory, address: u32, width: Width, value: u32) -> Result<Cycles, BusError> {
    match width {
        Width::Byte => mem.write_u8(address, value as u8),
        Width::Half => mem.write_u16(address, value as u16),
        Width::Word => mem.write_u32(address, value),
    }?;
    Ok(1)
}

impl Other {
    /// Nothing but an event of the calendar wakes the core before `until`.
    pub fn sleeps(&self, soc: &Soc, until: Cycles) -> bool {
        self.cpu.sleeps_on(soc.lines_of(self.index)) && self.cpu.next_alarm() >= until && soc.events[self.index].is_none()
    }
    /// Runs the core, which is `soc.core`, and keeps the reason if it did not get there. Returns when it needs the bus, if it has to wait
    /// for that.
    pub fn go(&mut self, mem: &mut Memory, soc: &mut Soc, until: Cycles) -> Option<Cycles> {
        if let Some(at) = soc.events[self.index].take() {
            if self.cpu.is_waiting() {
                self.cpu.stall(at);
            }
            self.cpu.send_event();
        }
        let end = until.min(soc.held_from);
        if soc.loud >= end && self.sleeps(soc, end) {
            self.cpu.sleep_until(end);
            return None;
        }
        match self.cpu.run(mem, soc, until) {
            Stop::Deadline => {}
            Stop::Held { at } => return Some(at),
            stop => self.stop = Some(stop),
        }
        None
    }
}

impl Bus for Soc {
    fn read(&mut self, mem: &mut Memory, address: u32, width: Width, now: Cycles) -> Result<u32, BusError> {
        self.sync(mem, now);
        self.round_read(address);
        let (word, waited) = self.io_word(mem, address)?;
        self.waited = waited;
        if self.lines_old {
            self.work_out_lines();
        }
        Ok(narrow(word, address, width))
    }
    fn write(&mut self, mem: &mut Memory, address: u32, width: Width, value: u32, now: Cycles) -> Result<(), BusError> {
        self.sync(mem, now);
        self.round_write(address);
        self.waited = self.io_store(mem, address, width, value)?;
        if self.lines_old {
            self.work_out_lines();
        }
        Ok(())
    }
    #[inline]
    fn deadline(&self) -> Cycles {
        if self.wants_reset || self.wants_sleep {
            0 // ends the turn at once
        } else if self.loud < self.held_from {
            self.loud
        } else {
            NEVER // not before the other core is there
        }
    }
    #[inline]
    fn held_from(&self) -> Cycles {
        self.held_from
    }
    fn is_stalled(&self) -> bool {
        self.wants_reset || self.wants_sleep || self.clocks.complaint.is_some()
    }
    fn tick(&mut self, mem: &mut Memory, now: Cycles) {
        self.sync(mem, now);
        if self.lines_old {
            self.work_out_lines();
        }
    }
    #[inline]
    fn irq_lines(&self) -> [u32; 4] {
        self.lines_of(self.core)
    }
    #[inline]
    fn extra_cycles(&self) -> Cycles {
        self.waited
    }
    fn fetch(&mut self, mem: &mut Memory, address: u32, now: Cycles) -> Cycles {
        self.sync(mem, now);
        self.xip_code(mem, address)
    }
    fn begin_round(&mut self, now: Cycles) {
        self.round_begins(now);
    }
    fn came_round(&mut self, _stored: bool, now: Cycles) -> Cycles {
        self.round_ends(now)
    }
    fn pass(&mut self, cycles: Cycles) {
        self.round_repeats(cycles);
    }
    fn send_event(&mut self) {
        self.rouse();
        self.events[self.core ^ 1] = Some(self.now);
    }
    fn steady(&self, address: u32, _now: Cycles) -> Cycles {
        let offset = address & 0xFFC;
        match address >> 20 {
            0xD00 => self.sio_steady(offset),
            // Memory by another name: what the other core writes to memory is seen a turn later anyway. And the interface to the flash:
            // `rounds.rs` looks whether it rests before and after.
            0x210 | 0x150..=0x15F | 0x180..=0x18F => NEVER,
            0x500 => self.dma_steady(),
            0x502 | 0x503 => self.pio_steady((address >> 20 & 1) as usize, offset),
            0x400 => match (address >> 14) & 0x3F {
                0..=4 | 7 | 8 | 12 | 22 | 25 | 27 => NEVER,
                5 | 6 => self.gpio_steady(),
                13 | 14 => self.uart_steady(((address >> 14 & 0x3F) - 13) as usize, offset),
                15 | 16 => self.spi_steady(((address >> 14 & 0x3F) - 15) as usize, offset),
                17 | 18 => self.i2c_steady(((address >> 14 & 0x3F) - 17) as usize, offset),
                19 => self.adc_steady(offset),
                21 => self.timer_steady(offset),
                // XOSC, the PLLs and the RTC change at moments that nobody here is told of
                _ => 0,
            },
            _ => 0,
        }
    }
}

const _: () = assert!(slot::PWM + SLICES == slot::ADC);
