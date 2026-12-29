//! An RP2040 on a board: supplies, the RUN pin, the crystal, the turns of the two cores, resets and sleep.
use crate::clocks;
use crate::gpio::{PADS, QSPI};
use crate::nor::Nor;
use crate::soc::{Other, Soc};
use crate::system::{RESTART, System};
use crate::time::NEVER;
use crate::xip;
use board::{Fabric, Kind, Level, Ns, PartId, PartSpec, PinId, Processor, Severity, UsbFunction};
use cortexm::{Cpu, Cycles, Identity, Memory, Region, Stop, V6m};
use serde_json::{Value, json};
use std::path::Path;

/// How often supplies and pins that rarely change are looked at.
const HOUSEKEEPING: Ns = 500_000;
/// A button, a supervisor or a programmer holds a chip in reset for less than this. Whatever does so for longer keeps it from working.
const PATIENCE: Ns = 500_000_000;
/// Longest stretch in which one core does not see what the other writes to memory. On the bus they are always in order.
const SHARED_TURN: Cycles = 250;
const LONE_TURN: Cycles = 20_000;

/// Supplies (table 650): IOVDD works from 1.62 V on, nothing survives more than 3.63 V.
const IO_MIN: f64 = 1.62;
const IO_MAX: f64 = 3.63;
const ROM_END: u32 = 0x4000;
/// The brown-out detector resets the chip when DVDD falls below 0.86 V (2.12.3), and it starts above 0.957 V (2.12.2).
const CORE_START: f64 = 0.957;
const CORE_STOP: f64 = 0.86;
const CORE_MAX: f64 = 1.21;
/// The regulator gives up to 100 mA (2.10.7) and drops a little under load.
const REGULATOR_OHMS: f64 = 0.3;
/// Pull-up of RUN: 50 to 80 kOhm, as on the other pins.
const RUN_OHMS: f64 = 65e3;
/// The clock at which `run_ma` was measured: that of the ROM.
const RUN_MHZ: f64 = 48.0;
/// From a good supply to the first instruction: the power-on state machine, about a millisecond (2.13.2).
const START: Ns = 1_000_000;

/// So many restarts in so much time are no accident.
const RESTARTS: usize = 6;
const RESTART_WINDOW: Ns = 10_000_000_000;

/// The mask ROM, version 2, from https://github.com/raspberrypi/pico-bootrom-rp2040 (BSD 3-Clause, Raspberry Pi (Trading) Ltd.;
/// the licence is in `rom/LICENSE.TXT`).
const ROM: &[u8] = include_bytes!("../rom/b2.bin");

/// Of 32 interrupts the chip uses 26; the SDK raises the rest from software (2.3.2).
const CORE: Identity = Identity { interrupts: 32, device_id: 0 };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Running,
    NoPower,
    /// RUN is low.
    Reset,
    /// Supplied, and running from this moment on.
    Starting(Ns),
}

pub struct Rp2040 {
    cores: [Option<Box<Other>>; 2],
    mem: Memory,
    soc: Soc,
    held: Held,
    /// In DORMANT, and since when.
    dormant: bool,
    /// The end of the last turn, up to which both cores have run.
    turned: Cycles,
    supplies: Vec<PinId>,
    grounds: Vec<PinId>,
    core_supplies: Vec<PinId>,
    regulator: [Option<PinId>; 2],
    run: Option<PinId>,
    crystal: Option<PinId>,
    vdd: Option<f64>,
    check_at: Ns,
    /// RUN has been low since then.
    low_since: Option<Ns>,
    firmware: Option<String>,
    lockup: Option<String>,
    resets: u32,
    /// The boot ROM waits at USB for a program, as it does with BOOTSEL held down. How many resets there had been when it began to.
    loader: Option<u32>,
    /// The pull-up of USB, at the last look.
    on_usb: bool,
    restarts: [Option<Ns>; RESTARTS],
    /// Supply current in milliamperes, from the library entry: running at `RUN_MHZ`, with the clocks off, and dormant.
    current: [f64; 3],
    amps: f64,
}

