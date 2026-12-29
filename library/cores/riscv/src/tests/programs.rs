//! Small programs, assembled with Espressif's toolchain (`.spike/esp32c3/progs.sh` has the sources).

use super::{Device, RAM, machine};
use crate::{Access, Bus, BusError, Config, Core, Cycles, Interrupts, Memory, Stop, Width};

#[rustfmt::skip]
mod code {
    pub const WAIT: &[u32] = &[
        0x1000_0537, 0x8985_414C, 0x461D_DDF5, 0x0000_A001,
    ];
    pub const ASK: &[u32] = &[
        0x1000_0537, 0x8000_3437, 0x4950_C90C, 0x4D14_FE7D, 0xDAFD_C014, 0xA001_461D,
    ];
    pub const SLEEP: &[u32] = &[
        0x0000_0297, 0x1002_8293, 0x9073_0285, 0x52FD_3052, 0x3042_9073, 0x3004_6073, 0x1050_0073, 0xBFED_0405, 0x0000_0013, 0x0000_0013,
        0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013,
        0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013,
        0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013,
        0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013,
        0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013,
        0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0000_0013, 0x0800_006F, 0x07C0_006F, 0x0780_006F, 0x0740_006F, 0x0700_006F, 0x06C0_006F,
        0x0680_006F, 0x0640_006F, 0x0600_006F, 0x05C0_006F, 0x0580_006F, 0x0540_006F, 0x0500_006F, 0x04C0_006F, 0x0480_006F, 0x0440_006F,
        0x0400_006F, 0x03C0_006F, 0x0380_006F, 0x0340_006F, 0x0300_006F, 0x02C0_006F, 0x0280_006F, 0x0240_006F, 0x0200_006F, 0x01C0_006F,
        0x0180_006F, 0x0140_006F, 0x0100_006F, 0x00C0_006F, 0x0080_006F, 0x0040_006F, 0x3420_24F3, 0x3000_2973, 0x1000_0537, 0x0073_C504,
        0x0013_3020,
    ];
    pub const USER: &[u32] = &[
        0x0000_0297, 0x0682_8293, 0x3052_9073, 0x2000_12B7, 0x9FF2_8293, 0x3B02_9073, 0x2000_02B7, 0x1FF2_8293, 0x3B12_9073, 0x8293_6289,
        0x9073_D1B2, 0x0297_3A02, 0x8293_0000, 0x9073_01C2, 0x2937_3412, 0x39B7_8000, 0x1073_8000, 0x0073_3000, 0x2823_3020, 0x2A03_0129,
        0xA023_0109, 0xAA83_0129, 0x2B73_0009, 0x0073_3400, 0x006F_0000, 0x0001_0000, 0x3420_2373, 0xEBB3_0B92, 0xA023_006B, 0x2373_0129,
        0x0311_3410, 0x3413_1073, 0x3020_0073,
    ];
    pub const PATCH: &[u32] = &[
        0x0000_0297, 0x0282_8293, 0x0000_0317, 0x0283_2303, 0x4581_4501, 0x00EF_460D, 0x95AA_0120, 0x0062_A023, 0xFA75_167D, 0x0001_A001,
        0x0015_0513, 0x0000_8067, 0x0645_0513,
    ];
    pub const GUARD: &[u32] = &[
        0x0000_0297, 0x0482_8293, 0x3052_9073, 0x9073_4285, 0x12B7_7A02, 0x8293_8000, 0x12B7_0CF2, 0x8293_8000, 0x9073_02F2, 0x02B7_7A22,
        0x8293_2000, 0x9073_0C22, 0x6073_7A12, 0x1437_7A54, 0xCC40_8000, 0x5004_C020, 0x0284_0FA3, 0x0001_A001, 0x3420_2573, 0x3430_25F3,
        0x0001_A001,
    ];
}
use code::{ASK, GUARD, PATCH, SLEEP, USER, WAIT};

const A0: usize = 10;
const S0: usize = 8;

