//! The microcontroller as a whole: power, reset, boot mode and the run loop.
use crate::adc::{VREFINT, sensor_volts};
use crate::chip::Chip;
use crate::firmware::Firmware;
use crate::rcc::ResetCause;
use crate::soc::Soc;
use crate::supply::Meter;
use board::needs::CAPACITOR;
use board::{Fabric, Kind, Level, Ns, PartId, PartSpec, PinId, Processor, Severity, UsbFunction};
use cortexm::{Arch, Cpu, Cycles, Memory, Region, Stop, V7em};
use serde_json::{Value, json};

pub(crate) const FLASH_BASE: u32 = 0x0800_0000;
pub(crate) const SRAM_BASE: u32 = 0x2000_0000;

/// How often the supply, the USB cable and the reset pin are looked at while the CPU runs.
const HOUSEKEEPING: Ns = 500_000;
/// A button, a supervisor or a programmer holds a chip in reset for less than this. Whatever does so for longer keeps it from working.
const PATIENCE: Ns = 500_000_000;
/// The supply current is averaged over this long: firmware with an operating system sleeps and wakes a thousand times a second.
const METER_WINDOW: Ns = 10_000_000;
/// How far the core may run on after a watchdog bit, once one is running. One that is started bites up to
/// `HOUSEKEEPING` late the first time.
const WATCHED_SLICE: Ns = 50_000;
/// So many restarts in this time are a loop. Saving settings restarts Betaflight once or twice.
const RESTARTS: usize = 10;
const RESTART_WINDOW: Ns = 10_000_000_000;
/// Upper end of the B-session-valid range of the USB OTG specification; the datasheet names no threshold.
const VBUS_VALID: f64 = 4.0;
/// Middle of the threshold of a receiver at D+ or D-, 0.8 to 2.0 V (USB 2.0 table 7-7). Pads with their own pull-up on, as Arduino's
/// core sets them, rest at 0.9 V against the pull-downs of the computer.
const LINE_LOW: f64 = 1.4;
/// NRST pull-up, DS8626 table 51.
const RESET_PULL_OHMS: f64 = 40e3;
/// NRST must be low for this long to count; the pad filters shorter pulses (DS8626 table 51: 300 ns).
const POWER_ON_DELAY: Ns = 1_500_000;

/// What appears at address 0 after a reset (RM0090 table 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Boot {
    Flash,
    /// ST's bootloader: BOOT0 is high.
    System,
    Sram,
}

/// Why the CPU stands still.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Running,
    NoPower,
    ResetPin,
    /// Supply is good since this moment; the power-on delay runs.
    Starting(Ns),
    /// Booted into something that has no code here.
    NotFlash,
    /// The firmware jumped into ST's bootloader.
    Bootloader,
    /// The core regulator has no capacitors.
    NoCore,
    /// Nobody has programmed the chip.
    Empty,
}

/// An STM32 on a board.
pub struct Stm32<A: Arch = V7em> {
    cpu: Cpu<A>,
    mem: Memory,
    soc: Soc,
    held: Held,
    boot: Boot,
    /// Resets since power-on, by cause.
    resets: Vec<(ResetCause, u32)>,
    /// The latest restarts that nobody outside caused, oldest first.
    restarts: [Option<Ns>; RESTARTS],
    pub(crate) supplies: Vec<PinId>,
    grounds: Vec<PinId>,
    analog: Option<PinId>,
    reset_pin: Option<PinId>,
    /// Volts between VDD and VSS when last looked at.
    vdd: Option<f64>,
    meter: Meter,
    meter_at: Ns,
    /// Cycles of the core, and those it slept, at the last look.
    metered: [u64; 2],
    /// When to look at supply, reset pin and cable again.
    check_at: Ns,
    /// NRST has been low since then.
    low_since: Option<Ns>,
    /// Vector table of an application whose bootloader is not in the file.
    table: Option<u32>,
    /// Name of the file, `None` for an empty chip.
    firmware: Option<String>,
    lockup: Option<String>,
    /// USB reaches a host and could work.
    cable: bool,
    usb_clock_reported: bool,
    /// PA9 sees bus power.
    vbus: bool,
}

