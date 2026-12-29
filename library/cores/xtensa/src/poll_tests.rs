//! Skipping must not be noticed. Every program runs twice, on a bus that calls its registers steady and on one that does not, and has
//! to end in the same state at the same time after the same number of instructions; only the bus has less to do.

use self::program::*;
use crate::replay::{CODE, DATA, EXIT, VECTORS, jump, memory};
use crate::{Access, Bus, BusError, Core, Cpu, Cycles, Memory, Stop, Width, sr};

/// A register that changes at some times and one that counts, as peripherals do.
const STATUS: u32 = 0x6000_0000;
const CLOCK: u32 = 0x6000_0004;
const CONTROL: u32 = 0x6000_0008;
/// Interrupt lines follow the status if this is set.
const INTERRUPT: u32 = 1 << 31;

#[derive(Clone)]
struct Device {
    steady: bool,
    /// Times at which the status takes a new value.
    changes: Vec<(Cycles, u32)>,
    status: u32,
    writes: Vec<(Cycles, u32)>,
    reads: usize,
}

impl Bus for Device {
    fn read(&mut self, _: &mut Memory, _: usize, address: u32, _: Width, now: Cycles) -> Result<u32, BusError> {
        assert!(self.changes.first().is_none_or(|(at, _)| now < *at + 40), "the event at {:?} was missed", self.changes[0]);
        self.reads += 1;
        match address {
            STATUS => Ok(self.status),
            CLOCK => Ok(now as u32),
            _ => Err(BusError),
        }
    }
    fn write(&mut self, _: &mut Memory, _: usize, address: u32, _: Width, value: u32, now: Cycles) -> Result<(), BusError> {
        assert_eq!(address, CONTROL);
        self.writes.push((now, value));
        Ok(())
    }
    fn deadline(&self, _: usize) -> Cycles {
        self.changes.first().map_or(Cycles::MAX, |(at, _)| *at)
    }
    fn tick(&mut self, _: &mut Memory, _: usize, now: Cycles) {
        while self.changes.first().is_some_and(|(at, _)| *at <= now) {
            self.status = self.changes.remove(0).1;
        }
    }
    fn irq_lines(&self, _: usize) -> u32 {
        u32::from(self.status & INTERRUPT != 0)
    }
    fn steady(&self, _: usize, address: u32) -> bool {
        self.steady && address == STATUS
    }
}

/// Just enough of an assembler.
mod program {
    pub type Code = Vec<[u8; 3]>;
    fn rri8(op0: u32, r: u32, t: u32, s: u32, imm: u32) -> [u8; 3] {
        let word = (imm & 0xFF) << 16 | r << 12 | s << 8 | t << 4 | op0;
        [word as u8, (word >> 8) as u8, (word >> 16) as u8]
    }
    pub fn l32i(t: u32, s: u32, offset: u32) -> [u8; 3] {
        rri8(2, 2, t, s, offset / 4)
    }
    pub fn s32i(t: u32, s: u32, offset: u32) -> [u8; 3] {
        rri8(2, 6, t, s, offset / 4)
    }
    pub fn s32c1i(t: u32, s: u32) -> [u8; 3] {
        rri8(2, 14, t, s, 0)
    }
    pub fn addi(t: u32, s: u32, value: i32) -> [u8; 3] {
        rri8(2, 12, t, s, value as u32)
    }
    /// Back by so many instructions if the register is zero.
    pub fn beqz_back(s: u32, instructions: u32) -> [u8; 3] {
        let word = (instructions * 3 + 4).wrapping_neg() << 12 | s << 8 | 0x16;
        [word as u8, (word >> 8) as u8, (word >> 16) as u8]
    }
    pub fn rsil(t: u32, level: u32) -> [u8; 3] {
        [(t << 4) as u8, 0x60 | level as u8, 0]
    }
    pub fn wsr_ps(t: u32) -> [u8; 3] {
        [(t << 4) as u8, 230, 0x13]
    }
    pub fn rsr_ccount(t: u32) -> [u8; 3] {
        [(t << 4) as u8, 234, 0x03]
    }
}