fn memory() -> Memory {
    let ram = |base: u32, size: usize| Region { base, data: vec![0; size], writable: true };
    Memory::new(vec![
        Region { base: 0, data: ROM.to_vec(), writable: false },
        // SRAM0 to 3, striped, then SRAM4 and SRAM5 (2.6.2)
        ram(0x2000_0000, 0x4_2000),
        // the memory of the cache, which is RAM while the cache is off
        ram(0x1500_0000, 0x4000),
    ])
}

/// The chip has no flash of its own, so its program goes into the memory whose select line is at QSPI_SS.
fn load_flash(board: &mut Fabric, part: PartId, file: &Path) -> Result<(), String> {
    let select = board.pin_of(part, "QSPI_SS").filter(|pin| board.net_of(*pin).is_some());
    let at = select.map(|pin| board.parts_at(pin)).unwrap_or_default();
    for other in at {
        let name = board.part_name(other).to_owned();
        if let Some(memory) = board.contents(&name) {
            return kit::image::place(file, memory, 0).map_err(|why| format!("{name}: {why}"));
        }
    }
    let name = board.part_name(part).to_owned();
    board.report(Severity::Error, Kind::Program, &[&name, "flash"], || {
        format!("{name} has no program: no flash chip is at its QSPI pins that {} could go into", file.display())
    });
    Ok(())
}

impl Rp2040 {
    pub fn new(board: &mut Box<Fabric>, part: PartId, spec: &PartSpec, program: Option<&Path>) -> Result<Self, String> {
        // the board is only lent; until then the chip has an empty one
        let name = spec.reference.clone();
        let empty = Fabric::new(&board::BoardSpec::default(), |_| None)?;
        let mut soc = Soc::new(Box::new(empty), part, name.clone());
        for (pad, pin) in soc.gpio.pins.iter_mut().take(30).enumerate() {
            *pin = board.pin_of(part, &format!("GPIO{pad}"));
        }
        for (line, role) in ["QSPI_SCLK", "QSPI_SS", "QSPI_SD0", "QSPI_SD1", "QSPI_SD2", "QSPI_SD3"].into_iter().enumerate() {
            soc.gpio.pins[QSPI + line] = board.pin_of(part, role);
        }
        soc.usb_pins = ["USB_DM", "USB_DP"].map(|role| board.pin_of(part, role));
        soc.adc_supply = board.pin_of(part, "ADC_AVDD");
        let inside = (spec.param_f64("flash_kb", 0.0).max(0.0) as usize) << 10;
        let mut mem = memory();
        let mut firmware = None;
        if let Some(file) = program {
            if inside == 0 {
                load_flash(board, part, file)?;
            }
            firmware =
                Some(file.file_name().map_or_else(|| file.display().to_string(), |name| name.to_string_lossy().into_owned()));
        }
        if inside > 0 {
            let mut flash = vec![0xFF; inside];
            if let Some(file) = program {
                kit::image::place(file, &mut flash, 0)?;
            }
            soc.nor = Some(Nor::new(flash, u64::from(spec.param_f64("seed", 1.0) as u32)));
        }
        soc.xip.set_size(&mut mem, if inside > 0 { inside } else { 16 << 20 });
        let all = |role: &str| board.pins_of(part, role);
        let core = |index| Some(Box::new(Other { cpu: Cpu::of(CORE), index, stop: None }));
        let mut chip = Self {
            cores: [core(0), core(1)],
            mem,
            soc,
            held: Held::NoPower,
            dormant: false,
            turned: 0,
            supplies: all("IOVDD"),
            grounds: all("GND"),
            core_supplies: all("DVDD"),
            regulator: ["VREG_VIN", "VREG_VOUT"].map(|role| board.pin_of(part, role)),
            run: board.pin_of(part, "RUN"),
            crystal: board.pin_of(part, "XIN"),
            vdd: None,
            check_at: 0,
            low_since: None,
            firmware,
            lockup: None,
            resets: 0,
            loader: None,
            on_usb: false,
            restarts: [None; RESTARTS],
            current: ["run_ma", "sleep_ma", "dormant_ma"].map(|key| spec.param_f64(key, 0.0)),
            amps: 0.0,
        };
        for pin in (0..PADS).filter_map(|pad| chip.soc.gpio.pins[pad]) {
            board.limit_volts(pin, -0.5, IO_MAX + 0.5);
        }
        chip.with(board, Self::check_board);
        Ok(chip)
    }