/// ST's boot ROM is not ours to ship. Its place holds a vector table that leads to a `b .`, the unique ID, the
/// flash size and the factory calibration words (RM0090 39.1 and 39.2, DS8626 tables 70 and 73).
fn system_memory(chip: &Chip) -> Region {
    let system = &chip.system;
    let mut data = vec![0xFF; system.kib as usize * 1024];
    let mut put = |address: u32, bytes: &[u8]| {
        // the description may leave out what a chip does not have
        let place = address.checked_sub(system.at).and_then(|offset| data.get_mut(offset as usize..)?.get_mut(..bytes.len()));
        if let Some(place) = place {
            place.copy_from_slice(bytes);
        }
    };
    let bootloader = system.at + BOOTLOADER;
    put(system.at, &0x2000_2D40_u32.to_le_bytes());
    put(system.at + 4, &(bootloader | 1).to_le_bytes());
    put(bootloader, &[0xFE, 0xE7]);
    for (n, word) in [0x0031_0042_u32, 0x3436_5104, 0x3539_3435].iter().enumerate() {
        put(system.uid + n as u32 * 4, &word.to_le_bytes());
    }
    put(system.flash_kib, &((chip.flash_bytes / 1024) as u16).to_le_bytes());
    let raw = |volts: f64| ((volts / 3.3 * 4095.0).round() as u16).to_le_bytes();
    put(system.vrefint, &raw(VREFINT));
    put(system.cold, &raw(sensor_volts(30.0)));
    put(system.hot, &raw(sensor_volts(110.0)));
    Region { base: system.at, data, writable: false }
}
/// Where our stand-in for it begins, from the start of the system memory.
const BOOTLOADER: u32 = 0x400;

/// Main flash, the RAMs with the common one first, boot ROM, option bytes. The backup SRAM is a peripheral
/// (`Unit::Backup`): a region between the peripherals would make the core search for each of their addresses.
pub(crate) fn regions(chip: &Chip, flash: Vec<u8>) -> Vec<Region> {
    let mut option = vec![0xFF; 16];
    option[..2].copy_from_slice(&0xAAED_u16.to_le_bytes());
    let mut rams = chip.ram.clone();
    rams.sort_by_key(|ram| ram.at != SRAM_BASE);
    let mut regions = vec![Region { base: chip.flash_at, data: flash, writable: false }];
    regions.extend(rams.iter().map(|ram| Region { base: ram.at, data: vec![0; ram.kib as usize * 1024], writable: true }));
    regions.extend([system_memory(chip), Region { base: chip.system.option, data: option, writable: false }]);
    regions
}

impl<A: Arch> Stm32<A> {
    /// The chip `part` on a board that has just got power. Without a firmware its flash is empty.
    pub fn new(chip: Chip, board: &mut Box<Fabric>, part: PartId, firmware: Option<&Firmware>) -> Result<Self, String> {
        let mut flash = vec![0xFF; chip.flash_bytes as usize];
        if let Some(firmware) = firmware {
            firmware.place(&mut flash)?;
        }
        for (pin, name) in board.pins(part).map(|(pin, name)| (pin, name.to_owned())).collect::<Vec<_>>() {
            if let Some((min, max)) = ratings(&name) {
                board.limit_volts(pin, min, max);
            }
        }
        let supplies = board.pins_of(part, "VDD");
        if let Some(supply) = supplies.iter().copied().find(|pin| board.net_of(*pin).is_some()) {
            let pins: Vec<PinId> = board.pins(part).map(|(pin, _)| pin).collect();
            board.feed(&pins, supply);
        }
        let mut chip = Self {
            cpu: Cpu::of(chip.identity),
            mem: Memory::new(regions(&chip, flash)),
            held: Held::NoPower,
            boot: Boot::Flash,
            resets: Vec::new(),
            restarts: [None; RESTARTS],
            supplies,
            grounds: board.pins_of(part, "VSS"),
            analog: board.pin_of(part, "VDDA"),
            reset_pin: board.pin_of(part, "NRST"),
            vdd: None,
            meter: Meter::default(),
            meter_at: 0,
            metered: [0; 2],
            check_at: 0,
            low_since: None,
            table: firmware.and_then(|f| f.table),
            firmware: firmware.map(|f| f.name.clone()),
            lockup: None,
            cable: false,
            usb_clock_reported: false,
            vbus: false,
            soc: Soc::new(board, part, chip),
        };
        chip.with(board, Self::check_board);
        Ok(chip)
    }

