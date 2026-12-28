//! The units of the chip on the bus of the core, their interrupts, and time.
use crate::adc::Adc;
use crate::chip::Chip;
use crate::clock::Clock;
use crate::events::{Events, NEVER, slot};
use crate::map::{Kind, Source, TimerReg, UsartReg, registers, sources};
use crate::nonvolatile::Nonvolatile;
use crate::ports::Ports;
use crate::power::Power;
use crate::spi::Spi;
use crate::timer::Timers;
use crate::twi::Twi;
use crate::usart::Usart;
use crate::usb::Usb;
use crate::usi::Usi;
use avr::{Bus, Cycles, Flash};
use board::{Ahead, Fabric, Kind as Finding, Ns, PartId, PinEvent, Severity};

pub(crate) struct Soc {
    pub fabric: Box<Fabric>,
    pub part: PartId,
    /// Reference on the board.
    pub name: String,
    pub chip: Chip,
    pub clock: Clock,
    pub now: Cycles,
    /// What the registers hold, by address. Units keep here whatever is no more than bits.
    pub regs: Vec<u8>,
    pub kinds: Vec<Kind>,
    masks: Vec<u8>,
    pub events: Events,
    sources: Vec<Source>,
    /// Interrupts that are flagged and enabled, bit n for number n.
    lines: u64,
    /// Start of the vectors, in words (IVSEL and the size of the boot section).
    pub vectors: u32,
    /// Cycles the core has to wait for.
    pub stalled: Cycles,
    /// The core has to stop, for `machine` to look at why.
    pub stop: bool,
    pub ports: Ports,
    pub timers: Timers,
    pub usarts: Vec<Usart>,
    pub spi: Spi,
    pub twi: Twi,
    pub usi: Usi,
    pub usb: Option<Usb>,
    pub adc: Adc,
    pub nonvolatile: Nonvolatile,
    pub power: Power,
    heard: Vec<PinEvent>,
    ahead: Ahead,
    /// When the board next needs its turn, as last scheduled.
    board_event: Option<Ns>,
    /// Since the last reset the core has found nothing at address 0, see `Avr8::no_sketch`: what it does wrong is nobody's mistake.
    pub is_astray: bool,
}

impl Soc {
    pub fn new(fabric: &Fabric, part: PartId, chip: Chip) -> Self {
        let ports = Ports::new(&chip, fabric, part);
        let (kinds, masks) = registers(&chip, &ports.letters());
        Self {
            fabric: Box::default(),
            part,
            name: fabric.part_name(part).to_owned(),
            clock: Clock::new(1_000_000),
            now: 0,
            regs: vec![0; kinds.len()],
            kinds,
            masks,
            events: Events::new(),
            sources: sources(&chip),
            lines: 0,
            vectors: 0,
            stalled: 0,
            stop: false,
            ports,
            timers: Timers::new(&chip),
            usarts: Usart::all(&chip),
            spi: Spi::new(&chip),
            twi: Twi::new(&chip),
            usi: Usi::new(&chip),
            usb: Usb::new(&chip),
            adc: Adc::new(&chip, fabric, part),
            nonvolatile: Nonvolatile::new(&chip),
            power: Power::new(&chip),
            heard: Vec::new(),
            ahead: Ahead::default(),
            board_event: None,
            is_astray: false,
            chip,
        }
    }

    pub fn ns(&self) -> Ns {
        self.clock.ns(self.now)
    }
    /// Reads a register the way the units see it.
    #[inline]
    pub fn reg(&self, address: u16) -> u8 {
        self.regs[usize::from(address)]
    }
    /// Address 0 stands for registers that the chip does not have: they read as 0, whatever is written.
    pub fn set_reg(&mut self, address: u16, value: u8) {
        if address != 0 {
            self.regs[usize::from(address)] = value;
        }
    }

