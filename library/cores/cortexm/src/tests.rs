//! Whole-core tests: exceptions, time, sleep and faults, driven through `run` like the chip does.

use crate::cpu::{Cpu, Stop};
use crate::{Arch, Bus, BusError, Cycles, Memory, Region, V6m, V6mM0, V7em, V7m, Width};

const FLASH: u32 = 0x0800_0000;
const RAM: u32 = 0x2000_0000;
const THREAD: u32 = FLASH + 0x200;
const HANDLER: u32 = FLASH + 0x400;
const STACK: u32 = RAM + 0x1000;

/// One register at 0x4000_0000 whose bit 0 is the level of IRQ 5.
#[derive(Default)]
struct Line {
    register: u32,
    raise_at: Option<Cycles>,
}

impl Bus for Line {
    fn read(&mut self, _: &mut Memory, address: u32, _: Width, _: Cycles) -> Result<u32, BusError> {
        if address == 0x4000_0000 { Ok(self.register) } else { Err(BusError) }
    }
    fn write(&mut self, _: &mut Memory, address: u32, _: Width, value: u32, _: Cycles) -> Result<(), BusError> {
        if address != 0x4000_0000 {
            return Err(BusError);
        }
        self.register = value;
        Ok(())
    }
    fn deadline(&self) -> Cycles {
        self.raise_at.unwrap_or(Cycles::MAX)
    }
    fn tick(&mut self, _: &mut Memory, now: Cycles) {
        if self.raise_at.is_some_and(|at| at <= now) {
            self.register = 1;
            self.raise_at = None;
        }
    }
    fn irq_lines(&self) -> [u32; 4] {
        [(self.register & 1) << 5, 0, 0, 0]
    }
}

/// A core out of reset with every vector pointing at `handler`.
fn machine(thread: &[u16], handler: &[u16]) -> (Cpu, Memory) {
    let (mut cpu, mem) = machine_of::<V7em>(thread, handler);
    cpu.scs.cpacr = 0xF0_0000;
    (cpu, mem)
}

fn machine_of<A: Arch>(thread: &[u16], handler: &[u16]) -> (Cpu<A>, Memory) {
    let mut mem = Memory::new(vec![
        Region { base: FLASH, data: vec![0; 0x1000], writable: false },
        Region { base: RAM, data: vec![0; 0x1000], writable: true },
    ]);
    mem.set_alias(FLASH);
    mem.write_u32(FLASH, STACK).unwrap();
    mem.write_u32(FLASH + 4, THREAD | 1).unwrap();
    for vector in 2..16 + 128 {
        mem.write_u32(FLASH + vector * 4, HANDLER | 1).unwrap();
    }
    for (base, code) in [(THREAD, thread), (HANDLER, handler)] {
        for (address, &halfword) in (base..).step_by(2).zip(code) {
            mem.write_u16(address, halfword).unwrap();
        }
    }
    let mut cpu = Cpu::<A>::new();
    cpu.reset(&mem);
    (cpu, mem)
}

/// Recognizable values everywhere an exception could disturb.
fn mark(cpu: &mut Cpu) {
    for (index, register) in (1..).zip(&mut cpu.r[..13]) {
        *register = index * 0x0101_0101;
    }
    cpu.r[14] = 0xAAAA_AAAA;
    for (index, register) in (1..).zip(&mut cpu.s) {
        *register = index * 0x1111;
    }
    cpu.set_nzcv(0xA000_0000);
    cpu.set_fpscr(0x5000_0010);
}

fn registers(cpu: &Cpu) -> ([u32; 15], [u32; 32], [u32; 2]) {
    let core = std::array::from_fn(|index| cpu.r[index]);
    (core, cpu.s, [cpu.apsr(), cpu.fpscr | cpu.fp_flags])
}

/// Take IRQ 5 from thread code and come back, with SP at every word alignment, with and without an FPU context,
/// with lazy and immediate stacking.
#[test]
fn exception_return_restores_everything_including_sp() {
    // nop; b .
    let thread = [0xBF00, 0xE7FE];
    // vmov s3, r1; msr apsr_nzcvq, r1; movs r0, #0; mov r12, r0; bx lr
    let handler = [0xEE01, 0x1A90, 0xF381, 0x8800, 0x2000, 0x4684, 0x4770];
    for sp in [STACK - 0x100, STACK - 0xFC] {
        for fp_context in [false, true] {
            for lazy in [false, true] {
                let (mut cpu, mut mem) = machine(&thread, &handler);
                mark(&mut cpu);
                cpu.r[13] = sp;
                cpu.fp_context = fp_context;
                cpu.scs.fpccr = (1 << 31) | (u32::from(lazy) << 30);
                cpu.scs.enabled[0] = 1 << 5;
                cpu.scs.pending[0] = 1 << 5;
                cpu.check_exceptions = true;
                let before = registers(&cpu);

                cpu.set_breakpoint(HANDLER, true);
                assert_eq!(cpu.run(&mut mem, &mut Line::default(), 1000), Stop::Breakpoint { pc: HANDLER });
                let frame = if fp_context { 0x68 } else { 0x20 };
                assert_eq!(cpu.reg(13), (sp - frame) & !7);
                assert_eq!(cpu.reg(14), if fp_context { 0xFFFF_FFE9 } else { 0xFFFF_FFF9 });
                assert_eq!(cpu.active_exception(), 21);
                assert_eq!((mem.read_u32(cpu.reg(13) + 28).unwrap() >> 9) & 1, (sp >> 2) & 1);

                assert_eq!(cpu.run(&mut mem, &mut Line::default(), 1000), Stop::Deadline);
                assert_eq!(cpu.active_exception(), 0);
                assert_eq!(cpu.scs.fpcar != 0, fp_context && lazy, "FPCAR belongs to lazy stacking");
                let mut after = registers(&cpu);
                if !fp_context {
                    after.1[3] = before.1[3]; // no context to preserve, so the handler's S3 stays
                }
                assert_eq!(after, before, "sp {sp:#x}, fp {fp_context}, lazy {lazy}");
                assert_eq!(cpu.fp_context, fp_context);
            }
        }
    }
}