struct Outcome {
    registers: [u32; 64],
    memory: Vec<u8>,
    cycles: Cycles,
    instructions: u64,
    pc: u32,
    exception: u32,
    writes: Vec<(Cycles, u32)>,
    reads: usize,
}

/// When a test is over. All loops have ended by then.
const END: Cycles = 130_000;

/// a5 is the status, a6 points to memory, a9 is 1. Turns end every `turn` cycles. After the loop comes a store to the device, which notes
/// the time.
fn run(code: &Code, steady: bool, changes: &[(Cycles, u32)], turn: Cycles) -> Outcome {
    let mut mem = memory();
    let bytes = [code.concat(), s32i(9, 5, 8).to_vec()].concat();
    mem.write(CODE, &bytes).unwrap();
    let end = CODE + bytes.len() as u32;
    mem.write(end, &jump(end, EXIT)).unwrap();
    let mut cpu = Cpu::new(0);
    cpu.write_special(sr::PS, 0x4_0020, 0);
    cpu.write_special(sr::VECBASE, VECTORS, 0);
    cpu.write_special(sr::INTENABLE, 1, 0);
    for (register, value) in [(5, STATUS), (6, DATA + 64), (9, 1)] {
        cpu.set_reg(register, value);
    }
    cpu.set_pc(CODE);
    let mut bus = Device { steady, changes: changes.to_vec(), status: 0, writes: Vec::new(), reads: 0 };
    while cpu.cycles() < END {
        let until = END.min(cpu.cycles() + turn);
        assert_eq!(cpu.run(&mut mem, &mut bus, until), Stop::Deadline);
    }
    let mut memory = vec![0; 256];
    mem.read(DATA, &mut memory).unwrap();
    Outcome {
        registers: cpu.ar,
        memory,
        cycles: cpu.cycles(),
        instructions: cpu.instructions(),
        pc: cpu.pc(),
        exception: cpu.special(sr::EPC1),
        writes: bus.writes,
        reads: bus.reads,
    }
}

/// Returns how many loads were skipped, of how many.
fn compare(name: &str, code: &Code, changes: &[(Cycles, u32)], turn: Cycles) -> (usize, usize) {
    let (slow, fast) = (run(code, false, changes, turn), run(code, true, changes, turn));
    let text = |o: &Outcome| format!("pc {:#x} at {} after {}, epc {:#x}", o.pc, o.cycles, o.instructions, o.exception);
    assert_eq!(text(&fast), text(&slow), "{name}, turns of {turn}");
    assert!(fast.registers == slow.registers && fast.memory == slow.memory, "{name}, turns of {turn}");
    assert_eq!(fast.writes, slow.writes, "{name}, turns of {turn}");
    (slow.reads - fast.reads, slow.reads)
}

/// Each loop ends when the status is not zero.
fn loops() -> Vec<(&'static str, Code, bool)> {
    vec![
        ("plain", vec![l32i(2, 5, 0), beqz_back(2, 1)], true),
        // two registers of the device, and memory
        ("two loads", vec![l32i(3, 6, 0), l32i(4, 5, 0), l32i(2, 5, 0), beqz_back(2, 3)], true),
        // a lock taken and released, with interrupts off
        (
            "critical section",
            vec![
                rsil(8, 3),
                addi(7, 9, 0),
                s32c1i(7, 6),
                l32i(2, 5, 0),
                addi(7, 9, -1),
                s32i(7, 6, 0),
                wsr_ps(8),
                beqz_back(2, 7),
            ],
            true,
        ),
        // these make progress, so nothing may be skipped
        ("counter in a register", vec![addi(3, 3, 1), l32i(2, 5, 0), beqz_back(2, 2)], false),
        (
            "counter in memory",
            vec![l32i(3, 6, 0), addi(3, 3, 1), s32i(3, 6, 0), addi(3, 9, 0), l32i(2, 5, 0), beqz_back(2, 5)],
            false,
        ),
        ("clock of the device", vec![l32i(3, 5, 4), addi(3, 9, 0), l32i(2, 5, 0), beqz_back(2, 3)], false),
        ("clock of the core", vec![rsr_ccount(3), addi(3, 9, 0), l32i(2, 5, 0), beqz_back(2, 3)], false),
        ("writes", vec![s32i(9, 5, 8), l32i(2, 5, 0), beqz_back(2, 2)], false),
    ]
}