    // ---- interrupts --------------------------------------------------------------------------------------
    fn refresh(&mut self, index: usize) {
        let Source { number, enable, flag, inverted, .. } = self.sources[index];
        let flagged = (self.reg(flag.0) & flag.1 != 0) != inverted;
        let on = flagged && self.reg(enable.0) & enable.1 != 0;
        self.set_line(number, on);
    }
    pub fn refresh_source(&mut self, index: usize) {
        self.refresh(index);
    }
    pub fn is_enabled(&self, source: usize) -> bool {
        let (address, mask) = self.sources[source].enable;
        self.reg(address) & mask != 0
    }
    pub fn set_line(&mut self, number: u8, on: bool) {
        self.lines = self.lines & !(1 << number) | u64::from(on) << number;
    }
    /// A register with flags or enable bits has changed.
    pub fn relist(&mut self, address: u16) {
        for index in 0..self.sources.len() {
            if self.sources[index].enable.0 == address || self.sources[index].flag.0 == address {
                self.refresh(index);
            }
        }
    }
    pub fn relist_all(&mut self) {
        self.lines = 0;
        (0..self.sources.len()).for_each(|index| self.refresh(index));
    }
    /// Place of the interrupt with this number.
    pub fn source(&self, number: Option<u8>) -> Option<usize> {
        self.sources.iter().position(|source| Some(source.number) == number)
    }
    pub fn flag_of(&self, source: usize) -> (u16, u8) {
        self.sources[source].flag
    }
    pub fn enable_of(&self, source: usize) -> (u16, u8) {
        self.sources[source].enable
    }
    /// The program waits for this flag in the form of an interrupt that has not come yet.
    pub fn is_awaited(&self, source: Option<usize>) -> bool {
        source.is_some_and(|index| {
            let Source { enable, flag, .. } = self.sources[index];
            self.reg(enable.0) & enable.1 != 0 && self.reg(flag.0) & flag.1 == 0
        })
    }
    /// Sets a flag, and with it the interrupt if it is enabled.
    pub fn raise(&mut self, source: Option<usize>) {
        if let Some(index) = source {
            let (address, mask) = self.sources[index].flag;
            let was_set = self.reg(address) & mask != 0;
            self.regs[usize::from(address)] |= mask;
            self.refresh(index);
            if !was_set {
                self.adc_trigger((address, mask));
            }
        }
    }
    pub fn lower(&mut self, source: Option<usize>) {
        if let Some(index) = source {
            let (address, mask) = self.sources[index].flag;
            self.regs[usize::from(address)] &= !mask;
            self.refresh(index);
        }
    }

    // ---- time --------------------------------------------------------------------------------------------
    /// Picks up what happened at the pins, and looks when something happens next.
    pub fn pump(&mut self) {
        let now = self.ns();
        loop {
            while let Some(event) = self.ahead.take(now) {
                self.hear(&event);
            }
            if !self.fabric.has_events(self.part) {
                break;
            }
            let mut heard = std::mem::take(&mut self.heard); // keeps its storage from call to call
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
            self.events.set(slot::BOARD, next.map_or(NEVER, |ns| self.clock.cycles_at(ns)));
        }
    }
    fn hear(&mut self, event: &PinEvent) {
        match *event {
            PinEvent::Level { pin, level, .. } => self.pin_level(pin, level),
            PinEvent::Serial { pin, byte, .. } => self.usart_hear(pin, byte),
            PinEvent::Clock { pin, .. } => {
                if self.ports.is_system(pin) {
                    self.stop = true;
                }
            }
        }
    }
    /// The CPU has another frequency from now on: whatever is counted in nanoseconds has to be looked at again.
    pub fn set_clock(&mut self, hz: u64) {
        if hz == self.clock.hz() {
            return;
        }
        self.clock.set_hz(self.now, hz);
        self.board_event = None;
        self.events.set(slot::BOARD, NEVER);
        self.watchdog_schedule();
        self.nonvolatile_schedule();
        (0..self.timers.list.len()).for_each(|t| self.timer_reclocked(t));
        (0..self.usarts.len()).for_each(|n| self.usart_listen(n));
        self.pump();
    }
    #[inline]
    pub fn catch_up(&mut self, now: Cycles) {
        if self.events.next() <= now {
            self.run_events(now);
        }
        self.now = self.now.max(now);
    }
    pub fn run_events(&mut self, now: Cycles) {
        while let Some((index, at)) = self.events.take_due(now) {
            self.now = self.now.max(at);
            match index {
                slot::BOARD => {
                    self.board_event = None;
                    self.fabric.advance_to(self.ns());
                    self.pump();
                }
                slot::WATCHDOG => self.watchdog_event(),
                slot::EEPROM => self.eeprom_event(),
                slot::PROGRAM => self.program_event(),
                slot::COMPARATOR => self.comparator_event(),
                slot::USB => self.usb_event(),
                slot::SPI => self.spi_event(),
                slot::TWI => self.twi_event(),
                slot::ADC => self.adc_event(),
                slot::USART..slot::TIMER => self.usart_event(index - slot::USART),
                slot::TIMER..slot::COUNT => self.timer_event(index - slot::TIMER),
                _ => {}
            }
        }
        self.now = self.now.max(now);
    }