const PERIPHERAL: u32 = 0x4000_0000;

fn write(cpu: &mut Cpu, address: u32, value: u32) {
    cpu.private_write(address, Width::Word, value, cpu.cycles).unwrap();
}

/// R4 points at RAM, R5 at the peripheral, everything else is zero. IRQ 5 is enabled.
fn prepare(cpu: &mut Cpu) {
    cpu.r[4] = RAM;
    cpu.r[5] = PERIPHERAL;
    write(cpu, 0xE000_E100, 1 << 5);
}

fn run<A: Arch>(cpu: &mut Cpu<A>, mem: &mut Memory, bus: &mut Line, cycles: Cycles) -> Stop {
    cpu.run(mem, bus, cpu.cycles + cycles)
}

/// ldr r0, [r4]; adds r0, #1; str r0, [r4]; movs r1, #0; str r1, [r5]; bx lr
const COUNT_AND_CLEAR: [u16; 6] = [0x6820, 0x3001, 0x6020, 0x2100, 0x6029, 0x4770];
/// The same without touching the peripheral.
const COUNT: [u16; 4] = [0x6820, 0x3001, 0x6020, 0x4770];

#[test]
fn level_interrupt_comes_back_until_the_line_drops() {
    // as COUNT_AND_CLEAR, but clears the line only the third time: cmp r0, #3; bne to the bx
    let handler = [0x6820, 0x3001, 0x6020, 0x2803, 0xD101, 0x2100, 0x6029, 0x4770];
    let (mut cpu, mut mem) = machine(&[0xE7FE], &handler);
    prepare(&mut cpu);
    let mut bus = Line { register: 0, raise_at: Some(100) };
    assert_eq!(run(&mut cpu, &mut mem, &mut bus, 90), Stop::Deadline);
    assert_eq!(mem.read_u32(RAM), Ok(0));
    assert_eq!(run(&mut cpu, &mut mem, &mut bus, 1000), Stop::Deadline);
    assert_eq!(mem.read_u32(RAM), Ok(3));
    assert_eq!((cpu.active_exception(), cpu.reg(13), cpu.pc()), (0, STACK, THREAD));
}

#[test]
fn wfi_jumps_to_the_interrupt_and_primask_only_delays_the_handler() {
    // cpsid i; wfi; adds r6, #1; cpsie i; nop; b .
    let thread = [0xB672, 0xBF30, 0x3601, 0xB662, 0xBF00, 0xE7FE];
    // str r6, [r4]; movs r1, #0; str r1, [r5]; bx lr
    let (mut cpu, mut mem) = machine(&thread, &[0x6026, 0x2100, 0x6029, 0x4770]);
    prepare(&mut cpu);
    let mut bus = Line { register: 0, raise_at: Some(1_000_000) };
    run(&mut cpu, &mut mem, &mut bus, 999_999);
    assert!(cpu.instructions() < 10, "slept through {} instructions", cpu.instructions());
    assert_eq!(cpu.reg(6), 0);
    run(&mut cpu, &mut mem, &mut bus, 1000);
    assert_eq!((cpu.reg(6), mem.read_u32(RAM)), (1, Ok(1)));
}

#[test]
fn wfe_consumes_an_event_before_it_sleeps() {
    // sev; wfe; adds r6, #1; wfe; adds r6, #1; b .
    let (mut cpu, mut mem) = machine(&[0xBF40, 0xBF20, 0x3601, 0xBF20, 0x3601, 0xE7FE], &COUNT_AND_CLEAR);
    prepare(&mut cpu);
    let mut bus = Line { register: 0, raise_at: Some(500) };
    run(&mut cpu, &mut mem, &mut bus, 400);
    assert_eq!(cpu.reg(6), 1);
    run(&mut cpu, &mut mem, &mut bus, 400);
    assert_eq!((cpu.reg(6), mem.read_u32(RAM)), (2, Ok(1)));
}