#[test]
fn skipping_changes_nothing_but_the_work() {
    for (name, code, skips) in loops() {
        let mut total = (0, 0);
        for end in (20_000..20_020).chain([50, 333, 100_001]) {
            for turn in [END, 1200, 997] {
                // the first change does not end the loop
                let changes = [(end / 3, 0), (end, 4)];
                let (skipped, all) = compare(name, &code, &changes, turn);
                total = (total.0 + skipped, total.1 + all);
            }
        }
        println!("{name}: {} of {} loads skipped", total.0, total.1);
        if skips {
            assert!(total.0 * 10 > total.1 * 7, "{name}: only {} of {}", total.0, total.1);
        } else {
            assert_eq!(total.0, 0, "{name}");
        }
    }
}

#[test]
fn interrupts_and_timers_come_in_time() {
    let code = vec![l32i(2, 5, 0), addi(2, 2, 0), l32i(2, 5, 0), addi(2, 9, -1), beqz_back(2, 4)];
    for at in 5_000..5_030 {
        let (skipped, all) = compare("interrupt", &code, &[(at, INTERRUPT)], END);
        assert!(skipped * 10 > all * 9, "{skipped} of {all}");
    }
}

/// A chip that lets the core wait with whatever it does outside of plain memory, until `open`.
struct Gate {
    open: bool,
    waits: bool,
    written: u32,
}

impl Gate {
    fn pass(&mut self) -> Result<(), BusError> {
        self.waits = !self.open;
        if self.open { Ok(()) } else { Err(BusError) }
    }
}

impl Bus for Gate {
    fn read(&mut self, _: &mut Memory, _: usize, _: u32, _: Width, _: Cycles) -> Result<u32, BusError> {
        self.pass().map(|()| 5)
    }
    fn write(&mut self, _: &mut Memory, _: usize, _: u32, _: Width, value: u32, _: Cycles) -> Result<(), BusError> {
        self.pass()?;
        self.written = value;
        Ok(())
    }
    fn deadline(&self, _: usize) -> Cycles {
        Cycles::MAX
    }
    fn tick(&mut self, _: &mut Memory, _: usize, _: Cycles) {}
    fn irq_lines(&self, _: usize) -> u32 {
        0
    }
    fn stop(&self, _: usize) -> bool {
        self.waits
    }
    fn waits(&self, _: usize) -> bool {
        self.waits
    }
}