    // ---- registers ---------------------------------------------------------------------------------------
    fn load(&mut self, address: u16) -> u8 {
        let held = self.reg(address);
        match self.kinds[usize::from(address)] {
            Kind::Nothing => {
                self.unknown(address);
                0
            }
            Kind::Pin(port) => self.port_read(usize::from(port)),
            Kind::Flags => {
                self.timers_sync(address);
                self.reg(address)
            }
            Kind::Timer(n, TimerReg::CountLow) => self.timer_count(n),
            Kind::Timer(n, register) => self.timer_read(n, register, address),
            Kind::Usart(n, UsartReg::Data) => self.usart_take(n),
            Kind::Usb(register) => self.usb_read(register),
            Kind::SpiStatus => self.spi_status(),
            Kind::SpiData => self.spi_take(),
            Kind::AdcLow | Kind::AdcHigh => self.adc_read(address),
            Kind::Comparator => self.comparator_status(),
            _ => held,
        }
    }

    fn store(&mut self, address: u16, value: u8) {
        let index = usize::from(address);
        let value = value & self.masks[index];
        match self.kinds[index] {
            Kind::Nothing => self.unknown(address),
            Kind::Plain | Kind::TwiStatus | Kind::Asynchronous => self.store_plain(address, value),
            Kind::Usb(register) => self.usb_write(register, value),
            Kind::Pll => self.pll_write(address, value),
            Kind::UsiControl => self.usi_control(address, value),
            Kind::UsiStatus => self.usi_status(address, value),
            Kind::UsiData => self.usi_data(address, value),
            Kind::Enable => {
                self.timers_sync(address);
                self.regs[index] = value;
                self.relist(address);
                self.ports_enable();
                self.timers_schedule();
            }
            Kind::Flags => {
                self.timers_sync(address);
                self.regs[index] &= !value;
                self.relist(address);
                self.ports_enable();
                self.timers_schedule();
            }
            Kind::Pin(port) => self.port_toggle(usize::from(port), value),
            Kind::Ddr(port) | Kind::Port(port) => {
                self.regs[index] = value;
                self.port_apply(usize::from(port));
            }
            Kind::Sense => {
                self.regs[index] = value;
                self.ports_enable();
            }
            Kind::Mcucr => self.mcucr_write(address, value),
            Kind::Mcusr => self.regs[index] &= value,
            Kind::DigitalOff => {
                self.regs[index] = value;
                self.ports_digital();
            }
            Kind::Power => self.power_write(address, value),
            Kind::Prescaler => self.prescaler_write(address, value),
            Kind::Oscillator => self.oscillator_write(address, value),
            Kind::Watchdog => self.watchdog_write(address, value),
            Kind::TimerSync => self.timer_sync_write(address, value),
            Kind::Timer(n, register) => self.timer_write(n, register, address, value),
            Kind::Usart(n, register) => self.usart_write(n, register, address, value),
            Kind::SpiControl | Kind::SpiStatus => self.spi_setup(address, value),
            Kind::SpiData => self.spi_send(value),
            Kind::TwiControl => self.twi_control(address, value),
            Kind::TwiData => self.twi_data(address, value),
            Kind::AdcControl => self.adc_control(address, value),
            Kind::AdcSelect => self.adc_select(address, value),
            Kind::AdcLow | Kind::AdcHigh | Kind::UsiBuffer => {}
            Kind::Comparator => self.comparator_write(address, value),
            Kind::EepromControl => self.eeprom_control(address, value),
            Kind::ProgramControl => self.program_control(address, value),
            Kind::ExternalMemory => {
                self.regs[index] = value;
                if value & 0x80 != 0 {
                    self.unmodelled("the external memory interface");
                }
            }
        }
    }
    fn store_plain(&mut self, address: u16, value: u8) {
        self.regs[usize::from(address)] = value;
    }

    /// Says once that the program uses something that is not simulated.
    pub fn unmodelled(&mut self, what: &str) {
        if self.is_astray {
            return;
        }
        let name = self.name.clone();
        self.fabric.report(Severity::Warning, Finding::Library, &[&name, what], || {
            format!("the program of {name} uses {what}, which is not simulated")
        });
    }
    fn unknown(&mut self, address: u16) {
        if self.is_astray {
            return;
        }
        let (name, chip) = (self.name.clone(), self.chip.name.clone());
        self.fabric.report(Severity::Warning, Finding::Program, &[&name, "registers"], || {
            format!("the program of {name} uses address 0x{address:02X}, where the {chip} has no register: it may be built for another chip")
        });
    }
}

