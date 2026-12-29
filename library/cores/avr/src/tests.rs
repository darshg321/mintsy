//! Timing around interrupts, sleep, waiting loops and the stack. Results of single instructions are in `vectors`.
use crate::flag::I;
use crate::{Bus, Cpu, Cycles, Flash, Shape, Stop};

pub(crate) const MEGA328: Shape =
    Shape { flash_words: 0x4000, ram_start: 0x100, ram_bytes: 0x800, sp_mask: 0xFFF, rampz_mask: 0, eind_mask: 0, mul: true };
pub(crate) const MEGA2560: Shape =
    Shape { flash_words: 0x2_0000, ram_start: 0x200, ram_bytes: 0x2000, sp_mask: 0xFFFF, rampz_mask: 3, eind_mask: 1, mul: true };

/// Plain registers, and interrupt 5 at `alarm`.
#[derive(Default)]
pub(crate) struct Plain {
    pub registers: Vec<u8>,
    alarm: Option<Cycles>,
    flagged: bool,
    taken: Vec<Cycles>,
    /// Register 0x40 changes to 1 at this time.
    ready_at: Cycles,
    log: Vec<(u16, u8, Cycles)>,
    reads: usize,
}

impl Bus for Plain {
    fn read(&mut self, address: u16, now: Cycles) -> u8 {
        self.reads += 1;
        if address == 0x40 {
            return u8::from(now >= self.ready_at);
        }
        self.registers.get(usize::from(address)).copied().unwrap_or(0)
    }
    fn write(&mut self, address: u16, value: u8, now: Cycles) {
        self.log.push((address, value, now));
        if let Some(register) = self.registers.get_mut(usize::from(address)) {
            *register = value;
        }
    }
    fn write_bit(&mut self, address: u16, bit: u8, on: bool, now: Cycles) {
        let old = self.registers.get(usize::from(address)).copied().unwrap_or(0);
        self.write(address, old & !(1 << bit) | u8::from(on) << bit, now);
    }
    fn deadline(&self) -> Cycles {
        self.alarm.unwrap_or(Cycles::MAX)
    }
    fn tick(&mut self, _flash: &mut Flash, now: Cycles) {
        if self.alarm.is_some_and(|at| at <= now) {
            (self.alarm, self.flagged) = (None, true);
        }
    }
    fn stop(&self) -> bool {
        false
    }
    fn stall(&mut self) -> Cycles {
        0
    }
    fn interrupt(&self) -> Option<u8> {
        self.flagged.then_some(5)
    }
    fn acknowledge(&mut self, number: u8, now: Cycles) -> u32 {
        self.flagged = false;
        self.taken.push(now);
        u32::from(number) * 2
    }
    fn sleep(&mut self, _now: Cycles) -> bool {
        true
    }
    fn wake(&mut self, _now: Cycles) -> Cycles {
        0
    }
    fn restart_watchdog(&mut self, _now: Cycles) {}
    fn store_program(&mut self, _flash: &mut Flash, _address: u32, _data: u16, _pc: u32, _now: Cycles) {}
    fn load_program(&mut self, flash: &Flash, address: u32, _now: Cycles) -> u8 {
        flash.byte(address)
    }
    fn steady_until(&self, address: u16, now: Cycles) -> Cycles {
        if address != 0x40 || now >= self.ready_at { Cycles::MAX } else { self.ready_at }
    }
}

impl Plain {
    pub fn new() -> Self {
        Self { registers: vec![0; 0x100], ..Self::default() }
    }
}

fn machine(shape: Shape, program: &[u16]) -> (Cpu, Flash, Plain) {
    let (mut cpu, mut flash) = (Cpu::new(shape), Flash::new(shape));
    flash.set(0, program);
    // interrupt 5: INC R20, RETI
    flash.set(10, &[0x9543, 0x9518]);
    cpu.reset(0);
    (cpu, flash, Plain::new())
}

const SEI: u16 = 0x9478;
const RJMP_SELF: u16 = 0xCFFF;
const NOP: u16 = 0;

