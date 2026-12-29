//! The whole chip on a board: supply, resets, clock, and the turns of the core.
use crate::chip::Chip;
use crate::firmware::Firmware;
use crate::power::{ClockSource, Clocking, Sleep};
use crate::soc::Soc;
use crate::supply::Meter;
use avr::{Cpu, Flash, Stop};
use board::{Fabric, Kind, Level, Ns, PartId, PartSpec, PinId, Processor, Severity, UsbFunction};
use serde_json::{Value, json};

/// How often the supply is looked at. The reset pin is heard at once.
const HOUSEKEEPING: Ns = 500_000;
/// A button, a supervisor or a programmer holds a chip in reset for less than this. Whatever does so for longer keeps it from working.
const PATIENCE: Ns = 500_000_000;
/// The supply current is averaged over this long.
const METER_WINDOW: Ns = 10_000_000;
/// So many restarts by the watchdog in this time are a loop.
const RESTARTS: usize = 10;
const RESTART_WINDOW: Ns = 20_000_000_000;
/// Power-on reset, typical (DS40002061 table 29-11), and the longest supply the chip survives (section "Absolute Maximum Ratings").
const POWER_ON_VOLTS: f64 = 1.4;
const VCC_MAX: f64 = 6.0;
/// Hysteresis of the brown-out detector.
const HYSTERESIS: f64 = 0.05;
/// Shorter pulses at the reset pin may be missed.
const RESET_PULSE: Ns = 2_500;
/// The pin VBUS counts as supplied above this: Atmel-7766 names no threshold, USB 2.0 has 4.4 V as the least at a port.
const VBUS_VOLTS: f64 = 4.0;
/// 30k to 60k, table "DC Characteristics".
const RESET_PULL_OHMS: f64 = 45e3;

/// Flags of MCUSR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    PowerOn = 1,
    External = 2,
    BrownOut = 4,
    Watchdog = 8,
}

/// Why the core stands still.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Running,
    NoPower,
    BrownOut,
    ResetPin,
    /// Until then the oscillator and the delay counter run.
    Starting(Ns),
    /// The fuses choose a clock that is not there.
    NoClock,
    /// Nobody has programmed the chip.
    Empty,
}

/// The regulator of an Arduino module: it makes the supply of the chip from VIN, and other parts of the board use it too. And its output of
/// 3.3 V.
struct Regulator {
    input: Option<PinId>,
    small: Option<PinId>,
    /// Least input, output and resistance of the output.
    figures: [f64; 3],
    on: [bool; 2],
}

pub(crate) struct Avr8 {
    cpu: Cpu,
    flash: Flash,
    pub soc: Soc,
    held: Held,
    supplies: Vec<PinId>,
    grounds: Vec<PinId>,
    reset_pin: Option<PinId>,
    crystal_pin: Option<PinId>,
    /// Frequency of the crystal on a module, 0 where the board has to bring one.
    crystal_hz: f64,
    regulator: Option<Regulator>,
    /// Rows of volts and megahertz: the safe operating area.
    speed: Vec<[f64; 2]>,
    vcc: Option<f64>,
    meter: Meter,
    meter_at: Ns,
    metered: [u64; 2],
    check_at: Ns,
    /// The reset pin is low since then.
    low_since: Option<Ns>,
    /// Name of the file, `None` for an empty chip.
    firmware: Option<String>,
    fuses_from: &'static str,
    resets: [u32; 4],
    restarts: [Option<Ns>; RESTARTS],
    /// What `flash` gave last.
    image: Vec<u8>,
}

