//! A chip on a board: supply, enable pin, boot mode, the turns of the cores, resets and sleep.
use crate::chips::Chip;
use crate::clock::{Ticks, ticks_at};
use crate::efuse::Identity;
use crate::events::NEVER;
use crate::firmware::Firmware;
use crate::flash::Memories;
use crate::memory::{self, Memory};
use crate::nor::Nor;
use crate::outside::Outside;
use crate::psram::{Psram, PsramKind};
use crate::reset::{ResetCause, ResetDepth};
use crate::soc::Soc;
use crate::supply::{Meter, Mode};
use board::{Fabric, Kind, Level, Ns, PartId, PartSpec, PinId, Processor, SerialPort, Severity, UsbFunction};
use corekit::{Core, Stop};
use serde_json::{Value, json};

/// How often supply and enable pin are looked at.
const HOUSEKEEPING: Ns = 500_000;
/// EN rises slowly behind its capacitor, and somebody may press the button there. Only what lasts longer is worth a word.
const PATIENCE: Ns = 500_000_000;
/// Longest turn of a core while the other one is awake too: 2.5 us at 240 MHz. Code that waits for the other core burns up
/// to one turn, and an interrupt between them is late by as much.
const SHARED_TURN: Ticks = 1_200;
/// While the other core sleeps. An alarm it has set itself (CCOMPARE) is late by up to this much.
const LONE_TURN: Ticks = 24_000;

/// So many restarts in this time are a loop.
const RESTARTS: usize = 6;
const RESTART_WINDOW: Ns = 20_000_000_000;

/// Supply range, datasheet table 5-2 (recommended) and 5-1 (absolute).
const VDD_MIN: f64 = 3.0;
const VDD_MAX: f64 = 3.6;
/// Below this nothing works at all: the highest setting of the brown-out detector is above it.
const VDD_DEAD: f64 = 2.3;
/// Reset release and reset voltage of `CHIP_PU` as shares of the supply, datasheet table 5-4.
const ENABLE_HIGH: f64 = 0.75;
const ENABLE_LOW: f64 = 0.25;
/// `CHIP_PU` has to wait 50 us for the supply (datasheet table 2-13, page 30); start-up of the crystal and the ROM comes on top.
const STABLE: Ns = 50_000;

/// The cache of the chip copies flash on the board; that much of it can be shown.
const OUTSIDE_FLASH: usize = 16 << 20;
const CRYSTAL_HZ: f64 = 40e6;

/// Why the chip stands still.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Running,
    NoPower,
    /// `CHIP_PU` is low.
    Disabled,
    /// `CHIP_PU` is not connected to anything that says high or low.
    Undefined,
    /// Supply and enable pin are good; the chip starts at this moment.
    Starting(Ns),
    /// No firmware in the flash.
    Empty,
    /// A bare chip without its 40 MHz crystal.
    NoCrystal,
}

/// What distinguishes the modules: flash and PSRAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Variant {
    /// 0: the flash is a chip on the board.
    pub flash_mb: usize,
    pub psram_mb: usize,
    pub octal_psram: bool,
}

impl Variant {
    /// From the figures of the library entry: `flash_mb`, `psram_mb`, and `psram_lines` (4 or 8).
    pub fn of(part: &PartSpec) -> Self {
        let number = |key: &str, fallback: f64| part.param_f64(key, fallback).max(0.0) as usize;
        let flash_mb = number("flash_mb", 8.0).min(32);
        Self {
            flash_mb: if flash_mb == 0 { 0 } else { flash_mb.next_power_of_two() },
            psram_mb: number("psram_mb", 0.0).min(32),
            octal_psram: number("psram_lines", 4.0) == 8,
        }
    }
}

