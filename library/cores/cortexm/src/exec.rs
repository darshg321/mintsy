//! The hot loop: one big match over decoded instructions.
//!
//! Rare or bulky instructions live in `slow`, `dsp` and `fp` and are never inlined here, so that the common
//! ones keep the loop's state in host registers.
#![allow(clippy::enum_glob_use)]

use crate::alu::{asr, lsl, lsr, ror, shift_carry, signed_saturate, unsigned_saturate};
use crate::cpu::{Cpu, Fault, Sleep};
use crate::op::{FLAG0, FLAG1, Kind, OpCell};
use crate::scs::CCR_DIV_0_TRP;
use crate::softfloat::Env;
use crate::{Arch, Bus, Memory, Width, timing};

/// What the outer loop has to do after an instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flow {
    Next,
    /// An IT instruction: `Cpu::it` describes the block that follows.
    ItBlock,
    Svc,
    /// `Cpu::fault` happened at the instruction PC still points to.
    Fault,
    /// PC is somewhere without code, or the Thumb bit is clear.
    Outside,
}

/// The loop's own state, small enough to stay in host registers.
///
/// Time is a countdown to `Cpu::target`, so that counting and checking are one operation, and instructions are
/// not counted at all: they are the cycles that nothing added to `Cpu::extra_cycles`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Local {
    pub pc: u32,
    /// Cycles until `Cpu::target`.
    pub left: i64,
}

impl<A: Arch> Cpu<A> {
    /// Run until `limit`, or until something needs the outer loop.
    pub(crate) fn run_instructions<B: Bus, const WATCH: bool>(&mut self, mem: &mut Memory, bus: &mut B) -> Flow {
        if !self.thumb {
            return Flow::Outside;
        }
        let mut local = self.enter_loop();
        let flow = 'region: loop {
            let Some((code, base)) = mem.code(local.pc) else { break Flow::Outside };
            let code: &[OpCell] = &code;
            if self.it != 0 {
                let (after, flow) = self.run_it_block::<B, WATCH>(mem, bus, local, code, base);
                local = after;
                if flow != Flow::Next {
                    break flow;
                }
            }
            loop {
                if local.left <= 0 {
                    break 'region Flow::Next;
                }
                if WATCH && !self.watch(mem, bus, &mut local) {
                    break 'region Flow::Next;
                }
                let index = local.pc.wrapping_sub(base) >> 1;
                let Some(op) = code.get(index as usize) else { continue 'region };
                local.left -= 1;
                match self.execute::<B, WATCH>(mem, bus, &mut local, op, op.kind.get()) {
                    Flow::Next => {}
                    Flow::ItBlock => {
                        let (after, flow) = self.run_it_block::<B, WATCH>(mem, bus, local, code, base);
                        local = after;
                        if flow != Flow::Next {
                            break 'region flow;
                        }
                        if self.it != 0 {
                            continue 'region;
                        }
                    }
                    other => {
                        if matches!((other, self.fault), (Flow::Fault, Fault::Held(_))) {
                            local.left += 1; // as if it had not begun
                            if WATCH {
                                self.idle.unwatch();
                            }
                        }
                        break 'region other;
                    }
                }
            }
        };
        self.leave_loop(local);
        flow
    }