    fn with<R>(&mut self, board: &mut Box<Fabric>, work: impl FnOnce(&mut Self) -> R) -> R {
        board::lend(self, board, |chip| &mut chip.soc.fabric, work)
    }

    pub fn now(&self) -> Ns {
        self.soc.clock.ns(self.cycle())
    }
    /// The chip's cycle count, which goes on while the core is held or stalled.
    fn cycle(&self) -> Cycles {
        (self.cpu.cycles() + self.soc.skew).max(self.soc.now)
    }
    pub fn cpu(&self) -> &Cpu<A> {
        &self.cpu
    }
    /// Read plain memory, e.g. a variable of the firmware.
    pub fn memory(&self) -> &Memory {
        &self.mem
    }
    pub fn set_breakpoint(&mut self, address: u32, on: bool) {
        self.cpu.set_breakpoint(address, on);
    }
    /// Resets since power-on that the firmware or a watchdog caused.
    pub fn resets(&self) -> u32 {
        self.resets.iter().filter(|(cause, _)| *cause != ResetCause::PowerOn).map(|(_, count)| count).sum()
    }

    fn run(&mut self, end: Ns) -> Result<(), String> {
        // whatever the outside or other processors did to the board or the USB port since the last call
        self.soc.pump(&mut self.mem);
        self.soc.schedule_usb();
        while self.now() < end {
            let now = self.now();
            if std::mem::take(&mut self.soc.disturbed) {
                self.check_at = 0;
            }
            if now >= self.check_at {
                self.check_board();
                self.check_at = now + HOUSEKEEPING;
            }
            let mut until = end.min(self.check_at);
            if self.held != Held::NoPower {
                if now >= self.meter_at {
                    self.meter_supply();
                }
                until = until.min(self.meter_at);
            }
            if self.held == Held::Running && self.lockup.is_none() { self.run_cpu(until)? } else { self.run_board(until) }
        }
        self.lockup.clone().map_or(Ok(()), Err)
    }

    /// The board without a running CPU. One event at a time, because each may be the end of the wait.
    fn run_board(&mut self, until: Ns) {
        let next = self.soc.fabric.next_event().unwrap_or(until);
        let until = next.clamp(self.now() + 1, until.max(self.now() + 1));
        let cycle = self.soc.clock.cycles_at(until).max(self.soc.now + 1);
        self.soc.run_events(&mut self.mem, cycle);
        self.soc.fabric.advance_to(until);
        self.soc.pump(&mut self.mem);
    }

    fn run_cpu(&mut self, until: Ns) -> Result<(), String> {
        let soc = &mut self.soc;
        // A watchdog can change its mind while the core runs, so it is asked often once it is on.
        let watchdog = soc.iwdg.bites_at().map_or(u64::MAX, |at| soc.clock.cycles_at(at)).min(soc.wwdg_bites_at());
        let until = if watchdog == u64::MAX { until } else { until.min(soc.clock.ns(soc.now) + WATCHED_SLICE) };
        let until = soc.clock.cycles_at(until).min(watchdog).saturating_sub(soc.skew).max(self.cpu.cycles() + 1);
        soc.is_stalled = false;
        match self.cpu.run(&mut self.mem, soc, until) {
            Stop::Deadline | Stop::Held { .. } => {}
            Stop::ResetRequested => {
                self.reset(ResetCause::Software);
                return Ok(());
            }
            Stop::Breakpoint { pc } => return Err(format!("breakpoint at 0x{pc:08X}")),
            Stop::Lockup { pc, reason } => {
                let reason = format!("the CPU locked up at 0x{pc:08X}: {reason}");
                let name = soc.mcu_name.clone();
                soc.fabric.report(Severity::Error, Kind::Program, &[&name, "lock-up"], || format!("{name}: {reason}"));
                self.lockup = Some(reason);
                return Ok(());
            }
        }
        let cycles = self.cpu.cycles() + soc.skew;
        soc.run_events(&mut self.mem, cycles);
        if soc.iwdg.bites_at().is_some_and(|at| at <= soc.clock.ns(cycles)) {
            self.reset(ResetCause::IndependentWatchdog);
        } else if soc.wwdg_bites_at() <= cycles {
            self.reset(ResetCause::WindowWatchdog);
        } else if self.cpu.pc() == soc.chip.system.at + BOOTLOADER {
            self.hold(
                Held::Bootloader,
                Severity::Info,
                Kind::Library,
                "bootloader",
                "the firmware started ST's USB bootloader, which is not simulated",
            );
        }
        Ok(())
    }