#[test]
fn an_interrupt_takes_four_cycles_and_finishes_the_instruction_first() {
    for (shape, enter) in [(MEGA328, 4), (MEGA2560, 5)] {
        // SEI, then RJMP to itself, two cycles each
        let (mut cpu, mut flash, mut bus) = machine(shape, &[SEI, RJMP_SELF]);
        bus.alarm = Some(10);
        assert_eq!(cpu.run(&mut flash, &mut bus, 12), Stop::Deadline);
        // SEI ends at 1, jumps end at odd cycles, so the one that ends at 11 is the last
        assert_eq!(bus.taken, [11]);
        assert_eq!((cpu.cycles(), cpu.pc(), cpu.sreg() & I), (11 + enter, 10, 0));
        // INC 1, RETI 4 or 5, and one more instruction
        cpu.run(&mut flash, &mut bus, 11 + enter + 1 + enter);
        assert_eq!((cpu.pc(), cpu.sreg() & I, cpu.data()[20]), (1, I, 1));
        assert_eq!(cpu.sp(), shape.ram_start + (shape.ram_bytes - 1));
    }
}

#[test]
fn the_instruction_after_sei_and_reti_runs_before_the_next_interrupt() {
    // NOP; SEI; LDI R16, 1; LDI R17, 1
    let (mut cpu, mut flash, mut bus) = machine(MEGA328, &[NOP, SEI, 0xE001, 0xE011]);
    bus.flagged = true;
    cpu.run(&mut flash, &mut bus, 4);
    assert_eq!((cpu.data()[16], cpu.data()[17]), (1, 0), "one instruction, not two");
    assert_eq!(bus.taken, [3]);
    // RETI with another one waiting: LDI R17 runs in between
    bus.flagged = true;
    cpu.run(&mut flash, &mut bus, 3 + 4 + 1 + 4 + 2);
    assert_eq!((cpu.data()[17], bus.taken.len()), (1, 2));
    assert_eq!(bus.taken[1], 3 + 4 + 1 + 4 + 1);
}

#[test]
fn sleep_ends_with_an_interrupt_four_cycles_later() {
    // SEI, SLEEP, LDI R16, 1, stop
    let (mut cpu, mut flash, mut bus) = machine(MEGA328, &[SEI, 0x9588, 0xE001, RJMP_SELF]);
    bus.alarm = Some(1000);
    cpu.run(&mut flash, &mut bus, 500);
    assert!(cpu.is_asleep() && cpu.data()[16] == 0);
    cpu.run(&mut flash, &mut bus, 1008);
    assert_eq!((bus.taken.as_slice(), cpu.cycles(), cpu.slept()), ([1004].as_slice(), 1008, 998));
    cpu.run(&mut flash, &mut bus, 1008 + 5 + 1);
    assert_eq!(cpu.data()[16], 1);
}

#[test]
fn loops_that_count_down_take_the_time_they_take() {
    // LDI R18, 0xFF; LDI R24, 0xE1; LDI R25, 0x04; SUBI R18, 1; SBCI R24, 0; SBCI R25, 0; BRNE .-8; OUT 0x05, R18
    // is what avr-gcc makes of _delay_ms(100) at 16 MHz: 319999 rounds of 5 cycles
    let delay = [0xEF2F, 0xEE81, 0xE094, 0x5021, 0x4080, 0x4090, 0xF7E1, 0xB925, RJMP_SELF];
    let (mut cpu, mut flash, mut bus) = machine(MEGA328, &delay);
    cpu.run(&mut flash, &mut bus, 2_000_000);
    let count = 0x04_E1FF;
    assert_eq!(bus.log, [(0x25, 0, 3 + count * 5 - 1 + 1)]);

    // the same with an interrupt in the middle, compared with single steps
    let run = |step: Cycles| {
        let (mut cpu, mut flash, mut bus) = machine(MEGA328, &[&[SEI], &delay[..], &[0; 0]].concat());
        flash.set(10, &[0x9543, 0x9518]); // the handler shares its place with the end of the program
        bus.alarm = Some(123_457);
        while cpu.cycles() < 124_000 {
            let until = cpu.cycles() + step;
            cpu.run(&mut flash, &mut bus, until);
        }
        cpu.run(&mut flash, &mut bus, 125_000);
        (bus.taken.clone(), cpu.cycles(), cpu.pc(), cpu.sreg(), cpu.data()[..32].to_vec())
    };
    assert_eq!(run(1), run(124_000 / 2));

    // SBIW R24, 1; BRNE .-4 and DEC R16; BRNE .-4, from every start
    for (word, register, round) in [(0x9701, 24, 4), (0x950A, 16, 3)] {
        let (mut cpu, mut flash, mut bus) = machine(MEGA328, &[word, 0xF7F1, 0xB905, RJMP_SELF]);
        cpu.data_mut()[register] = 200;
        cpu.run(&mut flash, &mut bus, 5000);
        assert_eq!(bus.log.last().map(|(_, _, at)| *at), Some(200 * round));
    }
}