/// `Bus::waits`: the load, the store and the fetch are not executed and not refused, but tried again.
#[test]
fn an_access_waits_until_the_chip_lets_it_go_on() {
    const FLASH: u32 = 0x403A_0000; // as far as a jump gets
    let mut mem = memory();
    let start = [l32i(8, 5, 0), s32i(8, 5, 8), addi(8, 8, 1), jump(CODE + 9, FLASH)].concat();
    mem.write(CODE, &start).unwrap();
    let flash = mem.add_block(&vec![0; 0x1_0000]);
    mem.map(FLASH, 0x1_0000, flash, 0, Access::CODE_WRITE).unwrap();
    mem.write(FLASH, &[addi(8, 8, 1), jump(FLASH + 3, FLASH + 3)].concat()).unwrap();
    let mut cpu = Cpu::new(0);
    cpu.write_special(sr::PS, 0x4_0020, 0);
    cpu.write_special(sr::VECBASE, VECTORS, 0);
    cpu.set_reg(5, STATUS);
    cpu.set_pc(CODE);
    let mut gate = Gate { open: false, waits: false, written: 0 };
    let waits = |cpu: &mut Cpu, mem: &mut Memory, gate: &mut Gate, at: u32, count: u64| {
        for _ in 0..3 {
            (gate.open, gate.waits) = (false, false);
            let until = cpu.cycles() + 100;
            assert_eq!(cpu.run(mem, gate, until), Stop::Requested);
            assert_eq!((cpu.pc(), cpu.instructions(), cpu.special(sr::EPC1)), (at, count, 0));
            cpu.stall(until);
        }
        (gate.open, gate.waits) = (true, false);
    };
    waits(&mut cpu, &mut mem, &mut gate, CODE, 0);
    cpu.set_breakpoint(CODE + 3, true);
    assert_eq!(cpu.run(&mut mem, &mut gate, 10_000), Stop::Breakpoint { pc: CODE + 3 });
    cpu.set_breakpoint(CODE + 3, false);
    waits(&mut cpu, &mut mem, &mut gate, CODE + 3, 1);
    assert_eq!(gate.written, 0);
    cpu.set_breakpoint(CODE + 6, true);
    assert_eq!(cpu.run(&mut mem, &mut gate, 10_000), Stop::Breakpoint { pc: CODE + 6 });
    cpu.set_breakpoint(CODE + 6, false);
    assert_eq!(gate.written, 5);
    mem.show(FLASH, 0x1_0000, false);
    waits(&mut cpu, &mut mem, &mut gate, FLASH, 4);
    mem.show(FLASH, 0x1_0000, true);
    assert_eq!(cpu.run(&mut mem, &mut gate, 10_000), Stop::Deadline);
    assert_eq!((cpu.pc(), cpu.reg(8), cpu.special(sr::EPC1)), (FLASH + 3, 7, 0));
}

/// The last bytes of an instruction lie in a page that shows nothing. The bus answers all the same, as the ESP32-S3 does for a
/// page of flash that is not mapped, and that is no reason to ask it for ever.
#[test]
fn half_an_instruction_is_an_exception() {
    const FLASH: u32 = 0x403A_0000;
    let mut mem = memory();
    let flash = mem.add_block(&vec![0; 0x1000]);
    mem.map(FLASH, 0x1000, flash, 0, Access::CODE_WRITE).unwrap();
    mem.write(FLASH + 0xFFE, &[0xF0, 0x20]).unwrap(); // nop
    let mut cpu = Cpu::new(0);
    cpu.write_special(sr::PS, 0x4_0020, 0);
    cpu.write_special(sr::VECBASE, VECTORS, 0);
    cpu.set_pc(FLASH + 0xFFE);
    let mut gate = Gate { open: true, waits: false, written: 0 };
    assert_eq!(cpu.run(&mut mem, &mut gate, 1000), Stop::Deadline);
    let last = cpu.last_exception().map(|e| (e.name(), e.pc, e.address));
    assert_eq!(last, Some(("InstrPIFAddrError", FLASH + 0xFFE, FLASH + 0x1000)));
}

/// A breakpoint stops at the first instruction of the boot ROM too, after every reset.
#[test]
fn breakpoints_survive_a_reset() {
    let mut mem = memory();
    mem.write(CODE, &jump(CODE, CODE)).unwrap();
    let mut cpu = Cpu::new(0);
    cpu.set_breakpoint(CODE, true);
    for _ in 0..2 {
        cpu.reset();
        cpu.set_pc(CODE);
        let mut gate = Gate { open: true, waits: false, written: 0 };
        let until = cpu.cycles() + 100;
        assert_eq!(cpu.run(&mut mem, &mut gate, until), Stop::Breakpoint { pc: CODE });
    }
}