    /// The board belongs to the chip for the length of a call, so that peripherals reach it without a detour.
    fn with<R>(&mut self, board: &mut Box<Fabric>, work: impl FnOnce(&mut Self) -> R) -> R {
        board::lend(self, board, |chip| &mut chip.soc.fabric, work)
    }

    pub fn now(&self) -> Ns {
        self.soc.line.ns(self.soc.now)
    }
    pub fn memory(&self) -> &Memory {
        &self.mem
    }
    pub fn cpu(&self, core: usize) -> Option<&Cpu<V6m>> {
        self.cores[core & 1].as_ref().map(|core| &core.cpu)
    }
    /// A register, for tests and debugging. Reading may have an effect, as for a debugger.
    pub fn peripheral(&mut self, address: u32) -> Option<u32> {
        self.soc.look(&mut self.mem, address)
    }
    pub fn resets(&self) -> u32 {
        self.resets
    }

    fn go(&mut self, end: Ns) -> Result<(), String> {
        // whatever the outside or other processors did to the board or the USB port since the last call
        self.soc.pump();
        if std::mem::take(&mut self.soc.usb.touched) {
            self.soc.usb_changed();
        }
        loop {
            let now = self.now();
            if now >= end {
                break;
            }
            if now >= self.check_at {
                self.check_board();
                self.check_at = now + HOUSEKEEPING;
            }
            let until = end.min(self.check_at);
            if self.held != Held::Running || self.dormant || self.lockup.is_some() || self.soc.clocks.complaint.is_some() {
                self.pass(until);
            } else {
                self.run_cores(self.soc.line.cycle(until));
            }
            self.after();
        }
        self.lockup.clone().map_or(Ok(()), Err)
    }

    /// Time goes by for the board, but not for the chip.
    fn pass(&mut self, until: Ns) {
        let soc = &mut self.soc;
        while soc.line.ns(soc.now) < until {
            let next = soc.fabric.next_event().unwrap_or(until).clamp(soc.line.ns(soc.now) + 1, until);
            soc.line.resume(soc.now, next);
            soc.fabric.advance_to(next);
            soc.pump();
            if self.dormant && soc.gpio.irq(2, false) {
                self.dormant = false;
                // the calendar was made for a clock that ran
                soc.wake_up();
                break;
            }
        }
    }

    /// Requests that end a turn.
    fn after(&mut self) {
        if std::mem::take(&mut self.soc.wants_sleep) {
            self.dormant = true;
        }
        if std::mem::take(&mut self.soc.wants_reset) {
            self.bite();
        }
        for core in 0..2 {
            if std::mem::take(&mut self.soc.system.restarts[core]) {
                self.reset_core(core);
            }
            let Some(stop) = self.cores[core].as_mut().and_then(|core| core.stop.take()) else { continue };
            match stop {
                // SYSRESETREQ resets the core that asked, nothing else (2.4.2.9)
                Stop::ResetRequested => {
                    self.reset_core(core);
                    if core == 0 {
                        self.count_restart("its program asked for it");
                    }
                }
                Stop::Deadline | Stop::Held { .. } | Stop::Breakpoint { .. } => {}
                Stop::Lockup { pc, reason } => self.lock_up(core, pc, &reason),
            }
        }
        if let Some(why) = self.soc.clocks.complaint {
            self.soc.fail("clock", &format!("{why}: it stands still"));
        }
    }