#[test]
fn priorities_groups_and_basepri_decide_who_preempts() {
    let (mut cpu, mut mem) = machine(&[0xE7FE], &[0xE7FE]);
    let mut bus = Line::default();
    write(&mut cpu, 0xE000_E100, 0b111 << 5);
    // IRQ 5: 0x90, IRQ 6: 0x80, IRQ 7: 0x40
    write(&mut cpu, 0xE000_E404, 0x4080_9000);
    cpu.basepri = 0x90;
    write(&mut cpu, 0xE000_E200, 1 << 5);
    run(&mut cpu, &mut mem, &mut bus, 50);
    assert_eq!(cpu.active_exception(), 0, "BASEPRI masks its own level");
    cpu.basepri = 0;
    // Priority group 4: only the top three bits preempt, so 0x80 cannot interrupt 0x90.
    write(&mut cpu, 0xE000_ED0C, 0x05FA_0400);
    write(&mut cpu, 0xE000_E200, 1 << 5);
    run(&mut cpu, &mut mem, &mut bus, 50);
    assert_eq!(cpu.active_exception(), 21);
    write(&mut cpu, 0xE000_E200, 1 << 6);
    run(&mut cpu, &mut mem, &mut bus, 50);
    assert_eq!(cpu.active_exception(), 21);
    write(&mut cpu, 0xE000_ED0C, 0x05FA_0300);
    run(&mut cpu, &mut mem, &mut bus, 50);
    assert_eq!(cpu.active_exception(), 22);
    write(&mut cpu, 0xE000_E200, 1 << 7);
    run(&mut cpu, &mut mem, &mut bus, 50);
    assert_eq!((cpu.active_exception(), cpu.scs.active[0]), (23, 0b111 << 5));
    assert_eq!((cpu.private_read(0xE000_ED04, Width::Word, 0).unwrap() >> 11) & 1, 0, "RETTOBASE while nested");
}

#[test]
fn systick_interrupts_at_its_period() {
    let (mut cpu, mut mem) = machine(&[0xE7FE], &COUNT);
    prepare(&mut cpu);
    write(&mut cpu, 0xE000_E014, 99);
    write(&mut cpu, 0xE000_E018, 0);
    write(&mut cpu, 0xE000_E010, 7);
    run(&mut cpu, &mut mem, &mut Line::default(), 10_050);
    assert_eq!(mem.read_u32(RAM), Ok(100));
}

#[test]
fn an_interrupt_inside_an_it_block_resumes_in_the_middle() {
    // itttt eq; streq r7, [r5] raises the line; addeq r6, #1 three times; b .
    let (mut cpu, mut mem) = machine(&[0xBF01, 0x602F, 0x3601, 0x3601, 0x3601, 0xE7FE], &COUNT_AND_CLEAR);
    prepare(&mut cpu);
    cpu.r[7] = 1;
    cpu.set_nzcv(1 << 30);
    cpu.set_breakpoint(HANDLER, true);
    let mut bus = Line::default();
    assert_eq!(run(&mut cpu, &mut mem, &mut bus, 100), Stop::Breakpoint { pc: HANDLER });
    let stacked = mem.read_u32(cpu.reg(13) + 28).unwrap();
    assert_eq!(cpu.reg(6), 0);
    assert_ne!(stacked & 0x0600_FC00, 0, "ITSTATE must be in the frame");
    run(&mut cpu, &mut mem, &mut bus, 200);
    assert_eq!((cpu.reg(6), mem.read_u32(RAM), cpu.pc()), (3, Ok(1), THREAD + 10));
    assert_eq!(cpu.apsr(), 1 << 30, "adds does not set flags inside IT");
}

#[test]
fn breakpoints_work_inside_it_blocks_and_step_over() {
    // it eq; addeq r6, #1; b .
    let (mut cpu, mut mem) = machine(&[0xBF08, 0x3601, 0xE7FE], &[]);
    cpu.set_nzcv(1 << 30);
    cpu.set_breakpoint(THREAD + 2, true);
    let mut bus = Line::default();
    assert_eq!(run(&mut cpu, &mut mem, &mut bus, 100), Stop::Breakpoint { pc: THREAD + 2 });
    assert_eq!(cpu.reg(6), 0);
    assert_eq!(run(&mut cpu, &mut mem, &mut bus, 100), Stop::Deadline);
    assert_eq!(cpu.reg(6), 1);
}

#[test]
fn thread_mode_can_use_the_process_stack() {
    // msr psp, r0; movs r1, #2; msr control, r1; isb; svc 0; b .
    let thread = [0xF380, 0x8809, 0x2102, 0xF381, 0x8814, 0xF3BF, 0x8F6F, 0xDF00, 0xE7FE];
    let (mut cpu, mut mem) = machine(&thread, &COUNT);
    prepare(&mut cpu);
    cpu.r[0] = RAM + 0x800;
    cpu.set_breakpoint(HANDLER, true);
    let mut bus = Line::default();
    assert_eq!(run(&mut cpu, &mut mem, &mut bus, 100), Stop::Breakpoint { pc: HANDLER });
    assert_eq!((cpu.active_exception(), cpu.reg(13), cpu.reg(14)), (11, STACK, 0xFFFF_FFFD));
    assert_eq!(mem.read_u32(RAM + 0x800 - 8), Ok(THREAD + 16), "return address is after the SVC");
    run(&mut cpu, &mut mem, &mut bus, 100);
    assert_eq!((cpu.reg(13), cpu.other_sp, mem.read_u32(RAM)), (RAM + 0x800, STACK, Ok(1)));
}