/// `while (!(device->ready & 1));` and then `while (1);`. The rounds in between are skipped, and everything is as if they were not.
#[test]
fn a_loop_that_waits_costs_nothing_and_changes_nothing() {
    let run = |steps: u64| {
        let (mut cpu, mut mem, _) = machine(Config::GENERIC, WAIT);
        let mut device = Device { ready_at: 10_000_003, ..Device::default() };
        for step in 1..=steps {
            cpu.run(&mut mem, &mut device, 10_000_100 / steps * step);
        }
        ((cpu.cycles(), cpu.instructions(), cpu.reg(A0 + 2), cpu.pc()), device.reads)
    };
    let (whole, reads) = run(1);
    assert!(reads < 100, "every round has been run: {reads}");
    assert_eq!(whole.2, 7);
    // so short turns that no round can be skipped
    let (same, reads) = run(1_000_010);
    assert!(reads > 1_000_000);
    assert_eq!(same, whole);
}

/// A device that is asked whether it is ready. The answer takes 90 cycles, as that of a flash chip.
#[derive(Default)]
struct Asked {
    ready_at: Cycles,
    wait: Option<Cycles>,
    answer: u32,
    questions: u32,
    /// Whether it has `again`, and what that found last.
    skips: bool,
    before: Option<(Cycles, u32)>,
}

impl Bus for Asked {
    fn read(&mut self, _: &mut Memory, _: usize, address: u32, _: Width, _: Cycles) -> Result<u32, BusError> {
        Ok(if address & 0xFF == 0x14 { self.wait.is_some().into() } else { self.answer })
    }
    fn write(&mut self, _: &mut Memory, _: usize, _: u32, _: Width, _: u32, now: Cycles) -> Result<(), BusError> {
        (self.wait, self.answer) = (Some(now + 90), (now >= self.ready_at).into());
        self.questions += 1;
        Ok(())
    }
    fn deadline(&self, _: usize) -> Cycles {
        self.wait.unwrap_or(Cycles::MAX)
    }
    fn tick(&mut self, _: &mut Memory, _: usize, now: Cycles) {
        self.wait = self.wait.filter(|at| *at > now);
    }
    fn irq_lines(&self, _: usize) -> u32 {
        0
    }
    fn steady(&self, _: usize, _: u32) -> bool {
        true
    }
    fn again(&mut self, _: usize, now: Cycles) -> Option<Cycles> {
        let this = (self.wait.map_or(0, |at| at - now), self.answer);
        let same = self.before.replace(this) == Some(this);
        Some(self.ready_at).filter(|at| same && self.skips && *at > now)
    }
    fn pass(&mut self, _: usize, cycles: Cycles) {
        self.wait = self.wait.map(|at| at + cycles);
    }
}

/// Rounds that ask the device and wait for its answer are skipped too, and nothing is different after that, however the time is
/// cut into turns.
#[test]
fn a_loop_that_asks_again_and_again_is_skipped() {
    let run = |skips, turns: u64| {
        let (mut cpu, mut mem, _) = machine(Config::GENERIC, ASK);
        let mut device = Asked { ready_at: 3_000_017, skips, ..Asked::default() };
        for turn in 1..=turns {
            cpu.run(&mut mem, &mut device, 3_000_500 * turn / turns);
        }
        let state = (cpu.cycles(), cpu.instructions(), cpu.pc(), cpu.reg(A0 + 2), mem.read_u32(RAM + 0x3000));
        (state, device.questions, device.wait)
    };
    for turns in [1, 7, 900] {
        let (skipped, few, wait) = run(true, turns);
        let (all, many, same_wait) = run(false, turns);
        assert_eq!((skipped, wait), (all, same_wait), "{turns} turns");
        assert_eq!(all.3, 7);
        assert!(many > 20_000 && few < 100 + 8 * turns as u32, "{few} questions of {many}");
    }
}