#[test]
fn waiting_costs_no_time_and_changes_nothing() {
    // wait: LDS R16, 0x40; TST R16; BREQ wait; OUT 5, R16. A round has 5 cycles.
    let (mut cpu, mut flash, mut bus) = machine(MEGA328, &[0x9100, 0x0040, 0x2300, 0xF3E1, 0xB905, RJMP_SELF]);
    bus.ready_at = 1_000_003;
    cpu.run(&mut flash, &mut bus, 2_000_000);
    // the load samples in its second cycle, at 1, 6, 11, ... so at 1000006; TST 1, BREQ 1, OUT 1
    assert_eq!(bus.log, [(0x25, 1, 1_000_006 + 1 + 3)]);
    assert!(bus.reads < 2000, "{} reads", bus.reads);

    // a loop on a variable that an interrupt handler counts up: SEI; wait: TST R20; BREQ wait; OUT 5, R20
    let (mut cpu, mut flash, mut bus) = machine(MEGA328, &[SEI, 0x2344, 0xF3F1, 0xB945, RJMP_SELF]);
    bus.alarm = Some(500_000);
    cpu.run(&mut flash, &mut bus, 1_000_000);
    assert_eq!(bus.log.len(), 1);
    let at = bus.log[0].2;
    assert!((500_010..500_020).contains(&at), "{at}");
}

#[test]
fn calls_put_the_return_address_where_the_manual_says() {
    // CALL 0x20 from address 0: returns to 2. Low byte first, then downwards.
    for (shape, bytes, cycles) in [(MEGA328, [2, 0, 0], 4), (MEGA2560, [2, 0, 0], 5)] {
        let (mut cpu, mut flash, mut bus) = machine(shape, &[0x940E, 0x0020, RJMP_SELF]);
        flash.set(0x20, &[0x9508]);
        let end = usize::from(cpu.sp());
        cpu.run(&mut flash, &mut bus, 1);
        assert_eq!((cpu.cycles(), cpu.pc()), (cycles, 0x20));
        assert_eq!([cpu.data()[end], cpu.data()[end - 1], cpu.data()[end - 2]], bytes);
        cpu.run(&mut flash, &mut bus, cycles + 1);
        assert_eq!((cpu.cycles(), cpu.pc(), usize::from(cpu.sp())), (2 * cycles, 2, end));
    }
}

#[test]
fn erased_flash_runs_through_to_the_start() {
    let (mut cpu, mut flash, mut bus) = machine(MEGA328, &[]);
    flash.set(10, &[0xFFFF, 0xFFFF]);
    cpu.reset(100);
    cpu.run(&mut flash, &mut bus, 20_000);
    assert!(cpu.cycles() >= 20_000);
    assert!(cpu.found_nothing());

    let mut flash = Flash::new(MEGA328);
    // the last word before the end counts R20 up; an erased word is SBRS R31, 7, so it is left out if that bit is set
    flash.set(0x3FFF, &[0x9543]);
    for (r31, count) in [(0, 1), (0x80, 0)] {
        let mut cpu = Cpu::new(MEGA328);
        cpu.reset(0x3FFE);
        cpu.data_mut()[31] = r31;
        cpu.run(&mut flash, &mut bus, cpu.cycles() + 4);
        assert_eq!(cpu.data()[20], count);
        assert!(cpu.found_nothing() && !cpu.found_nothing(), "it says so once for every time");
    }
}