/// Run one instruction that should fault; returns the exception taken, CFSR and HFSR.
fn fault(thread: &[u16], usage_enabled: bool, setup: impl FnOnce(&mut Cpu)) -> (u32, u32, u32, Cpu) {
    let (mut cpu, mut mem) = machine(thread, &[0xE7FE]);
    if usage_enabled {
        write(&mut cpu, 0xE000_ED24, 7 << 16);
    }
    setup(&mut cpu);
    cpu.set_breakpoint(HANDLER, true);
    assert_eq!(run(&mut cpu, &mut mem, &mut Line::default(), 100), Stop::Breakpoint { pc: HANDLER });
    assert_eq!(mem.read_u32(cpu.reg(13) + 24), Ok(THREAD), "stacked PC is the faulting instruction");
    (cpu.active_exception(), cpu.scs.cfsr, cpu.scs.hfsr, cpu)
}

#[test]
fn faults_set_their_status_and_escalate_when_disabled() {
    const FORCED: u32 = 1 << 30;
    let undefined = [0xDE00];
    let (exception, cfsr, hfsr, cpu) = fault(&undefined, false, |_| {});
    assert_eq!((exception, cfsr, hfsr), (3, 1 << 16, FORCED));
    assert!(cpu.last_fault().unwrap().contains("undefined instruction 0xde00 at PC 0x08000200"));
    let (exception, cfsr, hfsr, _) = fault(&undefined, true, |_| {});
    assert_eq!((exception, cfsr, hfsr), (6, 1 << 16, 0));

    // ldr r0, [r1] from nowhere
    let (exception, cfsr, _, cpu) = fault(&[0x6808], true, |cpu| cpu.r[1] = 0x5000_0000);
    assert_eq!((exception, cfsr, cpu.scs.bfar), (5, 0x8200, 0x5000_0000));
    // ldmia r1!, {r0, r2}; ldrd r0, r2, [r1]; vldr s0, [r1]: all want alignment
    for code in [&[0xC905][..], &[0xE9D1, 0x0200], &[0xED91, 0x0A00]] {
        let (exception, cfsr, _, cpu) = fault(code, true, |cpu| cpu.r[1] = RAM + 2);
        assert_eq!((exception, cfsr, cpu.reg(1)), (6, 1 << 24, RAM + 2), "{code:x?}");
    }
    // vadd.f32 s0, s0, s0 with the FPU off
    let (exception, cfsr, ..) = fault(&[0xEE30, 0x0A00], true, |cpu| cpu.scs.cpacr = 0);
    assert_eq!((exception, cfsr), (6, 1 << 19));
    // udiv r0, r0, r1 with CCR.DIV_0_TRP
    let (exception, cfsr, ..) = fault(&[0xFBB0, 0xF0F1], true, |cpu| cpu.scs.ccr |= 1 << 4);
    assert_eq!((exception, cfsr), (6, 1 << 25));
    // bkpt without a debugger
    let (exception, _, hfsr, _) = fault(&[0xBE00], true, |_| {});
    assert_eq!((exception, hfsr), (3, 1 << 31));
}

#[test]
fn a_fault_in_the_hard_fault_handler_locks_up_with_a_reason() {
    let (mut cpu, mut mem) = machine(&[0xDE01], &[0xDE02]);
    let Stop::Lockup { pc, reason } = run(&mut cpu, &mut mem, &mut Line::default(), 100) else {
        panic!("should lock up");
    };
    assert_eq!(pc, HANDLER);
    assert!(reason.contains("0xde02") && reason.contains("0xde01"), "{reason}");
}

#[test]
fn erased_flash_locks_up() {
    let mut mem = Memory::new(vec![Region { base: FLASH, data: vec![0xFF; 0x1000], writable: false }]);
    mem.set_alias(FLASH);
    let mut cpu: Cpu = Cpu::new();
    cpu.reset(&mem);
    assert!(matches!(run(&mut cpu, &mut mem, &mut Line::default(), 100), Stop::Lockup { .. }));
}

#[test]
fn reset_request_stops_and_reset_keeps_time() {
    // str r1, [r0]; b .
    let (mut cpu, mut mem) = machine(&[0x6001, 0xE7FE], &[]);
    cpu.r[0] = 0xE000_ED0C;
    cpu.r[1] = 0x05FA_0004;
    assert_eq!(run(&mut cpu, &mut mem, &mut Line::default(), 100), Stop::ResetRequested);
    let cycles = cpu.cycles();
    assert!(cycles < 10);
    cpu.reset(&mem);
    assert_eq!((cpu.cycles(), cpu.pc(), cpu.reg(13)), (cycles, THREAD, STACK));
}