    fn reset(&mut self, cause: ResetCause) {
        self.lockup = None;
        let now = self.cycle();
        self.soc.skew = now - self.cpu.cycles(); // the core's counter stood still while it was held
        self.soc.reset(&mut self.mem, now, cause);
        match self.resets.iter_mut().find(|(c, _)| *c == cause) {
            Some((_, count)) => *count += 1,
            None => self.resets.push((cause, 1)),
        }
        self.check_restarts(cause);
        self.boot = self.boot_mode();
        self.mem.set_alias(match self.boot {
            Boot::Flash => FLASH_BASE,
            Boot::System => self.soc.chip.system.at,
            Boot::Sram => SRAM_BASE,
        });
        if self.boot == Boot::Flash && self.firmware.is_none() {
            self.hold(Held::Empty, Severity::Warning, Kind::Program, "program", "it has no firmware, so it does nothing");
        } else if self.boot == Boot::Flash {
            self.held = Held::Running;
            self.cpu.reset(&self.mem);
            self.skip_bootloader();
        } else {
            let what = if self.boot == Boot::System {
                "BOOT0 is high at reset, so the chip starts ST's bootloader instead of the firmware"
            } else {
                "BOOT0 and PB2 (BOOT1) are high at reset, so the chip starts from its empty RAM instead of the firmware"
            };
            self.hold(Held::NotFlash, Severity::Error, Kind::Program, "BOOT0", what);
        }
    }

    /// An application without its bootloader starts as if one had been there, unless the firmware has written one itself by now.
    fn skip_bootloader(&mut self) {
        let Some(table) = self.table.filter(|_| self.mem.read_u32(FLASH_BASE) == Ok(u32::MAX)) else { return };
        self.cpu.start_at(&self.mem, table);
        let name = self.soc.mcu_name.clone();
        self.soc.fabric.report(Severity::Info, Kind::Program, &[&name, "bootloader"], || {
            format!("the program of {name} belongs behind a bootloader, which the file lacks; it starts at 0x{table:08X} as if one had been there")
        });
    }

    /// A firmware that keeps restarting looks dead from outside; say so.
    fn check_restarts(&mut self, cause: ResetCause) {
        if matches!(cause, ResetCause::PowerOn | ResetCause::Pin) {
            return;
        }
        let now = self.now();
        self.restarts.rotate_left(1);
        self.restarts[RESTARTS - 1] = Some(now);
        if let Some(first) = self.restarts[0].filter(|first| now - first < RESTART_WINDOW) {
            let name = self.soc.mcu_name.clone();
            let why = if cause == ResetCause::Software { "it resets itself" } else { "its watchdog expires" };
            self.soc.fabric.report(Severity::Error, Kind::Program, &[&name, "restarts"], || {
                let seconds = (now - first) as f64 / 1e9;
                format!("the firmware of {name} restarted {RESTARTS} times in {seconds:.1} s because {why}: it never gets going")
            });
        }
    }

    fn hold(&mut self, held: Held, severity: Severity, kind: Kind, about: &str, message: &str) {
        self.held = held;
        let name = self.soc.mcu_name.clone();
        self.soc.fabric.report(severity, kind, &[&name, about], || format!("{name}: {message}"));
    }

    fn pin(&self, name: &str) -> Option<PinId> {
        self.soc.fabric.pin_of(self.soc.part, name)
    }
    fn level(&self, name: &str) -> Level {
        self.pin(name).map_or(Level::Floating, |pin| self.soc.fabric.level(pin))
    }