    fn run_cores(&mut self, until: Cycles) {
        let soc = &mut self.soc;
        soc.settle_lines();
        let start = soc.now;
        let off = [soc.system.is_off(0), soc.system.is_off(1)];
        let mut asleep = off;
        for (index, core) in self.cores.iter_mut().enumerate() {
            let Some(core) = core else { continue };
            core.cpu.set_reference(soc.reference.max(1), 0);
            // The last access of the turn before may have been a cycle or two after its end; that costs the other core nothing.
            if off[index] || core.cpu.cycles() < self.turned {
                core.cpu.stall(start);
            }
            asleep[index] |= core.cpu.is_waiting() && soc.events[index].is_none();
        }
        let turn = match asleep {
            [false, false] => {
                let idling = self.cores.iter().flatten().all(|core| core.cpu.is_idling());
                // what an interrupt sets going is seen by the other one as soon as ever
                if idling {
                    (start + LONE_TURN).min(soc.loud().max(start).saturating_add(SHARED_TURN))
                } else {
                    start + SHARED_TURN
                }
            }
            // nothing but an event of the calendar or a SysTick wakes them
            [true, true] => NEVER,
            _ => start + LONE_TURN,
        };
        let target = until.min(turn).max(start + 1);
        // nothing happens at all
        let sleeps = |core: &Other| off[core.index] || core.sleeps(soc, target);
        if asleep == [true, true] && soc.earliest() > target && self.cores.iter().flatten().all(|core| sleeps(core)) {
            self.cores.iter_mut().flatten().filter(|core| !off[core.index]).for_each(|core| core.cpu.sleep_until(target));
            (soc.now, self.turned) = (target, target);
            soc.line.follow(target);
            return;
        }
        // the one that sleeps goes second, because it has nothing to do before the other one calls it
        let first = usize::from(asleep[0] && !asleep[1]);
        let second = first ^ 1;
        let Some(mut runner) = self.cores[first].take() else { return };
        soc.seat(if off[second] { None } else { self.cores[second].take() });
        soc.core = first;
        if !off[first] {
            runner.go(&mut self.mem, soc, target);
        }
        // a reset or a sleep ended the turn early
        let reached = if soc.wants_reset || soc.wants_sleep { soc.now.max(start + 1) } else { target };
        if let Some(mut other) = soc.unseat() {
            if other.stop.is_none() && other.cpu.cycles() < reached {
                soc.core = second;
                other.go(&mut self.mem, soc, reached);
            }
            self.cores[second] = Some(other);
        }
        self.cores[first] = Some(runner);
        soc.sync(&mut self.mem, reached);
        self.turned = reached;
        soc.line.follow(soc.now);
    }

    fn reset_core(&mut self, core: usize) {
        let now = self.soc.now;
        if let Some(core) = &mut self.cores[core] {
            core.cpu.reset(&self.mem);
            core.cpu.stall(now + RESTART);
            core.stop = None;
        }
    }

    /// The watchdog: which blocks it resets the firmware has chosen (4.7, 2.13.4).
    fn bite(&mut self) {
        let reason = self.soc.watchdog.reason;
        let (blocks, cores) = self.soc.system.watchdog_blocks();
        let all = blocks == System::ALL_BLOCKS;
        if all {
            // clk_ref and clk_sys go back to the ring oscillator with the state machine
            self.soc.power_up(&mut self.mem);
        } else {
            self.soc.reset_blocks(blocks);
            self.soc.watchdog_stop();
        }
        self.soc.watchdog.reason = reason;
        if cores || all {
            self.reset_core(0);
            self.reset_core(1);
        }
        self.lockup = None;
        self.count_restart(if reason == 1 { "its watchdog was not fed" } else { "its program asked the watchdog for it" });
    }

    fn count_restart(&mut self, why: &str) {
        self.resets += 1;
        let now = self.now();
        self.restarts.rotate_left(1);
        self.restarts[RESTARTS - 1] = Some(now);
        if let Some(first) = self.restarts[0].filter(|first| now - first < RESTART_WINDOW) {
            let name = self.soc.name.clone();
            self.soc.fabric.report(Severity::Error, Kind::Program, &[&name, "restarts"], || {
                let seconds = (now - first) as f64 / 1e9;
                format!("{name} restarted {RESTARTS} times in {seconds:.1} s ({why}): its firmware never gets going")
            });
        }
    }

    fn lock_up(&mut self, core: usize, pc: u32, reason: &str) {
        let reason = format!("core {core} locked up at {pc:#010x}: {reason}");
        let name = self.soc.name.clone();
        self.soc.fabric.report(Severity::Error, Kind::Program, &[&name, "lock-up"], || format!("{name}: {reason}"));
        self.lockup = Some(reason);
    }

    // ---- supplies and pins that are looked at now and then -------------------------------------------------------------------------