#[test]
fn code_runs_from_ram_and_the_alias_and_can_change_itself() {
    // movs r0, #1; strh r2, [r1]; b back to the movs
    let code = [0x2001, 0x800A, 0xE7FC];
    let (mut cpu, mut mem) = machine(&[], &[]);
    for (address, halfword) in (RAM..).step_by(2).zip(code) {
        mem.write_u16(address, halfword).unwrap();
    }
    cpu.pc = RAM;
    cpu.r[1] = RAM;
    cpu.r[2] = 0x2007; // movs r0, #7
    run(&mut cpu, &mut mem, &mut Line::default(), 50);
    assert_eq!(cpu.reg(0), 7);

    // ldr r0, [pc, #0]; b .; .word: through the alias at zero
    let (mut cpu, mut mem) = machine(&[0x4800, 0xE7FE, 0x5678, 0x1234], &[]);
    cpu.pc = THREAD - FLASH;
    run(&mut cpu, &mut mem, &mut Line::default(), 50);
    assert_eq!((cpu.reg(0), cpu.pc()), (0x1234_5678, THREAD - FLASH + 2));
}

/// Whatever is in memory, `run` comes back and nothing panics (overflow checks are on in tests).
#[test]
fn random_code_never_panics() {
    let mut state = 0x1234_5678_9ABC_DEF0u64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 16) as u32
    };
    for _ in 0..3000 {
        let flash: Vec<u8> = (0..0x400).flat_map(|_| next().to_le_bytes()).collect();
        let (mut cpu, mut mem) = machine(&[], &[]);
        mem.write(FLASH, &flash).unwrap();
        for vector in 0..98 {
            let target = if vector == 0 { RAM + 0x800 } else { (FLASH + 0x200 + (next() & 0x7FF)) | 1 };
            mem.write_u32(FLASH + vector * 4, target).unwrap();
        }
        cpu.reset(&mem);
        cpu.scs.cpacr = 0xF0_0000;
        for register in &mut cpu.r[..13] {
            *register = match next() & 3 {
                0 => next(),
                1 => 0xE000_E000 + (next() & 0xFFC),
                _ => RAM + (next() & 0xFFF),
            };
        }
        let mut bus = Line { register: next(), raise_at: Some(300) };
        for _ in 0..4 {
            let start = cpu.cycles();
            match run(&mut cpu, &mut mem, &mut bus, 500) {
                Stop::Deadline => assert!(cpu.cycles() >= start + 500),
                Stop::ResetRequested => cpu.reset(&mem),
                Stop::Lockup { reason, .. } => {
                    assert!(reason.contains("PC"), "{reason}");
                    break;
                }
                Stop::Breakpoint { .. } | Stop::Held { .. } => panic!("no breakpoints were set"),
            }
        }
    }
}

#[test]
fn special_registers_read_back() {
    // mrs r0, xpsr; mrs r1, msp; mrs r2, psp; mrs r3, primask; mrs r6, basepri; mrs r7, control; b .
    let thread = [0xF3EF, 0x8003, 0xF3EF, 0x8108, 0xF3EF, 0x8209, 0xF3EF, 0x8310, 0xF3EF, 0x8611, 0xF3EF, 0x8714, 0xE7FE];
    let (mut cpu, mut mem) = machine(&thread, &[]);
    cpu.set_nzcv(0xA000_0000);
    cpu.other_sp = RAM + 0x40;
    cpu.primask = true;
    cpu.write_special(17, 0x5F); // four priority bits
    cpu.write_special(18, 0x70); // BASEPRI_MAX only ever raises the mask
    cpu.fp_context = true;
    run(&mut cpu, &mut mem, &mut Line::default(), 50);
    assert_eq!([cpu.reg(0), cpu.reg(1), cpu.reg(2)], [0xA000_0000, STACK, RAM + 0x40]);
    assert_eq!([cpu.reg(3), cpu.reg(6), cpu.reg(7)], [1, 0x50, 4]);
    cpu.write_special(18, 0x20);
    assert_eq!(cpu.read_special(17), 0x20);

    // Unprivileged code sees and changes nothing but the flags.
    cpu.write_special(20, 1);
    cpu.write_special(16, 0);
    cpu.write_special(17, 0);
    assert_eq!((cpu.primask, cpu.basepri, cpu.read_special(16), cpu.read_special(8)), (true, 0x20, 0, 0));
}

/// Encodings that belong to other cores: accepting one would hide a corrupted or wrongly built image.
#[test]
fn foreign_instructions_are_undefined() {
    for code in [
        [0xEC42, 0x1B3C], // vmov d28, r1, r2: there is no D28
        [0xEE30, 0x0B01], // vadd.f64
        [0xEEB7, 0x0A40], // vrintx.f32, FPv5
        [0xFE00, 0x0A01], // vseleq.f32, FPv5
        [0xE8C4, 0x5879], // strexd
        [0xF900, 0x000F], // vst4, NEON
        [0xF7F0, 0xA000], // udf.w
        [0xB650, 0xBF00], // setend
        [0xDE00, 0xBF00], // udf
    ] {
        let (exception, cfsr, ..) = fault(&code, true, |_| {});
        assert_eq!((exception, cfsr), (6, 1 << 16), "{code:04X?}");
    }
}