    fn boot_mode(&mut self) -> Boot {
        let boot0 = self.level("BOOT0");
        if boot0 == Level::Floating {
            let name = self.soc.mcu_name.clone();
            self.soc.fabric.report(Severity::Warning, Kind::Level, &[&name, "BOOT0"], || {
                format!("BOOT0 of {name} floats, so whether its firmware starts is luck")
            });
        }
        match (boot0, self.level("PB2")) {
            (Level::High, Level::High) => Boot::Sram,
            (Level::High, _) => Boot::System,
            _ => Boot::Flash,
        }
    }

    /// Volts between VDD and VSS. Every pad must be connected; the worst one counts.
    fn supply(&mut self) -> Option<f64> {
        let fabric = &mut self.soc.fabric;
        let supplies = self.supplies.iter().chain(&self.analog);
        let supplies = supplies.map(|pin| fabric.lowest_volts(*pin)).collect::<Option<Vec<_>>>()?;
        let grounds = self.grounds.iter().map(|pin| fabric.volts(*pin)).collect::<Option<Vec<_>>>()?;
        self.analog?;
        Some(supplies.into_iter().reduce(f64::min)? - grounds.into_iter().reduce(f64::max)?)
    }

    /// Supply, reset pin and USB cable. Decides whether the CPU may run.
    fn check_board(&mut self) {
        let volts = self.supply();
        self.vdd = volts;
        let [vdd_min, vdd_max] = self.soc.chip.limits.vdd;
        let now = self.now();
        let name = || self.soc.mcu_name.clone();
        if let Some(volts) = volts.filter(|v| *v > vdd_max) {
            let name = name();
            self.soc.fabric.report(Severity::Error, Kind::Limits, &[&name, "VDD"], || {
                format!("{name} gets {volts:.2} V on VDD; more than {vdd_max} V destroys it")
            });
        }
        let powered = volts.is_some_and(|v| (vdd_min..=vdd_max).contains(&v));
        if !powered {
            if self.held != Held::NoPower {
                self.power_lost();
            }
            return;
        }
        if self.held == Held::NoPower {
            let vdd = volts.unwrap_or(3.3);
            self.soc.gpio_set_vdd(&mut self.mem, vdd);
            if let Some(pin) = self.reset_pin {
                self.soc.fabric.drive(pin, vdd, RESET_PULL_OHMS);
            }
            self.held = if self.start_core() { Held::Starting(now + POWER_ON_DELAY) } else { Held::NoCore };
            self.soc.pump(&mut self.mem);
        }
        if let Some(vdd) = volts {
            self.soc.gpio_set_vdd(&mut self.mem, vdd);
        }
        let reset_low = self.reset_pin.is_some_and(|pin| self.soc.fabric.level(pin) == Level::Low);
        match self.held {
            Held::Starting(at) if at <= now && !reset_low => self.reset(ResetCause::PowerOn),
            Held::ResetPin if !reset_low => self.reset(ResetCause::Pin),
            Held::Starting(_) | Held::ResetPin | Held::NoCore => {}
            _ if reset_low => {
                self.held = Held::ResetPin;
                let now = self.cycle();
                self.soc.reset(&mut self.mem, now, ResetCause::Pin); // pads float while in reset
            }
            _ => {}
        }
        self.low_since = reset_low.then(|| self.low_since.unwrap_or(now));
        if self.low_since.is_some_and(|since| now - since >= PATIENCE) {
            let name = self.soc.mcu_name.clone();
            self.soc.fabric.report(Severity::Error, Kind::Silent, &[&name, "NRST"], || {
                format!("{name}: NRST is low, so the chip does not run")
            });
        }
        self.check_cable();
    }