    /// Run what is left of the current IT block. `self.it` is up to date whenever this returns, so the block can
    /// be interrupted and resumed anywhere.
    #[inline(never)]
    fn run_it_block<B: Bus, const WATCH: bool>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        mut local: Local,
        code: &[OpCell],
        base: u32,
    ) -> (Local, Flow) {
        while self.it & 15 != 0 {
            if local.left <= 0 {
                return (local, Flow::Next);
            }
            let Some(op) = Self::fetch(mem, code, base, local.pc) else { return (local, Flow::Next) };
            let state = self.it;
            let next = if state & 7 == 0 { 0 } else { state & 0xE0 | (state << 1) & 0x1F };
            local.left -= 1;
            if self.condition(state >> 4) {
                let kind = if op.len() == 2 { op.kind.without_flags() } else { op.kind };
                let flow = self.execute::<B, WATCH>(mem, bus, &mut local, &OpCell::new(op), kind);
                if flow == Flow::Fault {
                    return (local, flow); // ITSTATE still belongs to the faulting instruction
                }
                self.it = next;
                if flow != Flow::Next {
                    return (local, flow);
                }
            } else {
                local.pc = local.pc.wrapping_add(op.len());
                self.it = next;
            }
        }
        self.it = 0;
        (local, Flow::Next)
    }

    /// `execute`, but as a call. For instructions that wrap another.
    #[cold]
    #[inline(never)]
    fn execute_wrapped<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, mut local: Local, raw: u32) -> (Local, Flow) {
        self.idle.spoil();
        let op = crate::decode::decode_raw(raw);
        let kind = if self.it != 0 && op.len() == 2 { op.kind.without_flags() } else { op.kind };
        let flow = self.execute::<B, false>(mem, bus, &mut local, &OpCell::new(op), kind);
        self.r[13] &= !3;
        (local, flow)
    }

    #[inline(always)]
    fn execute<B: Bus, const WATCH: bool>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        local: &mut Local,
        op: &OpCell,
        kind: Kind,
    ) -> Flow {
        use Kind::*;
        let pc = local.pc;
        local.pc = pc.wrapping_add(op.len());

        // Cycles beyond the one that every instruction takes.
        macro_rules! spend {
            ($cycles:expr) => {{
                let cycles: u64 = $cycles;
                local.left -= cycles as i64;
                self.extra_cycles += cycles;
            }};
        }
        // `Cpu::limit` may have moved.
        macro_rules! relimit {
            () => {
                local.left = self.aim(self.now(*local))
            };
        }
        macro_rules! d {
            () => {
                self.r[usize::from(op.a.get() & 15)]
            };
        }
        macro_rules! n {
            () => {
                self.r[usize::from(op.b.get() & 15)]
            };
        }
        macro_rules! m {
            () => {
                self.r[usize::from(op.c.get() & 15)]
            };
        }
        macro_rules! fault {
            ($fault:expr) => {{
                self.fault = $fault;
                local.pc = pc;
                return Flow::Fault;
            }};
        }
        macro_rules! branch {
            ($target:expr) => {{
                local.pc = $target;
                spend!(A::BRANCH);
            }};
        }
        // Branch to an address from a register or memory: bit 0 is the Thumb bit.
        macro_rules! branch_exchange {
            ($target:expr) => {{
                let target: u32 = $target;
                branch!(target & !1);
                if target & 1 == 0 {
                    self.thumb = false;
                    return Flow::Outside;
                }
            }};
        }
        macro_rules! branch_if {
            ($condition:expr) => {
                if $condition {
                    branch!(pc.wrapping_add(op.imm.get()))
                }
            };
        }
        macro_rules! load {
            ($fast:ident, $width:ident, $address:expr) => {{
                let address: u32 = $address;
                spend!(timing::LOAD);
                match mem.$fast(address) {
                    Some(value) => u32::from(value),
                    None if A::V6M => match self.read_v6m::<_, WATCH>(mem, bus, address, Width::$width, self.now(*local)) {
                        Ok((value, cycles)) => {
                            // of these, one is spent already
                            local.left += 1 - cycles as i64;
                            self.extra_cycles = (self.extra_cycles + cycles).wrapping_sub(1);
                            relimit!();
                            value
                        }
                        Err(fault) => {
                            if matches!(fault, Fault::Held(_)) {
                                local.left += timing::LOAD as i64;
                                self.extra_cycles -= timing::LOAD;
                            }
                            fault!(fault)
                        }
                    },
                    None => match self.read_slow(mem, bus, address, Width::$width, self.now(*local)) {
                        Ok(value) => {
                            if WATCH {
                                self.watch_slow_load(mem, bus, address, self.now(*local));
                            }
                            relimit!();
                            value
                        }
                        Err(fault) => fault!(fault),
                    },
                }
            }};
        }
        macro_rules! store {
            ($fast:ident, $width:ident, $int:ty, $address:expr) => {{
                let address: u32 = $address;
                let value = d!();
                if WATCH {
                    self.watch_store(mem, address);
                }
                if mem.$fast(address, value as $int) {
                    if A::V6M {
                        spend!(1);
                    }
                } else if A::V6M {
                    match self.write_v6m::<_, WATCH>(mem, bus, address, Width::$width, value, self.now(*local)) {
                        Ok(cycles) => spend!(cycles),
                        Err(fault) => fault!(fault),
                    }
                    relimit!();
                } else {
                    if WATCH {
                        self.watch_slow_store(mem, address, Width::$width);
                    }
                    if let Err(fault) = self.write_slow(mem, bus, address, Width::$width, value, self.now(*local)) {
                        fault!(fault);
                    }
                    relimit!();
                }
            }};
        }
        // The four addressing modes. `$extend` is the type to sign or zero extend from.
        macro_rules! at_offset {
            () => {
                n!().wrapping_add(op.imm.get())
            };
        }
        macro_rules! at_register {
            () => {
                n!().wrapping_add(m!() << (op.imm.get() & 3))
            };
        }
        macro_rules! load_pre {
            ($fast:ident, $width:ident, $extend:ty) => {{
                let address = at_offset!();
                let value = load!($fast, $width, address);
                n!() = address;
                d!() = value as $extend as u32;
            }};
        }
        macro_rules! load_post {
            ($fast:ident, $width:ident, $extend:ty) => {{
                let address = n!();
                let value = load!($fast, $width, address);
                n!() = address.wrapping_add(op.imm.get());
                d!() = value as $extend as u32;
            }};
        }
        // The registers come from the instruction before the store, which may overwrite that very instruction.
        macro_rules! store_and_move {
            ($fast:ident, $width:ident, $int:ty, $address:expr) => {{
                let (address, moved, base) = ($address, at_offset!(), usize::from(op.b.get() & 15));
                store!($fast, $width, $int, address);
                self.r[base] = moved;
            }};
        }
        macro_rules! literal {
            () => {
                (pc & !3).wrapping_add(op.imm.get())
            };
        }
        // Second operand with its shift, without and with carry out.
        macro_rules! shifted {
            () => {
                shift_carry(m!(), op.imm.get(), self.c).0
            };
        }
        macro_rules! shifted_carry {
            () => {
                shift_carry(m!(), op.imm.get(), self.c)
            };
        }
        // Logical operations take the carry of the immediate (when it was rotated) or of the shifter.
        macro_rules! logic_i {
            ($result:expr) => {{
                let result: u32 = $result;
                self.set_nz(result);
                if op.c.get() & FLAG0 != 0 {
                    self.c = op.imm.get() >> 31 != 0;
                }
                result
            }};
        }
        macro_rules! logic_r {
            ($result:expr) => {{
                let result: u32 = $result;
                self.set_nz(result);
                result
            }};
        }
        macro_rules! logic_x {
            ($operand:ident, $result:expr) => {{
                let ($operand, carry) = shifted_carry!();
                let result: u32 = $result;
                self.set_nz(result);
                self.c = carry;
                result
            }};
        }
        macro_rules! shift_flags {
            ($result:expr) => {{
                let (result, carry) = $result;
                self.set_nz(result);
                self.c = carry;
                d!() = result;
            }};
        }
        macro_rules! fp {
            () => {
                if !self.fp_ready {
                    if let Err(fault) = self.prepare_fp(mem, bus, self.now(*local)) {
                        fault!(fault);
                    }
                }
            };
        }
        macro_rules! sd {
            () => {
                self.s[usize::from(op.a.get() & 31)]
            };
        }
        macro_rules! sn {
            () => {
                self.s[usize::from(op.b.get() & 31)]
            };
        }
        macro_rules! sm {
            () => {
                self.s[usize::from(op.c.get() & 31)]
            };
        }
        // `$addend` and `$product` say what happens to their signs.
        macro_rules! multiply_add {
            ($addend:ident, $product:ident) => {{
                fp!();
                spend!(timing::FP_MULTIPLY_ADD);
                let product = $product(self.fp_mul(sn!(), sm!()));
                sd!() = self.fp_add($addend(sd!()), product);
            }};
        }
        macro_rules! fused {
            ($addend:ident, $factor:ident) => {{
                fp!();
                spend!(timing::FP_MULTIPLY_ADD);
                sd!() = self.fp_mul_add($addend(sd!()), $factor(sn!()), sm!());
            }};
        }
        // After something that may have unmasked a pending exception.
        macro_rules! recheck {
            () => {
                if self.scs.any_ready() {
                    self.check_exceptions = true;
                    self.limit = 0;
                    relimit!();
                }
            };
        }

        match kind {
            Undecoded => {
                if A::V6M {
                    while let Some(line) = mem.missing_code(pc) {
                        if let Some(held) = Self::held(bus, self.now(*local)) {
                            fault!(held);
                        }
                        let cycles = bus.fetch(mem, line, self.now(*local));
                        spend!(cycles);
                    }
                }
                mem.decode::<A>(pc);
                local.pc = pc;
                local.left += 1;
            }
            Undefined => fault!(Fault::Undefined),
            NoCoprocessor => fault!(Fault::NoCoprocessor),
            WriteSp => {
                let start = Local { pc, ..*local };
                let (after, flow) = self.execute_wrapped(mem, bus, start, op.imm.get());
                *local = after;
                return flow;
            }
            Nop if A::V6M => spend!(op.imm.get().into()),
            Nop => {}
            It => {
                self.it = op.imm.get() as u8;
                return Flow::ItBlock;
            }

            AndI => d!() = n!() & op.imm.get(),
            AndR => d!() = n!() & m!(),
            AndX => d!() = n!() & shifted!(),
            AndsI => d!() = logic_i!(n!() & op.imm.get()),
            AndsR => d!() = logic_r!(n!() & m!()),
            AndsX => d!() = logic_x!(operand, n!() & operand),
            BicI => d!() = n!() & !op.imm.get(),
            BicR => d!() = n!() & !m!(),
            BicX => d!() = n!() & !shifted!(),
            BicsI => d!() = logic_i!(n!() & !op.imm.get()),
            BicsR => d!() = logic_r!(n!() & !m!()),
            BicsX => d!() = logic_x!(operand, n!() & !operand),
            OrrI => d!() = n!() | op.imm.get(),
            OrrR => d!() = n!() | m!(),
            OrrX => d!() = n!() | shifted!(),
            OrrsI => d!() = logic_i!(n!() | op.imm.get()),
            OrrsR => d!() = logic_r!(n!() | m!()),
            OrrsX => d!() = logic_x!(operand, n!() | operand),
            OrnI => d!() = n!() | !op.imm.get(),
            OrnR => d!() = n!() | !m!(),
            OrnX => d!() = n!() | !shifted!(),
            OrnsI => d!() = logic_i!(n!() | !op.imm.get()),
            OrnsR => d!() = logic_r!(n!() | !m!()),
            OrnsX => d!() = logic_x!(operand, n!() | !operand),
            EorI => d!() = n!() ^ op.imm.get(),
            EorR => d!() = n!() ^ m!(),
            EorX => d!() = n!() ^ shifted!(),
            EorsI => d!() = logic_i!(n!() ^ op.imm.get()),
            EorsR => d!() = logic_r!(n!() ^ m!()),
            EorsX => d!() = logic_x!(operand, n!() ^ operand),
            MvnI => d!() = !op.imm.get(),
            MvnR => d!() = !m!(),
            MvnX => d!() = !shifted!(),
            MvnsI => d!() = logic_i!(!op.imm.get()),
            MvnsR => d!() = logic_r!(!m!()),
            MvnsX => d!() = logic_x!(operand, !operand),
            MovI => d!() = op.imm.get(),
            MovR => d!() = m!(),
            MovsI => d!() = logic_i!(op.imm.get()),
            MovsR => d!() = logic_r!(m!()),
            TstI => _ = logic_i!(n!() & op.imm.get()),
            TstR => _ = logic_r!(n!() & m!()),
            TstX => _ = logic_x!(operand, n!() & operand),
            TeqI => _ = logic_i!(n!() ^ op.imm.get()),
            TeqR => _ = logic_r!(n!() ^ m!()),
            TeqX => _ = logic_x!(operand, n!() ^ operand),

            AddI => d!() = n!().wrapping_add(op.imm.get()),
            AddR => d!() = n!().wrapping_add(m!()),
            AddX => d!() = n!().wrapping_add(shifted!()),
            AddsI => d!() = self.add_flags(n!(), op.imm.get()),
            AddsR => d!() = self.add_flags(n!(), m!()),
            AddsX => d!() = self.add_flags(n!(), shifted!()),
            SubI => d!() = n!().wrapping_sub(op.imm.get()),
            SubR => d!() = n!().wrapping_sub(m!()),
            SubX => d!() = n!().wrapping_sub(shifted!()),
            SubsI => d!() = self.sub_flags(n!(), op.imm.get()),
            SubsR => d!() = self.sub_flags(n!(), m!()),
            SubsX => d!() = self.sub_flags(n!(), shifted!()),
            RsbI => d!() = op.imm.get().wrapping_sub(n!()),
            RsbR => d!() = m!().wrapping_sub(n!()),
            RsbX => d!() = shifted!().wrapping_sub(n!()),
            RsbsI => d!() = self.sub_flags(op.imm.get(), n!()),
            RsbsR => d!() = self.sub_flags(m!(), n!()),
            RsbsX => d!() = self.sub_flags(shifted!(), n!()),
            AdcI => d!() = self.adc(n!(), op.imm.get()),
            AdcR => d!() = self.adc(n!(), m!()),
            AdcX => d!() = self.adc(n!(), shifted!()),
            AdcsI => d!() = self.adc_flags(n!(), op.imm.get()),
            AdcsR => d!() = self.adc_flags(n!(), m!()),
            AdcsX => d!() = self.adc_flags(n!(), shifted!()),
            SbcI => d!() = self.adc(n!(), !op.imm.get()),
            SbcR => d!() = self.adc(n!(), !m!()),
            SbcX => d!() = self.adc(n!(), !shifted!()),
            SbcsI => d!() = self.adc_flags(n!(), !op.imm.get()),
            SbcsR => d!() = self.adc_flags(n!(), !m!()),
            SbcsX => d!() = self.adc_flags(n!(), !shifted!()),
            CmpI => _ = self.sub_flags(n!(), op.imm.get()),
            CmpR => _ = self.sub_flags(n!(), m!()),
            CmpX => _ = self.sub_flags(n!(), shifted!()),
            CmnI => _ = self.add_flags(n!(), op.imm.get()),
            CmnR => _ = self.add_flags(n!(), m!()),
            CmnX => _ = self.add_flags(n!(), shifted!()),
            Adr => d!() = literal!(),
            ReadPc => {
                let old = if op.b.get() & FLAG0 != 0 { d!() } else { 0 };
                d!() = pc.wrapping_add(op.imm.get()).wrapping_add(old);
            }
            Movt => d!() = d!() & 0xFFFF | op.imm.get(),

            LslI => d!() = m!() << (op.imm.get() & 31),
            LslsI => shift_flags!(lsl(m!(), op.imm.get())),
            LsrI => d!() = lsr(m!(), op.imm.get()).0,
            LsrsI => shift_flags!(lsr(m!(), op.imm.get())),
            AsrI => d!() = asr(m!(), op.imm.get()).0,
            AsrsI => shift_flags!(asr(m!(), op.imm.get())),
            RorI => d!() = m!().rotate_right(op.imm.get()),
            RorsI => shift_flags!(ror(m!(), op.imm.get())),
            Rrx => d!() = (m!() >> 1) | (u32::from(self.c) << 31),
            Rrxs => shift_flags!(((m!() >> 1) | (u32::from(self.c) << 31), m!() & 1 != 0)),
            LslR => d!() = self.shift_register(n!(), m!(), lsl).0,
            LslsR => shift_flags!(self.shift_register(n!(), m!(), lsl)),
            LsrR => d!() = self.shift_register(n!(), m!(), lsr).0,
            LsrsR => shift_flags!(self.shift_register(n!(), m!(), lsr)),
            AsrR => d!() = self.shift_register(n!(), m!(), asr).0,
            AsrsR => shift_flags!(self.shift_register(n!(), m!(), asr)),
            RorR => d!() = n!().rotate_right(m!() & 31),
            RorsR => shift_flags!(self.shift_register(n!(), m!(), ror)),

            Mul => d!() = n!().wrapping_mul(m!()),
            Muls => d!() = logic_r!(n!().wrapping_mul(m!())),
            Mla => d!() = n!().wrapping_mul(m!()).wrapping_add(self.r[(op.imm.get() & 15) as usize]),
            Mls => d!() = self.r[(op.imm.get() & 15) as usize].wrapping_sub(n!().wrapping_mul(m!())),
            Umull | Smull | Umlal | Smlal => {
                let high = (op.imm.get() & 15) as usize;
                let mut result = if matches!(kind, Umull | Umlal) {
                    u64::from(n!()) * u64::from(m!())
                } else {
                    (i64::from(n!() as i32) * i64::from(m!() as i32)) as u64
                };
                if matches!(kind, Umlal | Smlal) {
                    result = result.wrapping_add((u64::from(self.r[high]) << 32) | u64::from(d!()));
                }
                d!() = result as u32;
                self.r[high] = (result >> 32) as u32;
            }
            Udiv => {
                let (dividend, divisor) = (n!(), m!());
                if divisor == 0 && self.scs.ccr & CCR_DIV_0_TRP != 0 {
                    fault!(Fault::DivideByZero);
                }
                spend!(timing::divide(dividend, divisor));
                d!() = dividend.checked_div(divisor).unwrap_or(0);
            }
            Sdiv => {
                let (dividend, divisor) = (n!() as i32, m!() as i32);
                if divisor == 0 && self.scs.ccr & CCR_DIV_0_TRP != 0 {
                    fault!(Fault::DivideByZero);
                }
                spend!(timing::divide(dividend.unsigned_abs(), divisor.unsigned_abs()));
                d!() = if divisor == 0 { 0 } else { dividend.wrapping_div(divisor) as u32 };
            }

            Sxtb => d!() = m!().rotate_right(op.imm.get()) as i8 as u32,
            Sxth => d!() = m!().rotate_right(op.imm.get()) as i16 as u32,
            Uxtb => d!() = m!().rotate_right(op.imm.get()) & 0xFF,
            Uxth => d!() = m!().rotate_right(op.imm.get()) & 0xFFFF,
            Sxtab => d!() = n!().wrapping_add(m!().rotate_right(op.imm.get()) as i8 as u32),
            Sxtah => d!() = n!().wrapping_add(m!().rotate_right(op.imm.get()) as i16 as u32),
            Uxtab => d!() = n!().wrapping_add(m!().rotate_right(op.imm.get()) & 0xFF),
            Uxtah => d!() = n!().wrapping_add(m!().rotate_right(op.imm.get()) & 0xFFFF),
            Ubfx => d!() = (n!() >> (op.imm.get() & 31)) & (u32::MAX >> (31 - (op.c.get() & 31))),
            Sbfx => {
                let unused = 31 - u32::from(op.c.get() & 31);
                d!() = ((n!() >> (op.imm.get() & 31) << unused) as i32 >> unused) as u32;
            }
            Bfi => {
                let field = if op.c.get() & FLAG0 != 0 { 0 } else { n!() << (op.c.get() & 31) };
                d!() = d!() & !op.imm.get() | field & op.imm.get();
            }
            Clz => d!() = m!().leading_zeros(),
            Rbit => d!() = m!().reverse_bits(),
            Rev => d!() = m!().swap_bytes(),
            Rev16 => d!() = m!().swap_bytes().rotate_right(16),
            Revsh => d!() = (m!() as u16).swap_bytes() as i16 as u32,
            Pkhbt => d!() = n!() & 0xFFFF | (m!() << (op.imm.get() & 31)) & 0xFFFF_0000,
            Pkhtb => d!() = n!() & 0xFFFF_0000 | asr(m!(), op.imm.get().max(1)).0 & 0xFFFF,
            Ssat | Usat => {
                let shift = op.imm.get() & 0xFF;
                let value = if op.imm.get() >> 8 == 0 { n!() << (shift & 31) } else { asr(n!(), shift).0 };
                let value = i64::from(value as i32);
                let (result, saturated) = if kind == Ssat {
                    let (result, saturated) = signed_saturate(value, op.c.get().into());
                    (result as u32, saturated)
                } else {
                    unsigned_saturate(value, op.c.get().into())
                };
                d!() = result;
                self.q |= saturated;
            }
            Dsp => self.dsp(op.imm.get()),

            LdrI => d!() = load!(load32, Word, at_offset!()),
            LdrR => d!() = load!(load32, Word, at_register!()),
            LdrPre => load_pre!(load32, Word, u32),
            LdrPost => load_post!(load32, Word, u32),
            LdrL => d!() = load!(load32, Word, literal!()),
            LdrbI => d!() = load!(load8, Byte, at_offset!()),
            LdrbR => d!() = load!(load8, Byte, at_register!()),
            LdrbPre => load_pre!(load8, Byte, u32),
            LdrbPost => load_post!(load8, Byte, u32),
            LdrbL => d!() = load!(load8, Byte, literal!()),
            LdrhI => d!() = load!(load16, Half, at_offset!()),
            LdrhR => d!() = load!(load16, Half, at_register!()),
            LdrhPre => load_pre!(load16, Half, u32),
            LdrhPost => load_post!(load16, Half, u32),
            LdrhL => d!() = load!(load16, Half, literal!()),
            LdrsbI => d!() = load!(load8, Byte, at_offset!()) as i8 as u32,
            LdrsbR => d!() = load!(load8, Byte, at_register!()) as i8 as u32,
            LdrsbPre => load_pre!(load8, Byte, i8),
            LdrsbPost => load_post!(load8, Byte, i8),
            LdrsbL => d!() = load!(load8, Byte, literal!()) as i8 as u32,
            LdrshI => d!() = load!(load16, Half, at_offset!()) as i16 as u32,
            LdrshR => d!() = load!(load16, Half, at_register!()) as i16 as u32,
            LdrshPre => load_pre!(load16, Half, i16),
            LdrshPost => load_post!(load16, Half, i16),
            LdrshL => d!() = load!(load16, Half, literal!()) as i16 as u32,
            StrI => store!(store32, Word, u32, at_offset!()),
            StrR => store!(store32, Word, u32, at_register!()),
            StrbI => store!(store8, Byte, u8, at_offset!()),
            StrbR => store!(store8, Byte, u8, at_register!()),
            StrhI => store!(store16, Half, u16, at_offset!()),
            StrhR => store!(store16, Half, u16, at_register!()),
            StrPre => store_and_move!(store32, Word, u32, at_offset!()),
            StrPost => store_and_move!(store32, Word, u32, n!()),
            StrbPre => store_and_move!(store8, Byte, u8, at_offset!()),
            StrbPost => store_and_move!(store8, Byte, u8, n!()),
            StrhPre => store_and_move!(store16, Half, u16, at_offset!()),
            StrhPost => store_and_move!(store16, Half, u16, n!()),
            LdrPcI => {
                let base = n!();
                let moved = base.wrapping_add(op.imm.get());
                let target = load!(load32, Word, if op.c.get() & FLAG1 != 0 { base } else { moved });
                if op.c.get() != 0 {
                    n!() = moved;
                }
                branch_exchange!(target);
            }
            LdrPcR => branch_exchange!(load!(load32, Word, at_register!())),
            LdrPcL => branch_exchange!(load!(load32, Word, literal!())),

            Push | Pop | PopPc | Ldm | LdmPc | Stm | Ldrd | LdrdL | Strd | VfpBlock => {
                if kind == VfpBlock {
                    fp!();
                }
                // A reference to a copy: passing `op` itself makes the compiler assemble it on every dispatch.
                let copy = op.get();
                if WATCH {
                    self.watch_multiple(mem, &copy);
                }
                match self.multiple(mem, bus, kind, &copy, pc, self.now(*local)) {
                    Ok(cycles) => spend!(cycles),
                    Err(fault) => fault!(fault),
                }
                relimit!();
                if matches!(kind, PopPc | LdmPc) {
                    if A::V6M {
                        spend!(1);
                    }
                    branch_exchange!(self.r[15]);
                }
            }
            Ldrex => {
                let address = n!().wrapping_add(op.imm.get());
                if address & (u32::from(op.c.get()) - 1) != 0 {
                    fault!(Fault::Unaligned(address));
                }
                d!() = match op.c.get() {
                    1 => load!(load8, Byte, address),
                    2 => load!(load16, Half, address),
                    _ => load!(load32, Word, address),
                };
                self.exclusive = true;
            }
            Strex => {
                let address = n!().wrapping_add(op.imm.get() & 0xFFFF);
                if address & (u32::from(op.c.get()) - 1) != 0 {
                    fault!(Fault::Unaligned(address));
                }
                let (mut failed, result) = (1, (op.imm.get() >> 16) & 15);
                if self.exclusive {
                    self.exclusive = false;
                    failed = 0;
                    match op.c.get() {
                        1 => store!(store8, Byte, u8, address),
                        2 => store!(store16, Half, u16, address),
                        _ => store!(store32, Word, u32, address),
                    }
                }
                self.r[result as usize] = failed;
            }
            Clrex => self.exclusive = false,

            B => branch!(pc.wrapping_add(op.imm.get())),
            Beq => branch_if!(self.z == 0),
            Bne => branch_if!(self.z != 0),
            Bcs => branch_if!(self.c),
            Bcc => branch_if!(!self.c),
            Bmi => branch_if!(self.negative()),
            Bpl => branch_if!(!self.negative()),
            Bvs => branch_if!(self.v >> 31 != 0),
            Bvc => branch_if!(self.v >> 31 == 0),
            Bhi => branch_if!(self.c && self.z != 0),
            Bls => branch_if!(!self.c || self.z == 0),
            Bge => branch_if!(!self.less_than()),
            Blt => branch_if!(self.less_than()),
            Bgt => branch_if!(self.z != 0 && !self.less_than()),
            Ble => branch_if!(self.z == 0 || self.less_than()),
            Bl => {
                self.r[14] = pc.wrapping_add(4) | 1;
                branch!(pc.wrapping_add(op.imm.get()));
                if A::V6M {
                    spend!(1);
                }
            }
            Bx => branch_exchange!(m!()),
            Blx => {
                let target = m!();
                self.r[14] = pc.wrapping_add(2) | 1;
                branch_exchange!(target);
            }
            Cbz => branch_if!(n!() == 0),
            Cbnz => branch_if!(n!() != 0),
            Tbb | Tbh => {
                let base = if op.b.get() & 15 == 15 { pc.wrapping_add(4) } else { n!() };
                let entry = if kind == Tbb {
                    load!(load8, Byte, base.wrapping_add(m!()))
                } else {
                    load!(load16, Half, base.wrapping_add(m!() << 1))
                };
                branch!(pc.wrapping_add(4 + entry * 2));
            }
            MovPc => {
                let target = if op.c.get() & 15 == 15 { pc.wrapping_add(4) } else { m!() };
                if target >> 28 == 15 {
                    fault!(Fault::ExecuteNever); // unlike BX, this cannot return from an exception
                }
                branch!(target & !1);
            }
            AddPc => {
                let offset = if op.c.get() & 15 == 15 { pc.wrapping_add(4) } else { m!() };
                branch!(pc.wrapping_add(4).wrapping_add(offset) & !1);
            }

            Svc => return Flow::Svc,
            Bkpt => fault!(Fault::Breakpoint),
            Wfi => {
                self.sleep = Sleep::Interrupt;
                self.check_exceptions = true;
                self.limit = 0;
                relimit!();
            }
            Wfe if self.event => {
                self.event = false;
                self.idle.spoil();
            }
            Wfe => {
                self.sleep = Sleep::Event;
                self.limit = 0;
                relimit!();
            }
            Sev => {
                if A::V6M
                    && let Some(held) = Self::held(bus, self.now(*local))
                {
                    fault!(held);
                }
                self.event = true;
                if A::V6M {
                    bus.send_event();
                    self.idle.spoil();
                }
            }
            Cps => {
                if !self.unprivileged || self.exception != 0 {
                    let mask = op.b.get() & FLAG0 != 0;
                    if op.b.get() & FLAG1 != 0 {
                        self.primask = mask;
                    }
                    if op.c.get() & FLAG0 != 0 {
                        self.set_faultmask(mask);
                    }
                    recheck!();
                }
            }
            Mrs => {
                d!() = self.read_special(op.imm.get());
                if A::V6M {
                    spend!(2);
                }
            }
            Msr => {
                if A::V6M {
                    spend!(2);
                }
                self.write_special(op.imm.get(), n!());
                recheck!();
            }

            Vldr => {
                fp!();
                let address = at_offset!();
                if address % 4 != 0 {
                    fault!(Fault::Unaligned(address)); // unlike LDR
                }
                sd!() = load!(load32, Word, address);
            }
            VldrL => {
                fp!();
                sd!() = load!(load32, Word, literal!());
            }
            Vstr => {
                fp!();
                let address = at_offset!();
                if address % 4 != 0 {
                    fault!(Fault::Unaligned(address));
                }
                if WATCH {
                    self.watch_store(mem, address);
                }
                if !mem.store32(address, sd!()) {
                    if WATCH {
                        self.watch_slow_store(mem, address, Width::Word);
                    }
                    if let Err(fault) = self.write_slow(mem, bus, address, Width::Word, sd!(), self.now(*local)) {
                        fault!(fault);
                    }
                    relimit!();
                }
            }
            VmovToS => {
                fp!();
                sd!() = n!();
            }
            VmovToCore => {
                fp!();
                d!() = sn!();
            }
            VmovR => {
                fp!();
                sd!() = sm!();
            }
            VmovI => {
                fp!();
                sd!() = op.imm.get();
            }
            Vabs => {
                fp!();
                sd!() = sm!() & !(1 << 31);
            }
            Vneg => {
                fp!();
                sd!() = negate(sm!());
            }
            Vadd => {
                fp!();
                sd!() = self.fp_add(sn!(), sm!());
            }
            Vsub => {
                fp!();
                sd!() = self.fp_sub(sn!(), sm!());
            }
            Vmul => {
                fp!();
                sd!() = self.fp_mul(sn!(), sm!());
            }
            Vnmul => {
                fp!();
                sd!() = negate(self.fp_mul(sn!(), sm!()));
            }
            Vdiv => {
                fp!();
                spend!(timing::FP_DIVIDE);
                sd!() = self.fp_div(sn!(), sm!());
            }
            Vsqrt => {
                fp!();
                spend!(timing::FP_DIVIDE);
                sd!() = self.fp_sqrt(sm!());
            }
            Vmla => multiply_add!(keep, keep),
            Vmls => multiply_add!(keep, negate),
            Vnmla => multiply_add!(negate, negate),
            Vnmls => multiply_add!(negate, keep),
            Vfma => fused!(keep, keep),
            Vfms => fused!(keep, negate),
            Vfnma => fused!(negate, negate),
            Vfnms => fused!(negate, keep),
            Vcmp => {
                fp!();
                let other = if op.b.get() & FLAG1 != 0 { 0 } else { sm!() };
                self.fp_compare(sd!(), other, op.b.get() & FLAG0 != 0);
            }
            VmrsApsr => {
                fp!();
                self.set_nzcv(self.fp_flags);
            }
            VcvtToS32 => {
                fp!();
                let value = f32::from_bits(sm!());
                sd!() = if self.fp_host && value.abs() < 2_147_483_648.0 {
                    value as i32 as u32
                } else {
                    self.fp_soft(|env: &mut Env, a, _| env.float_to_fixed(a, 32, 0, false, true), sm!(), 0)
                };
            }
            VcvtToU32 => {
                fp!();
                let value = f32::from_bits(sm!());
                sd!() = if self.fp_host && value > -1.0 && value < 4_294_967_296.0 {
                    value as u32
                } else {
                    self.fp_soft(|env: &mut Env, a, _| env.float_to_fixed(a, 32, 0, true, true), sm!(), 0)
                };
            }
            VcvtFromS32 => {
                fp!();
                sd!() = if self.fp_host {
                    (sm!() as i32 as f32).to_bits()
                } else {
                    self.fp_soft(|env, a, _| env.fixed_to_float((a as i32).into(), 0, false), sm!(), 0)
                };
            }
            VcvtFromU32 => {
                fp!();
                sd!() = if self.fp_host {
                    (sm!() as f32).to_bits()
                } else {
                    self.fp_soft(|env, a, _| env.fixed_to_float(a.into(), 0, false), sm!(), 0)
                };
            }
            VfpOther => {
                fp!();
                self.fp_other(op.imm.get());
            }
        }
        Flow::Next
    }
}

#[inline(always)]
const fn negate(bits: u32) -> u32 {
    bits ^ (1 << 31)
}

#[inline(always)]
const fn keep(bits: u32) -> u32 {
    bits
}