#[test]
fn a_skipped_undefined_instruction_is_skipped_whole() {
    // ite eq; vadd.f64 (undefined here); addne r6, #1; adds r6, #2; b .
    let (mut cpu, mut mem) = machine(&[0xBF0C, 0xEE30, 0x0B01, 0x3601, 0x3602, 0xE7FE], &[]);
    cpu.set_nzcv(0);
    run(&mut cpu, &mut mem, &mut Line::default(), 50);
    assert_eq!((cpu.reg(6), cpu.pc()), (3, THREAD + 10));
}

/// The monitor of a Cortex-M4 holds no address: any STREX after an LDREX succeeds, once. (TRM DDI 0439B)
#[test]
fn exclusive_monitor_ignores_the_address() {
    // ldrex r0, [r4]; strex r1, r2, [r4, #64]; strex r3, r2, [r4, #64]; b .
    let (mut cpu, mut mem) = machine(&[0xE854, 0x0F00, 0xE844, 0x2110, 0xE844, 0x2310, 0xE7FE], &[]);
    prepare(&mut cpu);
    (cpu.r[1], cpu.r[2]) = (9, 77);
    run(&mut cpu, &mut mem, &mut Line::default(), 50);
    assert_eq!((cpu.reg(1), cpu.reg(3), mem.read_u32(RAM + 64)), (0, 1, Ok(77)));
}

#[test]
fn faultmask_cannot_be_set_in_the_nmi_handler() {
    // cpsid f; msr faultmask, r6; bx lr. FAULTMASK survives the return from an NMI, so it would stay set for good.
    let (mut cpu, mut mem) = machine(&[0xE7FE], &[0xB671, 0xF386, 0x8813, 0x4770]);
    cpu.r[6] = 1;
    write(&mut cpu, 0xE000_ED04, 1 << 31);
    run(&mut cpu, &mut mem, &mut Line::default(), 200);
    assert_eq!((cpu.active_exception(), cpu.faultmask), (0, false));

    // In thread mode it works both ways: cpsid f; nop; cpsie f; b .
    let (mut cpu, mut mem) = machine(&[0xB671, 0xBF00, 0xB661, 0xE7FE], &[]);
    cpu.set_breakpoint(THREAD + 4, true);
    run(&mut cpu, &mut mem, &mut Line::default(), 200);
    assert!(cpu.faultmask);
    run(&mut cpu, &mut mem, &mut Line::default(), 200);
    assert!(!cpu.faultmask);
}

#[test]
fn a_bad_exception_return_chains_into_the_fault_without_a_new_frame() {
    // The IRQ handler loads a return value that does not exist: ldr r0, [pc, #0]; bx r0; .word 0xFFFF_FFF5
    let (mut cpu, mut mem) = machine(&[0xE7FE], &[0x4800, 0x4700, 0xFFF5, 0xFFFF]);
    let usage = HANDLER + 0x100;
    mem.write_u16(usage, 0xE7FE).unwrap();
    mem.write_u32(FLASH + 6 * 4, usage | 1).unwrap();
    write(&mut cpu, 0xE000_ED24, 7 << 16);
    write(&mut cpu, 0xE000_E100, 1 << 5);
    write(&mut cpu, 0xE000_E200, 1 << 5);
    cpu.set_breakpoint(usage, true);
    assert_eq!(run(&mut cpu, &mut mem, &mut Line::default(), 200), Stop::Breakpoint { pc: usage });
    assert_eq!((cpu.active_exception(), cpu.scs.cfsr), (6, 1 << 18));
    assert_eq!((cpu.reg(13), cpu.reg(14)), (STACK - 0x20, 0xFFFF_FFF5));
    assert_eq!(cpu.scs.active_count(), 1, "the interrupt is over");
}

/// Which exception this code ends in and CFSR, on a core of this kind.
fn end_of<A: Arch>(code: &[u16]) -> (u32, u32) {
    let (mut cpu, mut mem) = machine_of::<A>(code, &[0xE7FE]);
    cpu.scs.fault_enable = if A::V6M { 0 } else { 0x7_0000 };
    cpu.r[1] = RAM + 1;
    run(&mut cpu, &mut mem, &mut Line::default(), 60);
    (cpu.exception, cpu.scs.cfsr)
}

/// What the smaller cores lack ends in a fault, as in the chips: a program for another core does not run by accident.
#[test]
fn smaller_cores_refuse_what_they_do_not_have() {
    const UNDEFINED: u32 = 1 << 16;
    const NO_COPROCESSOR: u32 = 1 << 19;
    // ldr r0, =0xE000ED88; ldr r2, =0x00F00000; str r2, [r0]; vadd.f32 s0, s0, s0
    let fpu = [0x4802, 0x4A03, 0x6002, 0xEE30, 0x0A00, 0xE7FE, 0xED88, 0xE000, 0x0000, 0x00F0];
    assert_eq!(end_of::<V7em>(&fpu), (0, 0), "switched on and there");
    assert_eq!(end_of::<V7m>(&fpu), (6, NO_COPROCESSOR), "no FPU to switch on");
    // uadd8 r0, r0, r0
    let dsp = [0xFA80, 0xF040, 0xE7FE];
    assert_eq!(end_of::<V7em>(&dsp), (0, 0));
    assert_eq!(end_of::<V7m>(&dsp), (6, UNDEFINED));
    // movw r0, #1: ARMv7-M has it, ARMv6-M has not, and knows no other fault than the hard fault
    let wide = [0xF240, 0x0001, 0xE7FE];
    assert_eq!(end_of::<V7m>(&wide), (0, 0));
    assert_eq!(end_of::<V6m>(&wide).0, 3);
    assert_eq!(end_of::<V6mM0>(&wide).0, 3);
    // ldr r0, [r1] at an odd address
    let odd = [0x6808, 0xE7FE];
    assert_eq!(end_of::<V7m>(&odd), (0, 0));
    assert_eq!(end_of::<V6mM0>(&odd).0, 3);
}