    /// The core regulator starts. It needs its capacitors at `VCAP_1` and `VCAP_2`, 2.2 uF each (DS8626 5.3.2), or the
    /// core voltage breaks down as soon as the core draws current.
    fn start_core(&mut self) -> bool {
        let mut stable = true;
        for name in ["VCAP_1", "VCAP_2"] {
            let Some(pin) = self.pin(name) else { continue };
            self.soc.fabric.drive(pin, 1.2, 1.0);
            let farads = self.soc.fabric.capacitance_to_ground(pin);
            // the engine says it of every part that lacks one; here the sentence says what follows from it
            let (mcu, place) = (self.soc.mcu_name.clone(), self.soc.fabric.place_of(pin));
            if farads < 0.1e-6 {
                stable = false;
                self.soc.fabric.report(Severity::Error, Kind::Power, &[&mcu, &place, CAPACITOR], || {
                    format!("{name} of {mcu} has no capacitor to ground (it needs 2.2 uF), so the chip does not start")
                });
            } else if farads < 0.9e-6 {
                self.soc.fabric.report(Severity::Warning, Kind::Power, &[&mcu, &place, CAPACITOR], || {
                    format!("{name} of {mcu} has only {:.2} uF to ground instead of 2.2 uF: it may crash at random", farads * 1e6)
                });
            }
        }
        stable
    }

    /// The host sees us when D+ and D- arrive at the right pins of its port and it is switched on. Its 15 k pull-downs
    /// (USB 2.0 section 7.1.5) tell a plugged cable from an open one.
    fn check_cable(&mut self) {
        let board = &self.soc.fabric;
        let host_pin = |pin: &str, role: &str| self.pin(pin).and_then(|p| board.linked_pin(p, "UsbHost", role));
        let volts = |pin: &str, role: &str| host_pin(pin, role).and_then(|p| board.volts(p));
        let (plus, minus) = (volts("PA12", "DP"), volts("PA11", "DM"));
        // a chip without a pull-up of its own at D+ has one on the board, and that is how a computer notices it
        let has_own_pull_up = !self.soc.chip.has_usb_device;
        let plugged =
            plus.is_some_and(|volts| (volts < LINE_LOW) == has_own_pull_up) && minus.is_some_and(|volts| volts < LINE_LOW);
        let wired = plugged && self.soc.usb_routed();
        let vbus = self.pin("PA9").and_then(|p| board.volts(p)).is_some_and(|v| v >= VBUS_VALID);
        let clock_ok = self.soc.usb_clock_ok();
        if wired && !clock_ok && !std::mem::replace(&mut self.usb_clock_reported, true) {
            let (name, hz) = (self.soc.mcu_name.clone(), self.soc.rcc.usb_hz());
            self.soc.fabric.report(Severity::Error, Kind::Program, &[&name, "USB clock"], || {
                let clock = hz.map_or("is not running".to_owned(), |hz| format!("runs at {:.2} MHz", hz as f64 / 1e6));
                format!("the USB clock of {name} {clock} instead of 48 MHz, so a computer will not recognise the board")
            });
        }
        let connected = wired && clock_ok;
        if connected != self.cable {
            self.cable = connected;
            if self.soc.chip.has_usb_device {
                self.soc.usb_device.set_cable(connected);
            } else {
                self.soc.otg.set_cable(connected);
            }
            self.soc.schedule_usb();
        }
        if vbus != self.vbus {
            self.vbus = vbus;
            self.soc.otg.set_vbus(vbus);
            self.soc.schedule_usb();
        }
        if let Some(text) = self.soc.otg.take_fault() {
            let name = self.soc.mcu_name.clone();
            self.soc.fabric.report(Severity::Error, Kind::Program, &[&name, "USB"], || format!("{name}: {text}"));
        }
    }

    /// The supply currents of its library entry. Without them it takes nothing.
    pub fn set_figures(&mut self, spec: &PartSpec) {
        self.meter = Meter::new(spec, self.soc.chip.gates);
    }
    /// Passes the supply current on to the board: an average over the time since the last look, as an ammeter shows it.
    fn meter_supply(&mut self) {
        // at round times, however long the steps are in which the chip is run
        self.meter_at = (self.now() / METER_WINDOW + 1) * METER_WINDOW;
        let before = std::mem::replace(&mut self.metered, [self.cpu.cycles(), self.cpu.slept()]);
        let [ran, slept] = [0, 1].map(|n| self.metered[n].saturating_sub(before[n]) as f64);
        let asleep = if ran > 0.0 { (slept / ran).min(1.0) } else { 0.0 };
        let supply = self.supplies.iter().copied().find(|pin| self.soc.fabric.net_of(*pin).is_some());
        if let (Some(amps), Some(pin)) = (self.meter.change(self.soc.clock.hz(), &self.soc.rcc.enr, asleep), supply) {
            // the board may not have heard of the chip for a while
            self.soc.fabric.advance_to(self.now());
            self.soc.fabric.load(pin, amps);
            self.soc.pump(&mut self.mem);
        }
    }