/// A chip with cores of the kind `K`, alone or in a module.
pub struct Esp<K> {
    /// One or two.
    cpus: Vec<K>,
    pub(crate) mem: Memory,
    pub(crate) soc: Soc,
    variant: Variant,
    held: Held,
    /// Resets since power-on, by cause.
    resets: Vec<(ResetCause, u32)>,
    /// The latest restarts that nobody outside caused, oldest first.
    restarts: [Option<Ns>; RESTARTS],
    pub(crate) supplies: Vec<PinId>,
    grounds: Vec<PinId>,
    enable: Option<PinId>,
    /// Pins that only the bare chip has: `VDD_SPI`, which it feeds, and `XTAL_P`.
    flash_supply: Option<PinId>,
    crystal: Option<PinId>,
    /// Supply when last looked at.
    vdd: Option<f64>,
    check_at: Ns,
    /// EN is low since then.
    disabled_since: Ns,
    /// Name of the file, `None` for an empty chip.
    firmware: Option<String>,
    lockup: Option<String>,
    download: bool,
}

impl<K: Core> Esp<K> {
    /// The chip `part` on a board that has just got power. `spec` is the same part in the netlist.
    /// `cpus` are its cores, fresh from their reset.
    pub fn new(
        chip: &'static Chip,
        cpus: Vec<K>,
        board: &mut Box<Fabric>,
        part: PartId,
        spec: &PartSpec,
        firmware: Option<&Firmware>,
    ) -> Result<Self, String> {
        let variant = Variant::of(spec);
        let size = if variant.flash_mb == 0 { OUTSIDE_FLASH } else { variant.flash_mb << 20 };
        if let Some(firmware) = firmware.filter(|_| variant.flash_mb == 0) {
            let (name, file) = (&spec.reference, &firmware.name);
            return Err(format!(
                "{name} has no flash inside: {file} goes into its flash chip, with into = \"...\" in [program.{name}]"
            ));
        }
        let flash = firmware.map_or_else(|| Ok(vec![0xFF; size]), |firmware| firmware.place(size))?;
        let (mem, blocks) =
            memory::build(chip, &flash, variant.psram_mb << 20).map_err(|error| format!("memory map: {error:?}"))?;
        let seed = spec.param_f64("seed", 1.0) as u32;
        let mut identity = Identity::from_seed(seed);
        identity.psram_mb = variant.psram_mb as u32;
        identity.revision = chip.revision;
        if let Some(mac) = parse_mac(spec.param_str("mac", "")) {
            identity.mac = mac;
        }
        let kind = if variant.octal_psram { PsramKind::Octal } else { PsramKind::Quad };
        let psram = (variant.psram_mb > 0).then(|| Psram::new(blocks.psram, variant.psram_mb << 20, kind));
        let flash = Nor::new(blocks.flash, size, u64::from(seed) << 32 | 0x6416_3C5A);
        let outside = (variant.flash_mb == 0).then(|| Outside::new(blocks.flash, size));
        let memories = Memories { flash, psram, outside };
        let first = |roles: &[&str]| -> Vec<PinId> { roles.iter().flat_map(|role| board.pins_of(part, role)).collect() };
        let (supplies, grounds) = (first(&["3V3", "VDD3P3", "VDD3P3_RTC", "VDD3P3_CPU", "VDDA"]), first(&["GND"]));
        if let Some(supply) = supplies.iter().copied().find(|pin| board.net_of(*pin).is_some()) {
            let pins: Vec<PinId> = board.pins(part).map(|(pin, _)| pin).collect();
            board.feed(&pins, supply);
        }
        let mut chip = Self {
            cpus,
            mem,
            variant,
            held: Held::NoPower,
            resets: Vec::new(),
            restarts: [None; RESTARTS],
            supplies,
            grounds,
            enable: board.pin_of(part, "EN"),
            flash_supply: board.pin_of(part, "VDD_SPI"),
            crystal: board.pin_of(part, "XTAL_P"),
            vdd: None,
            check_at: 0,
            disabled_since: 0,
            firmware: firmware.map(|f| f.name.clone()),
            lockup: None,
            download: false,
            soc: Soc::new(chip, board, part, blocks, memories, &identity, seed),
        };
        chip.soc.meter = Meter::new(spec);
        chip.soc.supply_pin = chip.supplies.first().copied();
        chip.with(board, Self::check_board);
        Ok(chip)
    }