/// A line of the fourth word, which only large chips have, and only if the chip has so many.
#[test]
fn an_interrupt_beyond_the_first_96() {
    struct Late;
    impl Bus for Late {
        fn read(&mut self, _: &mut Memory, _: u32, _: Width, _: Cycles) -> Result<u32, BusError> {
            Err(BusError)
        }
        fn write(&mut self, _: &mut Memory, _: u32, _: Width, _: u32, _: Cycles) -> Result<(), BusError> {
            Err(BusError)
        }
        fn deadline(&self) -> Cycles {
            Cycles::MAX
        }
        fn tick(&mut self, _: &mut Memory, _: Cycles) {}
        fn irq_lines(&self) -> [u32; 4] {
            [0, 0, 0, 1 << 5]
        }
    }
    // ldr r0, =0xE000E100; movs r2, #32; str r2, [r0, #12]; b .
    let code = [0x4801, 0x2220, 0x60C2, 0xE7FE, 0xE100, 0xE000];
    for (interrupts, exception) in [(102, 16 + 101), (101, 0)] {
        let (_, mut mem) = machine_of::<V7em>(&code, &[0xE7FE]);
        let mut cpu = Cpu::<V7em>::of(crate::Identity { interrupts, device_id: 0x469 });
        cpu.reset(&mem);
        assert_eq!(cpu.run(&mut mem, &mut Late, 60), Stop::Deadline);
        assert_eq!(cpu.exception, exception, "with {interrupts} interrupts");
    }
}

/// An application behind a bootloader gets its own stack and vectors.
#[test]
fn a_program_can_start_elsewhere() {
    let (mut cpu, mut mem) = machine_of::<V7m>(&[0xE7FE], &[0xE7FE]);
    let table = FLASH + 0x800;
    mem.write_u32(table, STACK - 64).unwrap();
    mem.write_u32(table + 4, (table + 0x101) & !1 | 1).unwrap();
    mem.write_u16(table + 0x100, 0xE7FE).unwrap();
    cpu.start_at(&mem, table);
    run(&mut cpu, &mut mem, &mut Line::default(), 20);
    assert_eq!((cpu.pc(), cpu.reg(13), cpu.scs.vtor), (table + 0x100, STACK - 64, table));
}

/// A bus that somebody else has from a certain cycle on, and that remembers every access.
struct Shared {
    held_from: Cycles,
    seen: Vec<(Cycles, u32)>,
}
impl Bus for Shared {
    fn read(&mut self, _: &mut Memory, address: u32, _: Width, now: Cycles) -> Result<u32, BusError> {
        assert!(now <= self.held_from); // the second word of a block comes a cycle after the first
        self.seen.push((now, address));
        Ok(now as u32)
    }
    fn write(&mut self, _: &mut Memory, address: u32, _: Width, value: u32, now: Cycles) -> Result<(), BusError> {
        assert!(now <= self.held_from); // the second word of a block comes a cycle after the first
        self.seen.push((now, address ^ value));
        Ok(())
    }
    fn deadline(&self) -> Cycles {
        Cycles::MAX
    }
    fn tick(&mut self, _: &mut Memory, _: Cycles) {}
    fn held_from(&self) -> Cycles {
        self.held_from
    }
    fn irq_lines(&self) -> [u32; 4] {
        [0; 4]
    }
}

/// A core that has to wait with every access until its turn does what one does that has the bus for itself, in the same cycles.
#[test]
fn a_held_bus_changes_nothing() {
    // r0 = 0x4000_0000, r1 = RAM; loop: ldr r2,[r0]; adds r3,r3,r2; str r3,[r1]; str r3,[r0,#4]; ldmia r0!,{r4,r5}; subs r0,#8; muls; b loop
    let program = [0x2001, 0x0780, 0x2101, 0x0749, 0x6802, 0x189B, 0x600B, 0x6043, 0xC830, 0x3808, 0x4363, 0xE7F7];
    let run = |step: Option<Cycles>| {
        let (mut cpu, mut mem) = machine_of::<V6m>(&program, &[0xE7FE]);
        let mut bus = Shared { held_from: Cycles::MAX, seen: Vec::new() };
        if let Some(step) = step {
            let mut held = 0;
            for until in (0..2_000).step_by(step as usize) {
                bus.held_from = until;
                while let Stop::Held { at } = cpu.run(&mut mem, &mut bus, 2_000) {
                    assert!(at >= bus.held_from && cpu.cycles() <= at);
                    held += 1;
                    if at >= until + step {
                        break;
                    }
                    bus.held_from = at + 1;
                }
            }
            assert!(held > 200, "{held}");
        }
        bus.held_from = Cycles::MAX;
        assert_eq!(cpu.run(&mut mem, &mut bus, 2_000), Stop::Deadline);
        (cpu.cycles(), cpu.pc(), cpu.instructions(), cpu.r, mem.read_u32(RAM), bus.seen)
    };
    let alone = run(None);
    assert!(alone.5.len() > 400);
    for step in [1, 3, 10, 250] {
        assert_eq!(run(Some(step)), alone, "{step}");
    }
}