    fn worst(&self, pins: &[PinId], pick: fn(f64, f64) -> f64) -> Option<f64> {
        let volts = pins.iter().map(|pin| self.soc.fabric.volts(*pin)).collect::<Option<Vec<_>>>()?;
        volts.into_iter().reduce(pick)
    }

    fn report(&mut self, severity: Severity, kind: Kind, pin: &str, text: &str) {
        let name = self.soc.name.clone();
        self.soc.fabric.report(severity, kind, &[&name, pin], || format!("{name}: {text}"));
    }

    fn check_board(&mut self) {
        let ground = self.worst(&self.grounds, f64::max).unwrap_or(0.0);
        let io = self.worst(&self.supplies, f64::min).map(|volts| volts - ground);
        if let Some(volts) = io.filter(|volts| *volts > IO_MAX) {
            self.report(
                Severity::Error,
                Kind::Limits,
                "IOVDD",
                &format!("IOVDD has {volts:.2} V; more than {IO_MAX} V destroys the chip"),
            );
        }
        let powered = io.filter(|volts| (IO_MIN..=IO_MAX).contains(volts));
        // the regulator makes the core voltage from VREG_VIN
        if let [Some(input), Some(output)] = self.regulator {
            let feed = self.soc.fabric.volts(input).unwrap_or(0.0) - ground;
            if feed >= 1.63 {
                self.soc.fabric.drive(output, self.soc.system.volts() + ground, REGULATOR_OHMS);
            } else {
                self.soc.fabric.release(output);
            }
        }
        // a module has its core supply inside
        let core = if self.core_supplies.is_empty() {
            Some(1.1)
        } else {
            // the brown-out detector looks at this one all the time, and sees a dip between two looks of this program
            let fabric = &mut self.soc.fabric;
            let volts = self.core_supplies.iter().map(|pin| fabric.lowest_volts(*pin)).collect::<Option<Vec<_>>>();
            volts.and_then(|volts| volts.into_iter().reduce(f64::min)).map(|volts| volts - ground)
        };
        if let Some(volts) = core.filter(|volts| *volts > CORE_MAX) {
            self.report(
                Severity::Error,
                Kind::Limits,
                "DVDD",
                &format!("DVDD has {volts:.2} V; the core works with 1.1 V and stands no more than {CORE_MAX} V"),
            );
        }
        let core_works = core.is_some_and(|volts| volts >= if self.held == Held::NoPower { CORE_START } else { CORE_STOP });
        if powered.is_some() && !core_works {
            let volts = core.unwrap_or(0.0);
            self.report(
                Severity::Error,
                Kind::Power,
                "DVDD",
                &format!("DVDD has {volts:.2} V instead of 1.1 V, so the core does not run"),
            );
        }
        if powered != self.vdd {
            self.vdd = powered;
            self.soc.gpio_supply(powered.unwrap_or(0.0));
            self.soc.usb_pads();
            if let Some(pin) = self.run {
                match powered {
                    Some(volts) => self.soc.fabric.drive(pin, volts, RUN_OHMS),
                    None => self.soc.fabric.release(pin),
                }
            }
        }
        if powered.is_none() || !core_works {
            if self.held != Held::NoPower {
                self.held = Held::NoPower;
                (self.lockup, self.dormant, self.restarts, self.resets) = (None, false, [None; RESTARTS], 0);
            }
            self.low_since = None;
            return self.draw();
        }
        let run_is_low = self.run.is_some_and(|pin| self.soc.fabric.level(pin) == Level::Low);
        let now = self.now();
        self.low_since = run_is_low.then(|| self.low_since.unwrap_or(now));
        if self.low_since.is_some_and(|since| now - since >= PATIENCE) {
            self.report(Severity::Error, Kind::Silent, "RUN", "RUN is low, so the chip does not run");
        }
        match self.held {
            _ if run_is_low => {
                if self.held != Held::Reset {
                    self.held = Held::Reset;
                    self.lockup = None;
                    self.soc.power_up(&mut self.mem); // all pins are inputs meanwhile
                }
            }
            Held::NoPower | Held::Reset => {
                self.start(self.held == Held::Reset);
                self.held = Held::Starting(self.now() + START);
            }
            Held::Starting(at) if at <= self.now() => {
                self.held = Held::Running;
                self.reset_core(0);
                self.reset_core(1);
                self.soc.wake_up();
            }
            Held::Starting(_) | Held::Running => {}
        }
        self.draw();
    }