    pub(crate) fn with<R>(&mut self, board: &mut Box<Fabric>, work: impl FnOnce(&mut Self) -> R) -> R {
        board::lend(self, board, |chip| &mut chip.soc.fabric, work)
    }

    /// Time of the chip since power-on.
    pub fn now(&self) -> Ns {
        self.soc.ns()
    }
    pub fn cpu(&self, core: usize) -> Option<&K> {
        self.cpus.get(core)
    }
    /// Memory as the cores see it, e.g. a variable of the firmware.
    pub fn memory(&self) -> &Memory {
        &self.mem
    }
    /// Contents of the flash inside the module. For a chip on the board: what the cache has read of it.
    pub fn flash(&self) -> &[u8] {
        self.mem.block(self.soc.blocks.flash)
    }
    /// A register of a peripheral, read as a debugger does, with whatever reading does to it. `None` where there is none.
    pub fn peripheral(&mut self, address: u32) -> Option<u32> {
        self.soc.read_word(&mut self.mem, address & !3).ok()
    }
    pub fn set_breakpoint(&mut self, address: u32, on: bool) {
        for cpu in &mut self.cpus {
            cpu.set_breakpoint(address, on);
        }
    }
    /// Keeps everything the firmware prints on UART0 from now on, for `take_console`, whether or not something is wired to
    /// it.
    pub fn keep_console(&mut self) {
        self.soc.console.keep_all();
    }
    pub fn take_console(&mut self) -> Vec<u8> {
        self.soc.console.take()
    }
    /// Resets since power-on that the firmware or a watchdog caused.
    pub fn resets(&self) -> u32 {
        self.resets.iter().filter(|(cause, _)| *cause != ResetCause::Chip).map(|(_, count)| count).sum()
    }

    fn run(&mut self, end: Ns) -> Result<(), String> {
        // whatever the outside or other processors did to the board or the USB port since the last call
        self.soc.pump(&mut self.mem);
        if self.soc.usb.is_waiting() {
            self.soc.usb_poke();
        }
        self.soc.otg_schedule();
        while self.now() < end {
            let now = self.now();
            if now >= self.check_at {
                self.check_board();
                self.soc.meter_update(self.mode());
                self.check_at = now + HOUSEKEEPING;
            }
            let until = ticks_at(end.min(self.check_at));
            if self.held == Held::Running && self.soc.sleep.is_none() && self.lockup.is_none() {
                self.run_cores(until)?;
            } else {
                self.soc.stop = false;
                self.soc.run_events(&mut self.mem, until);
                self.soc.fabric.advance_to(self.soc.ns());
                self.soc.pump(&mut self.mem);
            }
            if let Some(download) = self.soc.usb.take_reset() {
                self.soc.gpio_force_straps(download);
                self.set_download(self.soc.gpio_wants_download());
                self.soc.ask_reset(ResetCause::UsbUart);
            }
            if let Some((cause, cores)) = self.soc.take_reset() {
                self.reset(cause, cores);
            }
        }
        self.lockup.clone().map_or(Ok(()), Err)
    }

    /// What an ammeter in the supply sees the chip do.
    fn mode(&self) -> Mode {
        match (self.held, self.soc.sleep) {
            (Held::NoPower | Held::Disabled | Held::Undefined, _) => Mode::Off,
            (Held::Running, Some(sleep)) if sleep.deep => Mode::DeepSleep,
            (Held::Running, Some(_)) => Mode::LightSleep,
            _ => Mode::Active([0.0; 2]),
        }
    }