impl Avr8 {
    pub fn new(spec: &PartSpec, board: &mut Box<Fabric>, part: PartId, firmware: Option<&Firmware>) -> Result<Self, String> {
        let chip = Chip::find(spec.param_str("chip", ""))?;
        let mut flash = Flash::new(chip.shape);
        let mut soc = Soc::new(board, part, chip);
        if let Some(firmware) = firmware {
            flash.set(0, &firmware.flash(&soc.chip)?);
            firmware.eeprom(&mut soc.nonvolatile.eeprom);
        }
        let own = soc.chip.signature;
        if let Some(other) = firmware.and_then(Firmware::signature).filter(|other| *other != own) {
            let (name, chip) = (soc.name.clone(), soc.chip.name.clone());
            board.report(Severity::Error, Kind::Program, &[&name, "signature"], || {
                format!(
                    "the program of {name} says that it is for a chip with the signature {other:02X?}; the {chip} has {own:02X?}"
                )
            });
        }
        soc.ports.output_ohms = spec.param_f64("output_ohms", soc.ports.output_ohms);
        soc.ports.pull_ohms = spec.param_f64("pull_ohms", soc.ports.pull_ohms);
        let named = |role: &str| board.pins_of(part, role);
        let (mut supplies, mut grounds) = (named("VCC"), named("GND"));
        supplies.extend(named("AVCC"));
        grounds.retain(|pin| board.net_of(*pin).is_some());
        supplies.retain(|pin| board.net_of(*pin).is_some());
        let own_pad = |signal: &str| {
            let (letter, bit) = soc.chip.pad(signal)?;
            board.pin_of(part, &format!("P{letter}{bit}"))
        };
        let reset_pin = board.pin_of(part, "RESET").or_else(|| own_pad("CPU.RESET"));
        let crystal_pin = board.pin_of(part, "XTAL1").or_else(|| own_pad("CPU.XTAL1"));
        for (pin, name) in board.pins(part).map(|(pin, name)| (pin, name.to_owned())).collect::<Vec<_>>() {
            // absolute maximum ratings: 6 V, inputs up to 0.5 V above the supply, RESET 13 V for programming
            let max = if Some(pin) == reset_pin { 13.0 } else { VCC_MAX };
            if !name.starts_with("GND") {
                board.limit_volts(pin, -0.5, max);
            }
        }
        if let Some(supply) = supplies.first() {
            board.feed(&soc.ports.pins(), *supply);
        }
        let rows = spec.params.get("speed").and_then(Value::as_array).into_iter().flatten();
        let speed = rows.filter_map(|row| Some([row.get(0)?.as_f64()?, row.get(1)?.as_f64()?])).collect();
        let figures: Vec<f64> =
            spec.params.get("regulator").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_f64).collect();
        let regulator = <[f64; 3]>::try_from(figures).ok().map(|figures| Regulator {
            input: board.pin_of(part, "VIN"),
            small: board.pin_of(part, "3V3"),
            figures,
            on: [false; 2],
        });
        let mut machine = Self {
            cpu: Cpu::new(soc.chip.shape),
            flash,
            held: Held::NoPower,
            supplies,
            grounds,
            reset_pin,
            crystal_pin,
            crystal_hz: spec.param_f64("crystal_hz", 0.0),
            regulator,
            speed,
            vcc: None,
            meter: Meter::new(spec),
            meter_at: 0,
            metered: [0; 2],
            check_at: 0,
            low_since: None,
            firmware: firmware.map(|firmware| firmware.name.clone()),
            fuses_from: "",
            resets: [0; 4],
            restarts: [None; RESTARTS],
            image: Vec::new(),
            soc,
        };
        machine.with(board, |chip| {
            chip.choose_fuses(spec, firmware);
            chip.check_board();
        });
        Ok(machine)
    }

    fn with<R>(&mut self, board: &mut Box<Fabric>, work: impl FnOnce(&mut Self) -> R) -> R {
        board::lend(self, board, |chip| &mut chip.soc.fabric, work)
    }
    pub fn now(&self) -> Ns {
        self.soc.clock.ns(self.cpu.cycles().max(self.soc.now))
    }

    /// Hertz of the crystal at XTAL1, on the board or on the module.
    fn crystal(&self) -> Option<f64> {
        let wired = self.crystal_pin.and_then(|pin| self.soc.fabric.crystal_hz(pin));
        wired.or((self.crystal_hz > 0.0).then_some(self.crystal_hz))
    }
    /// The regulator of a module switches its outputs on and off.
    fn regulate(&mut self) {
        /// The 3.3 V of an Arduino come from the USB converter or a small regulator: some 50 mA.
        const SMALL: (f64, f64) = (3.3, 2.0);
        let (Some(regulator), Some(supply)) = (&mut self.regulator, self.supplies.first().copied()) else { return };
        let board = &mut self.soc.fabric;
        let volts = |pin: Option<PinId>| pin.and_then(|pin| board.volts(pin)).unwrap_or(0.0);
        let [least, output, ohms] = regulator.figures;
        let on = [volts(regulator.input) >= least, volts(Some(supply)) > SMALL.0 + 0.5];
        for (is_on, (on, pin, volts, ohms)) in
            regulator.on.iter_mut().zip([(on[0], Some(supply), output, ohms), (on[1], regulator.small, SMALL.0, SMALL.1)])
        {
            let Some(pin) = pin.filter(|_| *is_on != on) else { continue };
            *is_on = on;
            if on { board.drive(pin, volts, ohms) } else { board.release(pin) }
        }
        self.soc.pump();
    }

    // ---- fuses -------------------------------------------------------------------------------------------
    /// The fuses are not part of a .hex file. They are, in this order: those of the entry `fuses` in the file of the board, those that the
    /// program states (FUSES of avr-libc), or what somebody who builds this board would set, which is then said.
    fn choose_fuses(&mut self, spec: &PartSpec, firmware: Option<&Firmware>) {
        let stated: Option<Vec<u8>> = spec.params.get("fuses").and_then(|value| match value {
            Value::String(text) => text
                .split([' ', ',', ':'])
                .filter(|t| !t.is_empty())
                .map(|t| u8::from_str_radix(t.trim_start_matches("0x"), 16).ok())
                .collect(),
            Value::Array(list) => list.iter().map(|value| value.as_u64().and_then(|n| u8::try_from(n).ok())).collect(),
            _ => None,
        });
        if let Some(lock) = firmware.and_then(Firmware::lock) {
            self.soc.nonvolatile.lock = lock;
        }
        let stated = stated.filter(|fuses| !fuses.is_empty());
        let (fuses, from) = match (stated, firmware.and_then(Firmware::fuses)) {
            (Some(fuses), _) => (fuses, "board"),
            (None, Some(fuses)) => (fuses, "program"),
            (None, None) => (self.likely_fuses(), "assumed"),
        };
        for (own, byte) in self.soc.nonvolatile.fuses.iter_mut().zip(&fuses) {
            *own = *byte;
        }
        self.fuses_from = from;
        if from == "assumed" && firmware.is_some() {
            let (name, [low, high, extended]) = (self.soc.name.clone(), self.soc.nonvolatile.fuses);
            self.soc.fabric.report(Severity::Info, Kind::Program, &[&name, "fuses"], || {
                format!(
                    "the program of {name} comes without fuse settings; assumed are {low:02X} {high:02X} {extended:02X} (low, high, extended), which fit the board. \
                     Others can be given: [parts.{name}] params = {{ fuses = \"{low:02X} {high:02X} {extended:02X}\" }}"
                )
            });
        }
        let forced = self.soc.nonvolatile.is_programmed(&self.soc.chip, "WDTON");
        self.soc.power.always_on = forced;
    }
    /// Those of a new chip, but with the crystal or clock that the board has, and with the boot loader if the program has one.
    fn likely_fuses(&self) -> Vec<u8> {
        let (chip, mut fuses) = (&self.soc.chip, self.soc.nonvolatile.fuses);
        let mask =
            |name: &str| chip.fuses.iter().find(|(_, fuse)| fuse.field(name) != 0).map(|(_, fuse)| (fuse.at, fuse.field(name)));
        let mut set = |name: &str, value: u8| {
            if let Some((at, mask)) = mask(name) {
                fuses[at] = fuses[at] & !mask | value << mask.trailing_zeros() & mask;
            }
        };
        let fabric = &self.soc.fabric;
        let crystal = self.crystal().filter(|hz| *hz > 400e3);
        let clocked = self.crystal_pin.is_some_and(|pin| fabric.clock(pin).is_some());
        if crystal.is_some() {
            // slowly rising power, low power crystal oscillator above 8 MHz, not divided
            set("SUT_CKSEL", 0x3F);
            set("CKDIV8", 1);
        } else if clocked {
            set("SUT_CKSEL", 0x20);
            set("CKDIV8", 1);
        }
        // code in the boot section and not only up to it: BOOTRST with the smallest section that holds it
        let words = self.flash.words();
        let first = |bytes: u32| words.len() - bytes as usize / 2;
        for (index, bytes) in chip.boot.iter().enumerate() {
            let start = first(*bytes);
            let empty_before = words[start.saturating_sub(64)..start].iter().all(|word| *word == 0xFFFF);
            if words[start] != 0xFFFF && empty_before {
                set("BOOTSZ", 3 - index as u8);
                set("BOOTRST", 0);
                break;
            }
        }
        fuses.to_vec()
    }
    /// What the fuses mean for the pads, the boot section and the clock.
    fn apply_fuses(&mut self) {
        let soc = &mut self.soc;
        let size = usize::from(3 - soc.nonvolatile.fuse(&soc.chip, "BOOTSZ").min(3));
        let boot = soc.chip.boot.get(size).copied().unwrap_or(0);
        soc.power.boot_start = soc.chip.shape.flash_words - boot / 2;
        soc.power.clocking = Clocking::new(&soc.chip, soc.nonvolatile.fuses[0]);
        let source = soc.power.clocking.source;
        for (signal, taken) in [
            ("CPU.XTAL1", matches!(source, ClockSource::Crystal | ClockSource::External)),
            ("CPU.XTAL2", source == ClockSource::Crystal),
            ("CPU.RESET", !soc.nonvolatile.is_programmed(&soc.chip, "RSTDISBL")),
        ] {
            if let Some(place) = soc.chip.pad(signal) {
                soc.ports.take(place, taken);
            }
        }
        if soc.nonvolatile.is_programmed(&soc.chip, "RSTDISBL") {
            self.reset_pin = None;
        }
    }

    // ---- running -----------------------------------------------------------------------------------------
    fn run(&mut self, end: Ns) {
        // whatever the outside or other processors did to the board or the USB port since the last call
        self.soc.pump();
        self.soc.usb_schedule();
        while self.now() < end {
            let now = self.now();
            if std::mem::take(&mut self.soc.stop) || now >= self.check_at {
                self.check_at = now + HOUSEKEEPING;
                self.check_board();
            }
            let until = end.min(self.check_at);
            if self.held == Held::Running { self.run_cpu(until) } else { self.run_board(until) }
        }
        self.soc.fabric.advance_to(end);
        self.soc.pump();
    }
    /// The board without a running core.
    fn run_board(&mut self, until: Ns) {
        let cycle = self.soc.clock.cycles_at(until).max(self.soc.now + 1);
        self.soc.run_events(cycle);
        self.soc.fabric.advance_to(until);
        self.soc.pump();
        self.cpu.skip_to(self.soc.now);
    }
    fn run_cpu(&mut self, until: Ns) {
        let until = self.soc.clock.cycles_at(until).max(self.cpu.cycles() + 1);
        let stop = self.cpu.run(&mut self.flash, &mut self.soc, until);
        self.soc.catch_up(self.cpu.cycles());
        if self.cpu.found_nothing() && !self.soc.is_astray {
            self.no_sketch();
        }
        if stop == Stop::Requested && std::mem::take(&mut self.soc.power.bitten) {
            self.soc.stop = false;
            self.check_restarts();
            self.reset(Cause::Watchdog);
        } else if self.soc.usb.as_mut().is_some_and(crate::usb::Usb::take_cpu_reset) {
            // RSTCPU: the core starts over, the rest of the chip goes on
            if let Some((address, flag)) = self.soc.chip.field(&["MCUSR"], "USBRF") {
                self.soc.set_reg(address, self.soc.reg(address) | flag);
            }
            self.begin_again(false);
        }
    }

    /// A new Arduino has nothing in its flash but the boot loader. This one waits for a sketch only after a reset by the button or by the
    /// computer (Optiboot: `if (!(ch & _BV(EXTRF))) appStart();`). At any other start it jumps to address 0 at once. An erased word
    /// does nothing, so the core arrives at the boot loader again, a millisecond later and without a reset, and so on. `appStart` is
    /// called and never returns: each round costs two bytes of the stack, which after a second has run through the memory and goes
    /// over the registers of the chip and of the core. What comes then, wrong turns and all, is no fault of the board or a program. The
    /// reset button ends it.
    fn no_sketch(&mut self) {
        self.soc.is_astray = true;
        let name = self.soc.name.clone();
        self.soc.fabric.report(Severity::Info, Kind::Program, &[&name, "sketch"], || {
            format!(
                "{name} has no sketch yet, only its boot loader: that waits for one for a moment after a reset, and then the chip runs \
                 through empty flash"
            )
        });
    }

    // ---- resets ------------------------------------------------------------------------------------------
    /// The chip goes into reset. It comes out when the oscillator is stable and the delay is over.
    fn reset(&mut self, cause: Cause) {
        self.resets[(cause as u8).trailing_zeros() as usize] += 1;
        self.enter_reset();
        let status = self.soc.chip.address("MCUSR");
        // each reset adds its flag, only power-on clears the others
        let before = if cause == Cause::PowerOn { 0 } else { self.soc.reg(status) };
        self.soc.set_reg(status, before | cause as u8);
        self.start();
    }
    /// All registers as after a reset, all pads let go.
    fn enter_reset(&mut self) {
        let soc = &mut self.soc;
        let kept = soc.reg(soc.chip.address("MCUSR"));
        soc.ports.floating = true;
        soc.wake_up();
        soc.regs.fill(0);
        // the only register among those kept there that does not start at 0: the PLL is set to 48 MHz
        if let Some(register) = soc.chip.register("PLLFRQ") {
            soc.regs[usize::from(register.address)] = 4;
        }
        soc.set_reg(soc.chip.address("MCUSR"), kept);
        soc.vectors = 0;
        soc.stalled = 0;
        soc.twi_reset();
        soc.spi_reset();
        soc.usi_reset();
        soc.usb_reset();
        soc.usarts_reset();
        soc.timers_reset();
        soc.adc_reset();
        soc.nonvolatile_reset();
        soc.ports_digital();
        soc.relist_all();
        soc.timers_schedule();
        soc.ports_apply();
    }
    /// Looks for the clock that the fuses choose, and starts it.
    fn start(&mut self) {
        self.apply_fuses();
        let clocking = self.soc.power.clocking;
        let hz = match clocking.source {
            ClockSource::Internal(hz) => Some(hz),
            ClockSource::Crystal => self.crystal().map(|hz| hz.round() as u64),
            ClockSource::External => {
                self.crystal_pin.and_then(|pin| self.soc.fabric.clock(pin)).map(|clock| clock.hz().round() as u64)
            }
            ClockSource::Reserved => None,
        };
        let Some(hz) = hz.filter(|hz| *hz > 0) else {
            if self.held != Held::NoClock {
                let what = match clocking.source {
                    ClockSource::Crystal => "a crystal, but there is none between XTAL1 and XTAL2",
                    ClockSource::External => "a clock at XTAL1, but nothing drives that pin",
                    _ => "a clock that this chip does not have",
                };
                let [low, ..] = self.soc.nonvolatile.fuses;
                self.hold(
                    Held::NoClock,
                    Severity::Error,
                    Kind::Silent,
                    "clock",
                    &format!("the fuses (low byte {low:02X}) ask for {what}, so it does not start"),
                );
            }
            return;
        };
        self.soc.power.oscillator = hz;
        let divided = self.soc.nonvolatile.is_programmed(&self.soc.chip, "CKDIV8");
        self.soc.preset_prescaler(if divided { 3 } else { 0 });
        self.soc.now = self.soc.now.max(self.cpu.cycles());
        self.soc.set_clock(self.soc.cpu_hz());
        let watch = self
            .soc
            .chip
            .pad("TC2.TOSC1")
            .and_then(|(port, bit)| self.soc.fabric.pin_of(self.soc.part, &format!("P{port}{bit}")));
        let watch = watch.filter(|pin| Some(*pin) != self.crystal_pin || matches!(clocking.source, ClockSource::Internal(_)));
        let crystal = watch.and_then(|pin| self.soc.fabric.crystal_hz(pin)).unwrap_or(0.0);
        self.soc.set_watch_crystal(crystal.round() as u64);
        let cycles = (clocking.cycles + 14) * 1_000_000_000 / hz;
        self.held = Held::Starting(self.now() + clocking.delay + cycles);
    }
    fn begin(&mut self) {
        let part = self.soc.part;
        self.soc.fabric.loads(part, false);
        if self.firmware.is_none() && self.flash.words().iter().all(|word| *word == 0xFFFF) {
            self.hold(Held::Empty, Severity::Warning, Kind::Program, "program", "it has no program, so it does nothing");
            return;
        }
        self.held = Held::Running;
        let soc = &mut self.soc;
        soc.ports.floating = false;
        soc.ports_look();
        soc.ports_apply();
        soc.timers_reset();
        soc.watchdog_reset();
        soc.relist_all();
        soc.ports_enable();
        if let Some(register) = soc.chip.register("OSCCAL") {
            let address = register.address;
            soc.set_reg(address, 0x80); // a byte of the factory; every chip has another
        }
        let status = self.soc.reg(self.soc.chip.address("MCUSR"));
        self.begin_again(status & Cause::External as u8 != 0);
        self.check_speed();
    }
    /// The core starts at address 0, or in the boot section if BOOTRST says so, or after a reset by its pin if the pin HWB is low and
    /// HWBE lets that count (Atmel-7766 section 27.5).
    fn begin_again(&mut self, by_pin: bool) {
        let soc = &self.soc;
        let is_programmed = |name: &str| soc.nonvolatile.is_programmed(&soc.chip, name);
        let asked = || {
            let pin = soc.chip.pad("BOOT_LOAD.HWB").and_then(|(port, bit)| soc.fabric.pin_of(soc.part, &format!("P{port}{bit}")));
            pin.is_some_and(|pin| soc.fabric.level(pin) == Level::Low)
        };
        let boot = !soc.chip.boot.is_empty() && (is_programmed("BOOTRST") || by_pin && is_programmed("HWBE") && asked());
        self.cpu.skip_to(soc.now);
        self.cpu.reset(if boot { soc.power.boot_start } else { 0 });
        self.soc.is_astray = false;
    }
    /// A program that keeps restarting looks dead from outside; say so.
    fn check_restarts(&mut self) {
        if self.soc.is_astray {
            return;
        }
        let now = self.now();
        self.restarts.rotate_left(1);
        self.restarts[RESTARTS - 1] = Some(now);
        if let Some(first) = self.restarts[0].filter(|first| now - first < RESTART_WINDOW) {
            let name = self.soc.name.clone();
            let seconds = (now - first) as f64 / 1e9;
            self.soc.fabric.report(Severity::Error, Kind::Program, &[&name, "restarts"], || {
                format!("the program of {name} restarted {RESTARTS} times in {seconds:.1} s because its watchdog expires: it never gets going")
            });
        }
    }
    fn hold(&mut self, held: Held, severity: Severity, kind: Kind, about: &str, message: &str) {
        self.held = held;
        let name = self.soc.name.clone();
        self.soc.fabric.report(severity, kind, &[&name, about], || format!("{name}: {message}"));
    }

    // ---- supply ------------------------------------------------------------------------------------------
    /// Volts between VCC and GND, the worst of all pads. A pad that is not connected does not count.
    fn supply(&self) -> Option<f64> {
        let volts = |pins: &[PinId]| pins.iter().filter_map(|pin| self.soc.fabric.volts(*pin)).collect::<Vec<_>>();
        let top = volts(&self.supplies).into_iter().reduce(f64::min)?;
        Some(top - volts(&self.grounds).into_iter().reduce(f64::max)?)
    }
    /// Table "Speed Grades": the highest clock at this supply.
    fn allowed_megahertz(&self, volts: f64) -> Option<f64> {
        let (first, last) = (self.speed.first()?, self.speed.last()?);
        if volts <= first[0] {
            return Some(first[1]);
        }
        let pair = self.speed.windows(2).find(|pair| volts <= pair[1][0]);
        Some(
            pair.map_or(last[1], |pair| {
                pair[0][1] + (volts - pair[0][0]) / (pair[1][0] - pair[0][0]) * (pair[1][1] - pair[0][1])
            }),
        )
    }
    fn check_speed(&mut self) {
        let Some(volts) = self.vcc else { return };
        let megahertz = self.soc.clock.hz() as f64 / 1e6;
        if let Some(allowed) = self.allowed_megahertz(volts).filter(|allowed| megahertz > allowed * 1.02) {
            let name = self.soc.name.clone();
            self.soc.fabric.report(Severity::Warning, Kind::Limits, &[&name, "clock"], || {
                format!(
                    "{name} runs at {megahertz:.1} MHz with {volts:.2} V; at that supply its datasheet allows {allowed:.1} MHz"
                )
            });
        }
    }

    /// Supply and reset pin. Decides whether the core may run.
    fn check_board(&mut self) {
        self.regulate();
        let volts = self.supply();
        self.vcc = volts;
        let now = self.now();
        let vcc = volts.unwrap_or(0.0);
        if vcc < POWER_ON_VOLTS {
            if self.held != Held::NoPower {
                self.power_lost();
            }
            return;
        }
        if vcc > VCC_MAX {
            let name = self.soc.name.clone();
            self.soc.fabric.report(Severity::Error, Kind::Limits, &[&name, "VCC"], || {
                format!("{name} gets {vcc:.2} V; more than {VCC_MAX} V destroys it")
            });
        }
        self.soc.set_vcc(vcc);
        if let Some(pin) = self.reset_pin {
            self.soc.fabric.set_thresholds(pin, 0.3 * vcc, 0.6 * vcc);
            if self.held == Held::NoPower {
                self.soc.fabric.drive(pin, vcc, RESET_PULL_OHMS);
                self.soc.pump();
            }
        }
        let level = self.soc.nonvolatile.fuse(&self.soc.chip, "BODLEVEL");
        let brown_out = self.soc.chip.bod.iter().find(|(value, _)| *value == level).map(|(_, volts)| *volts);
        if let Some(limit) = brown_out {
            let limit = if matches!(self.held, Held::BrownOut | Held::NoPower) { limit + HYSTERESIS } else { limit };
            if vcc < limit {
                if !matches!(self.held, Held::BrownOut | Held::NoPower) {
                    self.resets[2] += 1;
                    self.enter_reset();
                    self.soc.set_reg(
                        self.soc.chip.address("MCUSR"),
                        self.soc.reg(self.soc.chip.address("MCUSR")) | Cause::BrownOut as u8,
                    );
                }
                if self.held != Held::NoPower {
                    self.held = Held::BrownOut;
                }
                return;
            }
        }
        let low = self.reset_pin.is_some_and(|pin| self.soc.fabric.level(pin) == Level::Low);
        self.low_since = low.then(|| self.low_since.unwrap_or(now));
        match self.held {
            Held::NoPower | Held::BrownOut if low => self.held = Held::ResetPin,
            Held::NoPower => self.reset(Cause::PowerOn),
            Held::BrownOut => self.start(),
            Held::ResetPin if !low => self.reset(Cause::External),
            Held::ResetPin => {}
            _ if low => {
                let since = self.low_since.unwrap_or(now);
                if now >= since + RESET_PULSE {
                    self.enter_reset();
                    self.held = Held::ResetPin;
                } else {
                    self.check_at = since + RESET_PULSE;
                }
            }
            Held::Starting(at) if at <= now => self.begin(),
            Held::NoClock => self.start(),
            Held::Starting(_) | Held::Running | Held::Empty => {}
        }
        if let Held::Starting(at) = self.held {
            self.check_at = self.check_at.min(at);
        }
        if self.low_since.is_some_and(|since| now - since >= PATIENCE) {
            let name = self.soc.name.clone();
            self.soc.fabric.report(Severity::Error, Kind::Silent, &[&name, "RESET"], || {
                format!("{name}: RESET is low, so the chip does not run")
            });
        }
        self.meter_supply();
        self.check_cable();
    }
    /// The host sees the chip when D+ and D- arrive at the right pins of its port and it is switched on. Its pull-downs tell a plugged
    /// cable from an open one.
    fn check_cable(&mut self) {
        if self.soc.usb.is_none() {
            return;
        }
        let (board, part) = (&self.soc.fabric, self.soc.part);
        let plugged = [("D+", "DP"), ("D-", "DM")].into_iter().all(|(pin, role)| {
            let host = board.pin_of(part, pin).and_then(|pin| board.linked_pin(pin, "UsbHost", role));
            host.is_some_and(|pin| board.level(pin) == Level::Low)
        });
        // chips without that pin take it for granted
        let vbus = board.pin_of(part, "VBUS").is_none_or(|pin| board.volts(pin).is_some_and(|volts| volts > VBUS_VOLTS));
        self.soc.usb_connect(plugged, vbus);
        self.check_regulator();
    }
    /// UCAP is the output of the regulator for the USB pads and needs 1 uF (Atmel-7766 section 2.2.12), unless it is tied to the supply on
    /// boards with 3.3 V.
    fn check_regulator(&mut self) {
        let (board, part) = (&self.soc.fabric, self.soc.part);
        let (Some(pin), Some(supply)) = (board.pin_of(part, "UCAP"), board.pin_of(part, "UVCC")) else { return };
        let is_tied = board.net_of(pin).is_some() && board.net_of(pin) == board.net_of(supply);
        if is_tied || !self.soc.usb.as_ref().is_some_and(crate::usb::Usb::wants_bus) || board.capacitance_to_ground(pin) > 0.4e-6
        {
            return;
        }
        // the engine says it too if the entry of the chip asks for one: the same key, so that it is said once
        let (name, place) = (self.soc.name.clone(), board.place_of(pin));
        self.soc.fabric.report(Severity::Warning, Kind::Power, &[&name, &place, board::needs::CAPACITOR], || {
            format!("UCAP of {name} has no capacitor of 1 uF to ground, which the regulator of its USB port needs")
        });
    }

    fn meter_supply(&mut self) {
        let now = self.now();
        if now < self.meter_at {
            return;
        }
        self.meter_at = now + METER_WINDOW;
        let before = std::mem::replace(&mut self.metered, [self.cpu.cycles(), self.cpu.slept()]);
        let [ran, slept] = [0, 1].map(|n| self.metered[n].saturating_sub(before[n]) as f64);
        let asleep = if ran > 0.0 { (slept / ran).min(1.0) } else { 0.0 };
        let deep = self.soc.power.sleep == Sleep::Down;
        let (idle, down) = match self.held {
            Held::Running if deep => (0.0, asleep),
            Held::Running => (asleep, 0.0),
            _ => (0.0, 1.0),
        };
        let volts = self.vcc.unwrap_or(0.0);
        if let (Some(amps), Some(pin)) = (self.meter.change(self.soc.clock.hz(), volts, idle, down), self.supplies.first()) {
            self.soc.fabric.load(*pin, amps);
        }
    }
    fn power_lost(&mut self) {
        self.held = Held::NoPower;
        self.meter.amps = 0.0;
        for pin in self.supplies.clone() {
            self.soc.fabric.load(pin, 0.0);
        }
        if let Some(pin) = self.reset_pin {
            self.soc.fabric.release(pin);
        }
        self.enter_reset();
        self.soc.set_vcc(0.0);
        self.cpu.forget(|| 0);
        self.resets = [0; 4];
        self.restarts = [None; RESTARTS];
        self.low_since = None;
    }
}