    fn power_lost(&mut self) {
        (self.held, self.low_since) = (Held::NoPower, None);
        (self.meter.amps, self.meter_at) = (0.0, 0);
        for pin in self.supplies.clone() {
            self.soc.fabric.load(pin, 0.0);
        }
        for name in ["VCAP_1", "VCAP_2"] {
            if let Some(pin) = self.pin(name) {
                self.soc.fabric.release(pin);
            }
        }
        let now = self.cycle();
        self.soc.reset(&mut self.mem, now, ResetCause::PowerOn);
        for ram in &self.soc.chip.ram {
            for kib in 0..ram.kib {
                let _ = self.mem.write(ram.at + kib * 1024, &[0; 1024]);
            }
        }
        self.resets.clear();
        self.restarts = [None; RESTARTS];
        self.lockup = None;
    }
}

/// Absolute maximum ratings, DS8626 table 11: VDD 4.0 V, 5 V tolerant pins VDD + 4 V but in practice 5.5 V, BOOT0 9 V.
/// `Soc::gpio_limit` takes over for pads that lose their tolerance.
fn ratings(pin: &str) -> Option<(f64, f64)> {
    Some(match pin {
        name if name.starts_with("VSS") => (-0.3, 0.3),
        name if name.starts_with("VDD") || name == "VBAT" => (-0.3, 4.0),
        name if name.starts_with("VCAP") => return None,
        "BOOT0" => (-0.3, 9.0),
        _ => (-0.3, 5.5),
    })
}

impl<A: Arch> Processor for Stm32<A> {
    /// `Err` means the CPU locked up. The rest of the board goes on, and switching the supply off and on helps.
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String> {
        self.with(board, |chip| chip.run(until))
    }

    fn flash(&mut self) -> Option<&[u8]> {
        self.mem.region(FLASH_BASE)
    }
    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        let now = self.now();
        Some(if self.soc.chip.has_usb_device { self.soc.usb_device.at(now) } else { self.soc.otg.at(now) })
    }

    fn status(&self) -> Value {
        let held = match self.held {
            Held::Running => "running",
            Held::NoPower => "no power",
            Held::ResetPin => "held in reset",
            Held::Starting(at) if at < self.now() => "held in reset",
            Held::Starting(_) => "starting",
            Held::NotFlash => "not booted from flash",
            Held::Bootloader => "in ST's bootloader",
            Held::NoCore => "no core voltage",
            Held::Empty => "empty",
        };
        let boot = match self.boot {
            Boot::Flash => "flash",
            Boot::System => "system",
            Boot::Sram => "sram",
        };
        let resets: serde_json::Map<_, _> = self.resets.iter().map(|(cause, n)| (format!("{cause:?}"), json!(n))).collect();
        let (pulls_up, is_configured) = if self.soc.chip.has_usb_device {
            (self.soc.usb_device.is_pulled(), self.soc.usb_device.is_configured())
        } else {
            (self.soc.otg.pulls_up(), self.soc.otg.is_configured())
        };
        let usb = json!({
            "clock_ok": self.soc.usb_clock_ok(), "pads": self.soc.usb_routed(), "cable": self.cable, "pull_up": pulls_up,
            "configured": is_configured,
        });
        json!({
            "name": self.soc.mcu_name,
            "firmware": self.firmware,
            "state": if self.lockup.is_some() { "locked up" } else { held },
            "lockup": self.lockup,
            "boot": boot,
            "vdd": self.vdd,
            "time_ns": self.now(),
            "clock": self.soc.rcc.describe(),
            "hclk_hz": self.soc.clock.hz(),
            "cycles": self.cpu.cycles(),
            "instructions": self.cpu.instructions(),
            "pc": self.cpu.pc(),
            "registers": (0..16).map(|n| self.cpu.reg(n)).collect::<Vec<_>>(),
            "resets": resets,
            "flash": self.soc.flash.describe(),
            "usb": usb,
            "pins": self.soc.gpio.describe(),
        })
    }
}