/// Now and then changes its register, or a word in memory as a DMA does, and tells nobody.
struct Quiet {
    next: Cycles,
    register: u32,
    is_quiet: bool,
    reads: u32,
    seen: Vec<(Cycles, u32)>,
}
impl Bus for Quiet {
    fn read(&mut self, _: &mut Memory, _: u32, _: Width, _: Cycles) -> Result<u32, BusError> {
        self.reads += 1;
        Ok(self.register)
    }
    fn write(&mut self, _: &mut Memory, _: u32, _: Width, value: u32, now: Cycles) -> Result<(), BusError> {
        self.seen.push((now, value));
        Ok(())
    }
    fn deadline(&self) -> Cycles {
        self.next
    }
    fn tick(&mut self, mem: &mut Memory, now: Cycles) {
        self.is_quiet = false;
        self.next = now + 1 + u64::from((now as u32).wrapping_mul(0x9E37_79B9) >> 17);
        match self.next % 3 {
            0 => self.register += 2,
            1 => mem.write_u32(RAM, now as u32 & !1).unwrap(),
            _ => {}
        }
    }
    fn steady(&self, _: u32, _: Cycles) -> Cycles {
        Cycles::MAX
    }
    fn begin_round(&mut self, _: Cycles) {
        self.is_quiet = true;
    }
    fn came_round(&mut self, stored: bool, _: Cycles) -> Cycles {
        if stored || !self.is_quiet { 0 } else { Cycles::MAX }
    }
    fn irq_lines(&self) -> [u32; 4] {
        [0; 4]
    }
}

/// A loop that waits for a word in memory and a register at once is not gone through again and again, and still sees every change in
/// the cycle in which it would have without that.
#[test]
fn waiting_is_skipped_and_nothing_is_missed() {
    fn check<A: Arch>(read: u16, work: &[u16]) {
        // r0 = 0x4000_0000, r1 = RAM; loop: ldr r2,[r1]; `read`; adds r4,r2,r3; push {r4,r5}; pop {r4,r5}; ...
        let mut program = vec![0x2001, 0x0780, 0x2101, 0x0749, 0x680A, read, 0x18D4, 0xB430, 0xBC30];
        program.extend(work);
        // cmp r4,r6; beq loop; mov r6,r4; str r6,[r0,#4]; b loop
        let back = |at: usize| (4 - at as i32 - 2) as u32;
        let at = program.len();
        program.extend([0x42B4, 0xD000 | back(at + 1) as u16 & 0xFF, 0x4626, 0x6046, 0xE000 | back(at + 4) as u16 & 0x7FF]);
        let run = |plain: bool| {
            let (mut cpu, mut mem) = machine_of::<A>(&program, &[0xE7FE]);
            cpu.scs.cpacr = 0xF0_0000;
            cpu.set_plain(plain);
            let mut bus = Quiet { next: 900, register: 1, is_quiet: false, reads: 0, seen: Vec::new() };
            assert_eq!(cpu.run(&mut mem, &mut bus, 3_000_000), Stop::Deadline);
            assert_eq!(cpu.exception, 0);
            ((cpu.cycles(), cpu.pc(), cpu.instructions(), cpu.r, cpu.s, bus.seen), bus.reads)
        };
        let ((plain, all), (skipped, some)) = (run(true), run(false));
        assert!(plain.5.len() > 40 && some * 3 <= all, "{} changes, {some} of {all} reads", plain.5.len());
        assert_eq!(skipped, plain);
    }
    // ldr r3,[r0], or movs r3,#1: a program that only looks into its memory
    let (bus, memory) = (0x6803, 0x2301);
    check::<V6m>(bus, &[]);
    check::<V6m>(memory, &[]);
    check::<V7m>(memory, &[]);
    check::<V7m>(bus, &[0xE9C1, 0x4504]); // strd r4,r5,[r1,#16]
    // cmp r4,r6; ite eq; addeq r5,r4,#1; subne r5,r4,#1; vmov s0,r4; vadd.f32 s1,s0,s0; vstr s1,[r1,#8]; vpush {s0,s1}; vpop {s2,s3}
    check::<V7em>(
        bus,
        &[0x42B4, 0xBF0C, 0x1C65, 0x1E65, 0xEE00, 0x4A10, 0xEE70, 0x0A00, 0xEDC1, 0x0A02, 0xED2D, 0x0A02, 0xECBD, 0x1A02],
    );
}