#[test]
fn interrupts_wake_the_core_and_reach_their_vector() {
    // privileged specification: external before software before timer interrupts
    for (interrupts, expected) in [(Interrupts::Architecture, 11), (Interrupts::Controller, 17)] {
        let (mut cpu, mut mem, _) = machine(Config { interrupts, ..Config::GENERIC }, SLEEP);
        if interrupts == Interrupts::Controller {
            mem.write_u32(RAM + 0x10, 0x0000_0013).unwrap(); // there is no `mie` to write to
        }
        let mut device = Device { change: Some((5000, 1 << 11 | 1 << 7 | 1 << 17)), ..Device::default() };
        assert_eq!(cpu.run(&mut mem, &mut device, 4000), Stop::Deadline);
        assert_eq!((cpu.waiting(), cpu.cycles(), cpu.instructions()), (true, 4000, 8));
        cpu.run(&mut mem, &mut device, 5030);
        let (address, value, at) = device.written[0];
        assert_eq!((address, value), (0x1000_0008, 1 << 31 | expected));
        assert!((5000..5020).contains(&at), "{at}");
        assert_eq!(cpu.reg(18) & 0x1888, 0x1880, "MIE off, MPIE on, came from machine mode");
        device.lines = 0;
        cpu.run(&mut mem, &mut device, 6000);
        assert!(cpu.waiting() && cpu.interrupts_on());
        assert!(cpu.reg(S0) >= 1);
        assert_eq!(cpu.last_exception(), None);
    }
}

/// With the inputs off in `mie` nothing wakes it.
#[test]
fn a_masked_interrupt_does_not_wake() {
    let (mut cpu, mut mem, _) = machine(Config::GENERIC, SLEEP);
    let mut device = Device::default();
    cpu.run(&mut mem, &mut device, 1000);
    cpu.mie = 1 << 7;
    device.lines = 1 << 11;
    cpu.run(&mut mem, &mut device, 2000);
    assert!(cpu.waiting() && device.written.is_empty());
}

#[test]
fn user_mode_gets_what_the_regions_allow() {
    let (mut cpu, mut mem, _) = machine(Config::GENERIC, USER);
    cpu.run(&mut mem, &mut Device::default(), 1000);
    // store fault, load fault, illegal instruction (a machine register), call
    assert_eq!(cpu.reg(23), 0x7528);
    assert_eq!((cpu.reg(20), mem.read_u32(RAM + 0x2010)), (RAM + 0x2000, Ok(RAM + 0x2000)));
    // machine mode wrote it while handling
    assert_eq!(mem.read_u32(RAM + 0x3000), Ok(RAM + 0x2000));
    let last = cpu.last_exception().unwrap();
    assert_eq!((last.name(), last.value), ("Illegal instruction", 0x3400_2B73));
    assert!(!cpu.machine);
}

#[test]
fn code_that_changes_itself_runs_as_changed() {
    let (mut cpu, mut mem, _) = machine(Config::GENERIC, PATCH);
    cpu.run(&mut mem, &mut Device::default(), 1000);
    assert_eq!((cpu.reg(A0), cpu.reg(A0 + 1)), (201, 1 + 101 + 201));
}

#[test]
fn a_watchpoint_stops_the_store_that_hits() {
    let (mut cpu, mut mem, _) = machine(Config { triggers: 8, ..Config::GENERIC }, GUARD);
    let base = RAM + 0x1000;
    cpu.run(&mut mem, &mut Device::default(), 1000);
    assert_eq!((cpu.reg(A0), cpu.reg(A0 + 1)), (3, base + 0x3F));
    assert_eq!((mem.read_u32(base + 0x1C), mem.read_u32(base + 0x40)), (Ok(base), Ok(base)));
    assert_eq!(mem.read_u32(base + 0x3C), Ok(0));
}

#[test]
fn nothing_at_the_vector_is_the_end() {
    let (mut cpu, mut mem, _) = machine(Config::GENERIC, &[0]);
    let mut device = Device::default();
    let Stop::Lockup { pc, reason } = cpu.run(&mut mem, &mut device, 1000) else { panic!("goes on") };
    assert_eq!(pc, 0);
    assert!(reason.contains("trap vector"), "{reason}");
    assert!(matches!(cpu.run(&mut mem, &mut device, 2000), Stop::Lockup { .. }));
    assert_eq!(cpu.last_exception().unwrap().pc, RAM);
}