    /// Both cores take their turns, up to the same cycle. Ends early when something happened that concerns both.
    fn run_cores(&mut self, until: Ticks) -> Result<(), String> {
        let soc = &mut self.soc;
        let single = self.cpus.len() == 1;
        let runs =
            [!soc.rtc.stalls(0) && !soc.held[0], !single && !soc.rtc.stalls(1) && !soc.held[1] && soc.system.core_1_runs()];
        let before = soc.now;
        let start = soc.timeline.cycle(before);
        for cpu in &mut self.cpus {
            cpu.stall(start); // the time that has passed without them
        }
        let idle: [bool; 2] = std::array::from_fn(|core| !runs[core] || self.cpus[core].waiting() && !soc.matrix.rose[core]);
        let turn = match idle {
            [false, _] if single => NEVER,
            [false, false] => soc.now + SHARED_TURN,
            // a sleeping core may have set itself an alarm (CCOMPARE)
            [true, true] => self.cpus.iter().map(|cpu| soc.timeline.tick_or_never(cpu.next_wake())).fold(NEVER, Ticks::min),
            _ => soc.now + LONE_TURN,
        };
        // events are met by both cores together
        let mut target = until.min(soc.events.next()).min(turn);
        if runs == [true; 2] {
            // the one that waits for the flash goes on then, and the other one should see it soon
            target = target.min(soc.flash_done());
        }
        let mut goal = soc.timeline.cycle(target).max(start + 1);
        soc.stop = false;
        soc.forget_deadline();
        let first = usize::from(idle[0] && !idle[1]);
        for core in [first, 1 - first] {
            if !runs[core] {
                if let Some(cpu) = self.cpus.get_mut(core) {
                    cpu.stall(goal);
                }
                continue;
            }
            soc.other_sleeps = idle[1 - core];
            soc.matrix.rose = [false; 2];
            let result = self.cpus[core].run(&mut self.mem, soc, goal);
            match result {
                Stop::Deadline => {}
                Stop::Requested => goal = goal.min(self.cpus[core].cycles()),
                Stop::Breakpoint { pc } => {
                    return Err(format!("breakpoint at 0x{pc:08X} on core {core}")); // the next call goes on
                }
                Stop::Lockup { pc, reason } => {
                    self.lock_up(core, pc, &reason);
                    return Ok(());
                }
            }
        }
        let reached = soc.timeline.tick(goal);
        let ran = std::array::from_fn(|core| (!idle[core], runs[core] && !self.cpus[core].waiting()));
        soc.meter_cores(reached.saturating_sub(before), ran);
        soc.run_events(&mut self.mem, reached);
        Ok(())
    }

    fn lock_up(&mut self, core: usize, pc: u32, reason: &str) {
        let why = self.cpus[core].last_failure().map_or_else(String::new, |failure| format!(" (after {failure})"));
        let reason = format!("core {core} locked up at 0x{pc:08X}: {reason}{why}");
        let name = self.soc.name.clone();
        self.soc.fabric.report(Severity::Error, Kind::Program, &[&name, "lock-up"], || format!("{name}: {reason}"));
        self.lockup = Some(reason);
    }

    fn reset(&mut self, cause: ResetCause, cores: [bool; 2]) {
        self.lockup = None;
        let depth = cause.depth();
        if depth < ResetDepth::System && cores[0] && self.soc.rtc.forces_download() {
            self.soc.gpio_force_straps(true);
            self.set_download(true);
            self.soc.rtc_guard();
        }
        self.soc.reset(&mut self.mem, cause, cores);
        if depth == ResetDepth::Chip {
            for block in [self.soc.blocks.sram, self.soc.blocks.psram, self.soc.blocks.rtc_fast, self.soc.blocks.rtc_slow] {
                memory::clear(&mut self.mem, block);
            }
        }
        for (core, cpu) in self.cpus.iter_mut().enumerate().filter(|(core, _)| cores[*core]) {
            // time has passed while the chip was off, which its cycle counters must not have counted
            cpu.stall(self.soc.timeline.cycle(self.soc.now));
            cpu.reset();
            self.soc.held[core] = false;
            if self.soc.rtc.starts_from_rtc(core) {
                cpu.set_pc(0x5000_0000);
            }
        }
        match self.resets.iter_mut().find(|(c, _)| *c == cause) {
            Some((_, count)) => *count += 1,
            None => self.resets.push((cause, 1)),
        }
        self.check_restarts(cause);
        if depth == ResetDepth::Chip {
            self.check_boot_mode();
        }
    }