impl Bus for Soc {
    fn read(&mut self, address: u16, now: Cycles) -> u8 {
        self.catch_up(now);
        self.load(address)
    }
    fn write(&mut self, address: u16, value: u8, now: Cycles) {
        self.catch_up(now);
        self.store(address, value);
    }
    fn write_bit(&mut self, address: u16, bit: u8, on: bool, now: Cycles) {
        self.catch_up(now);
        let mask = 1 << bit;
        let value = match self.kinds[usize::from(address)] {
            // writing a one there does something, writing a zero nothing
            Kind::Flags | Kind::Pin(_) => u8::from(on) << bit,
            // the flags in these registers are cleared by writing a one, and SBI and CBI leave the other bits alone
            Kind::AdcControl | Kind::Comparator => {
                let flag = if self.kinds[usize::from(address)] == Kind::AdcControl { crate::adc::ADIF } else { crate::adc::ACI };
                self.reg(address) & !flag & !mask | u8::from(on) << bit
            }
            Kind::Usb(_) => self.load(address) & !mask | u8::from(on) << bit,
            _ => self.reg(address) & !mask | u8::from(on) << bit,
        };
        self.store(address, value);
    }
    #[inline]
    fn deadline(&self) -> Cycles {
        self.events.next()
    }
    fn tick(&mut self, flash: &mut Flash, now: Cycles) {
        self.catch_up(now);
        flash.guarded = self.is_guarded();
    }
    #[inline]
    fn stop(&self) -> bool {
        self.stop
    }
    #[inline]
    fn stall(&mut self) -> Cycles {
        std::mem::take(&mut self.stalled)
    }
    #[inline]
    fn interrupt(&self) -> Option<u8> {
        (self.lines != 0).then(|| self.lines.trailing_zeros() as u8)
    }
    fn acknowledge(&mut self, number: u8, now: Cycles) -> u32 {
        self.catch_up(now);
        if let Some(index) = self.source(Some(number))
            && !self.sources[index].stays
        {
            let (address, mask) = self.sources[index].flag;
            self.timers_sync(address);
            self.regs[usize::from(address)] &= !mask;
            self.refresh(index);
            if self.chip.interrupt(&["WDT"]) == Some(number) {
                self.watchdog_taken();
            }
            self.timers_schedule();
        }
        self.vectors + u32::from(number) * self.chip.vector_words()
    }
    fn sleep(&mut self, now: Cycles) -> bool {
        self.catch_up(now);
        self.fall_asleep()
    }
    fn wake(&mut self, now: Cycles) -> Cycles {
        self.catch_up(now);
        self.wake_up()
    }
    fn restart_watchdog(&mut self, now: Cycles) {
        self.catch_up(now);
        self.watchdog_restart();
    }
    fn store_program(&mut self, flash: &mut Flash, address: u32, data: u16, pc: u32, now: Cycles) {
        self.catch_up(now);
        self.program_store(flash, address, data, pc);
    }
    fn load_program(&mut self, flash: &Flash, address: u32, now: Cycles) -> u8 {
        self.catch_up(now);
        self.program_load(flash, address)
    }
    fn steady_until(&self, address: u16, now: Cycles) -> Cycles {
        match self.kinds.get(usize::from(address)) {
            Some(
                Kind::Plain
                | Kind::Port(_)
                | Kind::Ddr(_)
                | Kind::Enable
                | Kind::TwiControl
                | Kind::TwiStatus
                | Kind::AdcControl
                | Kind::EepromControl
                | Kind::ProgramControl
                | Kind::UsiStatus
                | Kind::Usart(_, UsartReg::Status),
            ) => NEVER,
            Some(Kind::Pin(port)) if self.port_is_settled(usize::from(*port), now) => NEVER,
            Some(Kind::SpiStatus) if !self.spi_is_done() => NEVER,
            Some(Kind::Flags | Kind::Timer(..)) => self.timer_steady(address, now),
            _ => 0,
        }
    }
    fn stray(&mut self, address: u16, pc: u32) {
        if self.is_astray {
            return;
        }
        let (name, chip) = (self.name.clone(), self.chip.name.clone());
        let end = u32::from(self.chip.shape.ram_start) + u32::from(self.chip.shape.ram_bytes);
        self.fabric.report(Severity::Error, Finding::Program, &[&name, "memory"], || {
            format!(
                "the program of {name} reaches for data at 0x{address:04X}, but the memory of the {chip} ends at 0x{:04X} (instruction near 0x{:05X})",
                end - 1,
                pc * 2
            )
        });
    }
    fn odd(&mut self, word: u16, pc: u32) {
        if self.is_astray {
            return;
        }
        let (name, chip) = (self.name.clone(), self.chip.name.clone());
        self.fabric.report(Severity::Error, Finding::Program, &[&name, "instructions"], || {
            format!("the program of {name} comes to 0x{:05X}, where 0x{word:04X} is no instruction of an {chip}", pc * 2)
        });
    }
}