/// A bus that answers everywhere but has no code. What looks as if it could be read must not be asked for again and again.
struct Empty;
impl Bus for Empty {
    fn read(&mut self, _: &mut Memory, _: usize, _: u32, _: Width, _: Cycles) -> Result<u32, BusError> {
        Ok(0)
    }
    fn write(&mut self, _: &mut Memory, _: usize, _: u32, _: Width, _: u32, _: Cycles) -> Result<(), BusError> {
        Ok(())
    }
    fn deadline(&self, _: usize) -> Cycles {
        Cycles::MAX
    }
    fn tick(&mut self, _: &mut Memory, _: usize, _: Cycles) {}
    fn irq_lines(&self, _: usize) -> u32 {
        0
    }
}

/// The second half of an instruction lies where nothing is mapped, or where the core may not go.
#[test]
fn half_an_instruction_is_an_exception() {
    for regions in [0, 16] {
        let (mut cpu, mut mem, ram) = machine(Config { regions, ..Config::GENERIC }, &[0xA001]); // c.j .
        let end = 0x4000_1000;
        mem.map(end - 0x1000, 0x1000, ram, 0, Access::ALL).unwrap();
        mem.write(end - 2, &[0x13, 0]).unwrap(); // the beginning of a NOP of four bytes
        if regions != 0 {
            mem.map(end, 0x1000, ram, 0x1000, Access::ALL).unwrap();
            cpu.pmp.set_address(0, end >> 2);
            cpu.pmp.set_address(1, (end + 0x1000) >> 2);
            cpu.pmp.set_config(0, 0x88_0F); // up to there everything, then a page of nothing, not even for machine mode
        }
        cpu.mtvec = RAM;
        cpu.set_pc(end - 2);
        assert_eq!(cpu.run(&mut mem, &mut Empty, 1000), Stop::Deadline);
        assert_eq!(cpu.last_exception().map(|e| (e.cause, e.pc, e.value)), Some((1, end - 2, end)), "{regions} regions");
        assert_eq!(cpu.pc(), RAM);
    }
}

#[test]
fn breakpoints_stop_once() {
    let (mut cpu, mut mem, _) = machine(Config::GENERIC, PATCH);
    let function = RAM + 0x28;
    cpu.set_breakpoint(function, true);
    for _ in 0..3 {
        assert_eq!(cpu.run(&mut mem, &mut Device::default(), 1000), Stop::Breakpoint { pc: function });
    }
    assert_eq!(cpu.run(&mut mem, &mut Device::default(), 1000), Stop::Deadline);
}

/// The instruction bus of the ESP32-C3 takes whole words only (TRM 3.3.2).
#[test]
fn the_instruction_bus_wants_words() {
    // lw a1, 0(a0); lbu a2, 1(a0)
    let (mut cpu, mut mem, ram) = machine(Config::ESP32C3, &[0x0005_2583, 0x0015_4603]);
    mem.map(0x4038_0000, 0x1000, ram, 0, Access::CODE_WRITE).unwrap();
    cpu.set_reg(A0, 0x4038_0000);
    cpu.run(&mut mem, &mut Device::default(), 5);
    assert_eq!(cpu.reg(A0 + 1), 0x0005_2583);
    assert_eq!(cpu.last_exception().map(|e| (e.cause, e.value)), Some((5, 0x4038_0001)));
}

/// Turns of any length give the same end, and time only goes forward.
#[test]
fn the_length_of_a_turn_does_not_matter() {
    let run = |turn: u64| {
        let (mut cpu, mut mem, _) = machine(Config::GENERIC, PATCH);
        while cpu.cycles() < 60 {
            let until = cpu.cycles() + turn;
            cpu.run(&mut mem, &mut Device::default(), until);
        }
        (cpu.reg(A0), cpu.reg(A0 + 1), cpu.instructions(), cpu.cycles())
    };
    let ends: Vec<_> = [1, 2, 3, 60].map(run).to_vec();
    assert!(ends.iter().all(|end| (end.0, end.1) == (201, 303)), "{ends:?}");
}