    /// The watchdogs guard the start from flash only (TRM 13.2.2.4): a chip that waits for a download may take its time.
    fn set_download(&mut self, download: bool) {
        if self.download && !download {
            self.soc.console.forget(); // what the program before printed
        }
        self.download = download;
        let part = self.soc.part;
        self.soc.fabric.loads(part, download);
        self.soc.flash_boot = !download;
    }

    /// The strapping pins have been sampled (datasheet table 3-3, TRM chapter 8).
    fn check_boot_mode(&mut self) {
        let soc = &self.soc;
        let level = |pad: usize| soc.gpio.pin(pad).map_or(Level::Floating, |pin| soc.fabric.level(pin));
        let (chip, name, boot) = (soc.chip, soc.name.clone(), soc.chip.boot_pad);
        let wrong = |(pad, high): &&(usize, bool)| level(*pad) == if *high { Level::Low } else { Level::High };
        let (download, wrong) = (level(boot) == Level::Low, chip.download_pads.iter().find(wrong));
        // the ESP32-S3 chooses the voltage of its flash with a pad
        let low_flash = chip.straps.contains(&(45, 4)) && level(45) == Level::High;
        self.set_download(download);
        if self.download {
            let port = match wrong {
                Some((pad, high)) => {
                    format!("but GPIO{pad} is {}, which the chip does not define", if *high { "low" } else { "high" })
                }
                None => "and waits for a computer to send one".to_owned(),
            };
            self.soc.fabric.report(Severity::Error, Kind::Program, &[&name, &format!("GPIO{boot}")], || {
                format!("GPIO{boot} is low at power-up, so {name} does not start its firmware {port}")
            });
        }
        if low_flash {
            self.soc.fabric.report(Severity::Error, Kind::Program, &[&name, "GPIO45"], || {
                format!("GPIO45 is high at power-up, which makes {name} supply its flash with 1.8 V instead of 3.3 V; it will not start")
            });
        }
    }

    /// A firmware that keeps restarting looks dead from outside; say so, and why.
    fn check_restarts(&mut self, cause: ResetCause) {
        if matches!(cause, ResetCause::Chip | ResetCause::DeepSleep | ResetCause::UsbUart) || cause.depth() == ResetDepth::Cpu {
            return;
        }
        let now = self.now();
        self.restarts.rotate_left(1);
        self.restarts[RESTARTS - 1] = Some(now);
        if let Some(first) = self.restarts[0].filter(|first| now - first < RESTART_WINDOW) {
            let name = self.soc.name.clone();
            let printed =
                self.soc.console.reason.clone().map_or_else(String::new, |line| format!(" Before that it printed: {line}"));
            self.soc.fabric.report(Severity::Error, Kind::Program, &[&name, "restarts"], || {
                let (seconds, why) = ((now - first) as f64 / 1e9, cause.describe());
                format!("{name} restarted {RESTARTS} times in {seconds:.1} s ({why}): its firmware never gets going.{printed}")
            });
        }
    }

    fn hold(&mut self, held: Held, severity: Severity, kind: Kind, about: &str, message: &str) {
        if self.held == held {
            return;
        }
        self.held = held;
        let name = self.soc.name.clone();
        self.soc.fabric.report(severity, kind, &[&name, about], || format!("{name}: {message}"));
    }

    /// It has no supply, or its enable pin does not let it run.
    fn is_off(&self) -> bool {
        matches!(self.held, Held::NoPower | Held::Disabled | Held::Undefined)
    }
    /// Nothing in the chip goes on from here, and its pads let go.
    fn switch_off(&mut self) {
        if !self.is_off() {
            self.lockup = None;
            self.soc.console.forget();
            self.soc.switch_off(&mut self.mem);
        }
    }