    /// Only the boot ROM shows a USB device while the program counter is inside it. It ends with a reset, by the watchdog or by hand.
    fn look_for_loader(&mut self, board: &mut Fabric) {
        if let Some(resets) = self.loader {
            if self.resets != resets || !matches!(self.held, Held::Running) {
                self.loader = None;
                board.loads(self.soc.part, false);
            }
        } else if self.soc.usb.is_up() != self.on_usb {
            self.on_usb = !self.on_usb;
            if self.on_usb && self.cpu(0).is_some_and(|cpu| cpu.pc() < ROM_END) {
                self.loader = Some(self.resets);
                board.loads(self.soc.part, true);
            }
        }
    }

    /// Out of a reset by RUN or by the supply.
    fn start(&mut self, run_pin: bool) {
        self.soc.watchdog = crate::timer::Watchdog::new();
        self.soc.clocks.crystal = self.crystal.map_or(Some(12e6), |pin| self.soc.fabric.crystal_hz(pin));
        self.dormant = false;
        self.soc.power_up(&mut self.mem);
        self.soc.system.say_why(run_pin);
    }

    /// What the chip takes from its supply: into the regulator, from there to the core.
    fn draw(&mut self) {
        let mhz = if self.held == Held::Running && !self.dormant { self.soc.clocks.hz(clocks::SYS) / 1e6 } else { 0.0 };
        let [run, sleep, dormant] = self.current;
        let on = self.vdd.is_some();
        // a straight line through the two figures: what switches takes current with every clock
        let amps = match on {
            false => 0.0,
            true if self.dormant => dormant / 1e3,
            true => (sleep + (run - sleep) * mhz / RUN_MHZ) / 1e3,
        };
        if (amps - self.amps).abs() > 0.02 * self.amps.max(1e-4) || (amps == 0.0) != (self.amps == 0.0) {
            self.amps = amps;
            if let Some(pin) = self.regulator[0].or_else(|| self.supplies.first().copied()) {
                self.soc.fabric.load(pin, amps);
            }
        }
    }
}

impl Processor for Rp2040 {
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String> {
        let result = self.with(board, |chip| chip.go(until));
        self.look_for_loader(board);
        result
    }

    fn status(&self) -> Value {
        let state = match self.held {
            _ if self.lockup.is_some() => "locked up",
            Held::NoPower => "no power",
            Held::Reset => "held in reset",
            Held::Starting(_) => "starting",
            Held::Running if self.dormant => "dormant",
            Held::Running if self.soc.clocks.complaint.is_some() => "no clock",
            Held::Running if self.loader.is_some() => "waiting for a program over USB",
            Held::Running => "running",
        };
        let cores = self.cores.iter().flatten().map(|core| {
            let cpu = &core.cpu;
            json!({ "pc": cpu.pc(), "waiting": cpu.is_waiting(), "cycles": cpu.cycles(), "instructions": cpu.instructions(), "last_fault": cpu.last_fault() })
        });
        json!({
            "name": self.soc.name,
            "firmware": self.firmware,
            "state": state,
            "lockup": self.lockup,
            "vdd": self.vdd,
            "supply_amps": self.amps,
            "time_ns": self.now(),
            "clock": self.soc.clocks.describe(),
            "cores": cores.collect::<Vec<_>>(),
            "instructions": self.cores.iter().flatten().map(|core| core.cpu.instructions()).sum::<u64>(),
            "resets": self.resets,
            "usb": self.soc.usb.status(),
            "in_rom": self.cpu(0).is_some_and(|cpu| cpu.pc() < ROM_END),
            "flash_window": format!("{:#010x}", xip::BASE),
            "pins": self.soc.gpio.describe(),
        })
    }

    fn flash(&mut self) -> Option<&[u8]> {
        self.soc.nor.as_ref().map(|nor| nor.bytes.as_slice())
    }

    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        let now = self.now();
        self.soc.usb_pins[0]?;
        Some(self.soc.usb.at(now))
    }
}

#[cfg(test)]
#[path = "chip_tests.rs"]
mod tests;