impl Processor for Avr8 {
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String> {
        self.with(board, |chip| chip.run(until));
        Ok(())
    }
    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        let now = self.now();
        self.soc.usb.as_mut().map(|usb| usb.at(now))
    }
    /// Flash, EEPROM, fuses and lock bits, in one ELF file.
    fn flash(&mut self) -> Option<&[u8]> {
        let kept = &mut self.soc.nonvolatile;
        if std::mem::take(&mut kept.changed) {
            self.image = crate::firmware::image(self.flash.words(), &kept.eeprom, kept.fuses, kept.lock);
        }
        Some(&self.image)
    }
    fn status(&self) -> Value {
        let state = match self.held {
            Held::Running => match self.soc.power.sleep {
                Sleep::Awake => "running",
                Sleep::Idle => "idle",
                Sleep::Quiet => "in ADC noise reduction",
                Sleep::Down => "in power-down",
                Sleep::Standby => "in standby",
            },
            Held::NoPower => "no power",
            Held::BrownOut => "held by the brown-out detector",
            Held::ResetPin => "held in reset",
            Held::Starting(_) => "starting",
            Held::NoClock => "no clock",
            Held::Empty => "empty",
        };
        let [low, high, extended] = self.soc.nonvolatile.fuses;
        let resets: serde_json::Map<String, Value> = ["PowerOn", "Pin", "BrownOut", "Watchdog"]
            .iter()
            .zip(self.resets)
            .filter(|(_, count)| *count > 0)
            .map(|(name, count)| ((*name).to_owned(), json!(count)))
            .collect();
        json!({
            "name": self.soc.name,
            "chip": self.soc.chip.name,
            "firmware": self.firmware,
            "state": state,
            "vcc": self.vcc,
            "time_ns": self.now(),
            "clock_hz": self.soc.clock.hz(),
            "cycles": self.cpu.cycles(),
            "pc": self.cpu.pc() * 2,
            "sp": self.cpu.sp(),
            "sreg": self.cpu.sreg(),
            "registers": self.cpu.data()[..32],
            "resets": resets,
            "fuses": { "low": format!("{low:02X}"), "high": format!("{high:02X}"), "extended": format!("{extended:02X}"),
                "lock": format!("{:02X}", self.soc.nonvolatile.lock), "from": self.fuses_from },
            "pages_written": self.soc.nonvolatile.pages,
            "pins": self.soc.describe_pads(),
            "usb": self.soc.usb.as_ref().map(|usb| json!({ "configured": usb.is_configured() })),
        })
    }
}

#[cfg(test)]
impl Avr8 {
    pub fn data(&self) -> &[u8; 0x1_0000] {
        self.cpu.data()
    }
    pub fn flash(&self) -> &Flash {
        &self.flash
    }
}