    /// Volts between the worst supply pin and the worst ground pin. `None` when one of them hangs in the air.
    fn supply(&mut self) -> Option<f64> {
        let fabric = &mut self.soc.fabric;
        let supplies = self.supplies.iter().map(|pin| fabric.lowest_volts(*pin)).collect::<Option<Vec<_>>>()?;
        let grounds = self.grounds.iter().map(|pin| fabric.volts(*pin)).collect::<Option<Vec<_>>>()?;
        Some(supplies.into_iter().reduce(f64::min)? - grounds.into_iter().reduce(f64::max)?)
    }

    /// Supply and enable pin. Decides whether the chip runs.
    fn check_board(&mut self) {
        let volts = self.supply();
        let name = self.soc.name.clone();
        if let Some(volts) = volts.filter(|v| *v > VDD_MAX) {
            self.soc.fabric.report(Severity::Error, Kind::Limits, &[&name, "VDD"], || {
                format!("{name} gets {volts:.2} V; more than {VDD_MAX} V destroys it")
            });
        }
        let powered = volts.filter(|v| (VDD_DEAD..=VDD_MAX).contains(v));
        if let Some(volts) = powered.filter(|v| *v < VDD_MIN - 0.005) {
            self.soc.fabric.report(Severity::Warning, Kind::Power, &[&name, "VDD"], || {
                format!(
                    "{name} gets only {volts:.2} V; it needs {VDD_MIN} V, and radio, flash and brown-out detector act up below"
                )
            });
        }
        if powered != self.vdd {
            self.vdd = powered;
            self.soc.gpio_supply(&mut self.mem, powered.unwrap_or(0.0));
            if let Some(pin) = self.flash_supply {
                match powered {
                    Some(volts) => self.soc.fabric.drive(pin, volts, self.soc.chip.flash_supply_ohms),
                    None => self.soc.fabric.release(pin),
                }
            }
        }
        let Some(vdd) = powered else {
            if self.held != Held::NoPower {
                self.switch_off();
                self.held = Held::NoPower;
                self.resets.clear();
                self.restarts = [None; RESTARTS];
            }
            return;
        };
        if self.held == Held::Running {
            self.soc.rtc_brown_out(vdd);
        }
        let enable = self.enable.and_then(|pin| self.soc.fabric.volts(pin));
        match enable {
            None => {
                self.switch_off();
                let text =
                    "EN is not connected to anything, so the chip does not start; it needs a pull-up of 10 kOhm and 1 uF to GND";
                self.hold(Held::Undefined, Severity::Error, Kind::Level, "EN", text);
            }
            // below the lower threshold it is off; between the two it stays as it is, and cannot start there
            Some(volts) if volts < vdd * ENABLE_LOW || volts < vdd * ENABLE_HIGH && self.is_off() => {
                let now = self.now();
                if self.held != Held::Disabled {
                    self.switch_off();
                    (self.held, self.disabled_since) = (Held::Disabled, now);
                } else if now - self.disabled_since < PATIENCE {
                    // on its way
                } else if volts < vdd * ENABLE_LOW {
                    self.soc.fabric.report(Severity::Warning, Kind::Silent, &[&name, "EN"], || {
                        format!("{name}: EN is low, so the chip is switched off")
                    });
                } else {
                    self.soc.fabric.report(Severity::Error, Kind::Level, &[&name, "EN"], || {
                        format!("{name}: EN has {volts:.2} V, which is neither on nor off; the chip does not start")
                    });
                }
            }
            Some(volts) if volts >= vdd * ENABLE_HIGH => {
                if self.is_off() {
                    self.held = Held::Starting(self.now() + self.start_delay());
                }
            }
            Some(_) => {}
        }
        if let Held::Starting(at) = self.held
            && at <= self.now()
        {
            if let Some(fault) = self.crystal_fault() {
                self.hold(Held::NoCrystal, Severity::Error, Kind::Silent, "crystal", &fault);
            } else if self.firmware.is_none() && self.variant.flash_mb != 0 {
                self.hold(Held::Empty, Severity::Warning, Kind::Program, "program", "it has no firmware, so it does nothing");
            } else {
                self.held = Held::Running;
                self.reset(ResetCause::Chip, [true; 2]);
            }
        }
    }

    /// The modules have their crystal inside.
    fn crystal_fault(&self) -> Option<String> {
        match self.soc.fabric.crystal_hz(self.crystal?) {
            None => Some("no crystal answers between XTAL_P and XTAL_N, so the chip does not start".to_owned()),
            Some(hz) if (hz - CRYSTAL_HZ).abs() > 0.01 * CRYSTAL_HZ => {
                Some(format!("its crystal is {:.3} MHz, but the ROM and every firmware count on 40 MHz", hz / 1e6))
            }
            Some(_) => None,
        }
    }

    /// The capacitor at EN gives the supply time to settle, which the wire itself does here. Without one the start is a matter of luck.
    fn start_delay(&mut self) -> Ns {
        let farads = self.enable.map_or(0.0, |pin| self.soc.fabric.capacitance_to_ground(pin));
        if farads < 1e-9 {
            let name = self.soc.name.clone();
            // ESP32-S3-WROOM-1 datasheet, notes on the peripheral schematic: "it is advised to add an RC delay circuit"
            self.soc.fabric.report(Severity::Warning, Kind::Power, &[&name, "EN"], || {
                format!("EN of {name} has no capacitor to GND: the chip may start before its supply is stable, and then hang")
            });
        }
        STABLE
    }
}

fn parse_mac(text: &str) -> Option<[u8; 6]> {
    let bytes: Vec<u8> = text.split(':').map(|b| u8::from_str_radix(b, 16)).collect::<Result<_, _>>().ok()?;
    bytes.try_into().ok()
}

impl<K: Core> Processor for Esp<K> {
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String> {
        self.with(board, |chip| chip.run(until))
    }

    /// A chip without flash inside starts from one on the board, which keeps its own contents.
    fn flash(&mut self) -> Option<&[u8]> {
        (self.variant.flash_mb != 0).then(|| self.mem.block(self.soc.blocks.flash))
    }

    fn status(&self) -> Value {
        let state = match self.held {
            _ if self.lockup.is_some() => "locked up",
            Held::Running => match self.soc.sleep {
                Some(sleep) if sleep.deep => "deep sleep",
                Some(_) => "light sleep",
                None if self.download => "waiting for a download",
                None => "running",
            },
            Held::NoPower => "no power",
            Held::Disabled => "held in reset",
            Held::Undefined => "enable pin floating",
            Held::Starting(_) => "starting",
            Held::Empty => "empty",
            Held::NoCrystal => "no clock",
        };
        let resets: serde_json::Map<_, _> = self.resets.iter().map(|(cause, n)| (format!("{cause:?}"), json!(n))).collect();
        let cores: Vec<Value> = self
            .cpus
            .iter()
            .map(|cpu| {
                json!({ "pc": cpu.pc(), "waiting": cpu.waiting(), "cycles": cpu.cycles(), "instructions": cpu.instructions() })
            })
            .collect();
        json!({
            "name": self.soc.name,
            "firmware": self.firmware,
            "state": state,
            "lockup": self.lockup,
            "crash": self.soc.console.reason,
            "vdd": self.vdd,
            "supply_amps": self.soc.meter.amps,
            "time_ns": self.now(),
            "clock": { "source": format!("{:?}", self.soc.clocks.source), "cpu_hz": self.soc.clocks.cpu_hz(), "apb_hz": self.soc.clocks.apb_hz() },
            "hclk_hz": self.soc.clocks.cpu_hz(),
            "cores": cores,
            "instructions": self.cpus.iter().map(Core::instructions).sum::<u64>(),
            "resets": resets,
            "flash_mb": self.variant.flash_mb,
            "psram_mb": self.variant.psram_mb,
            "console": self.soc.console.lines().collect::<Vec<_>>(),
            "pins": self.soc.gpio.describe(),
        })
    }

    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        let now = self.now();
        Some(if self.soc.usb.otg_has_phy { self.soc.otg.core.at(now) } else { &mut self.soc.usb })
    }
    fn serial(&mut self, index: usize) -> Option<&mut dyn SerialPort> {
        (index == 0).then_some(&mut self.soc.usb)
    }
}
