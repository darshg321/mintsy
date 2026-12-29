//! The hot loop. Cycles are those of the column AVRe in DS40002198 chapter 5.
use crate::alu;
use crate::cpu::{Cpu, Request};
use crate::decode::Code;
use crate::flag::{C, I, T, Z};
use crate::{Bus, Cycles, Flash};

impl Cpu {
    /// Runs until `limit`, or until something happened that `run` has to look at: an access to the bus, a change of SREG by an
    /// access, I set, or a `request`. One instruction at least.
    pub(crate) fn hot<B: Bus>(&mut self, flash: &Flash, bus: &mut B, mut limit: Cycles) {
        let wide = Cycles::from(self.shape.has_wide_pc());
        let (ram_start, ram_bytes, sp_mask) = (self.shape.ram_start, self.shape.ram_bytes, self.shape.sp_mask);
        let mask = self.shape.flash_words - 1;
        let code = flash.code.as_slice();
        // in registers of the computer while the loop runs
        let (mut pc, mut sreg, mut sp, mut time) = (self.pc, self.sreg, self.sp, self.cycles);

        macro_rules! reg {
            ($n:expr) => {
                self.data[usize::from($n)]
            };
        }
        macro_rules! pair {
            ($n:expr) => {
                u16::from_le_bytes([self.data[usize::from($n)], self.data[usize::from($n) + 1]])
            };
        }
        macro_rules! set_pair {
            ($n:expr, $value:expr) => {{
                let [low, high] = u16::to_le_bytes($value);
                self.data[usize::from($n)] = low;
                self.data[usize::from($n) + 1] = high;
            }};
        }
        macro_rules! load {
            ($address:expr, $at:expr) => {{
                let address: u16 = $address;
                if address.wrapping_sub(ram_start) < ram_bytes {
                    self.data[usize::from(address)]
                } else {
                    (self.sreg, self.sp, self.pc, limit) = (sreg, sp, pc, 0);
                    self.load_elsewhere(bus, address, $at)
                }
            }};
        }
        macro_rules! store {
            ($address:expr, $value:expr, $at:expr) => {{
                let (address, value): (u16, u8) = ($address, $value);
                if address.wrapping_sub(ram_start) < ram_bytes {
                    self.data[usize::from(address)] = value;
                } else {
                    (self.sreg, self.sp, self.pc, limit) = (sreg, sp, pc, 0);
                    self.store_elsewhere(bus, address, value, $at);
                    (sreg, sp) = (self.sreg, self.sp);
                }
            }};
        }
        macro_rules! skip_if {
            ($condition:expr) => {
                if $condition {
                    let len = u32::from(code[(pc & mask) as usize].len);
                    pc += len;
                    time += Cycles::from(len);
                }
            };
        }
        macro_rules! call {
            ($target:expr, $cycles:expr) => {{
                time += $cycles + wide;
                if wide == 0 && sp > ram_start && sp.wrapping_sub(ram_start) < ram_bytes {
                    let [low, high] = (pc as u16).to_le_bytes();
                    self.data[usize::from(sp)] = low;
                    self.data[usize::from(sp - 1)] = high;
                    sp = sp.wrapping_sub(2) & sp_mask;
                } else {
                    (self.sreg, self.sp, self.cycles, limit) = (sreg, sp, time, 0);
                    self.push_pc(bus, pc & mask);
                    (sreg, sp) = (self.sreg, self.sp);
                }
                pc = $target;
            }};
        }

        loop {
            let op = code[(pc & mask) as usize];
            pc = (pc & mask) + u32::from(op.len);
            let (d, r) = (op.d, op.r);
            // nearly all take one cycle; the others add theirs
            time += 1;
            match op.code {
                Code::Nop => {}
                Code::Add => (reg!(d), sreg) = alu::add(sreg, reg!(d), reg!(r), false),
                Code::Adc => (reg!(d), sreg) = alu::add(sreg, reg!(d), reg!(r), sreg & C != 0),
                Code::Sub => (reg!(d), sreg) = alu::sub(sreg, reg!(d), reg!(r)),
                Code::Sbc => (reg!(d), sreg) = alu::sub_carry(sreg, reg!(d), reg!(r)),
                Code::Cp => sreg = alu::sub(sreg, reg!(d), reg!(r)).1,
                Code::Cpc => sreg = alu::sub_carry(sreg, reg!(d), reg!(r)).1,
                Code::Cpi => sreg = alu::sub(sreg, reg!(d), op.k as u8).1,
                Code::Subi => (reg!(d), sreg) = alu::sub(sreg, reg!(d), op.k as u8),
                Code::Sbci => (reg!(d), sreg) = alu::sub_carry(sreg, reg!(d), op.k as u8),
                Code::And => {
                    reg!(d) &= reg!(r);
                    sreg = alu::logic(sreg, reg!(d));
                }
                Code::Or => {
                    reg!(d) |= reg!(r);
                    sreg = alu::logic(sreg, reg!(d));
                }
                Code::Eor => {
                    reg!(d) ^= reg!(r);
                    sreg = alu::logic(sreg, reg!(d));
                }
                Code::Andi => {
                    reg!(d) &= op.k as u8;
                    sreg = alu::logic(sreg, reg!(d));
                }
                Code::Ori => {
                    reg!(d) |= op.k as u8;
                    sreg = alu::logic(sreg, reg!(d));
                }
                Code::Mov => reg!(d) = reg!(r),
                Code::Movw => set_pair!(d, pair!(r)),
                Code::Ldi => reg!(d) = op.k as u8,
                Code::Com => (reg!(d), sreg) = alu::com(sreg, reg!(d)),
                Code::Neg => (reg!(d), sreg) = alu::sub(sreg, 0, reg!(d)),
                Code::Swap => reg!(d) = reg!(d).rotate_left(4),
                Code::Inc => (reg!(d), sreg) = alu::inc(sreg, reg!(d)),
                Code::Dec => (reg!(d), sreg) = alu::dec(sreg, reg!(d)),
                Code::Asr => (reg!(d), sreg) = alu::shift_right(sreg, reg!(d), reg!(d) & 0x80),
                Code::Lsr => (reg!(d), sreg) = alu::shift_right(sreg, reg!(d), 0),
                Code::Ror => (reg!(d), sreg) = alu::shift_right(sreg, reg!(d), sreg << 7),
                Code::Adiw => {
                    time += 1;
                    let (result, flags) = alu::add_word(sreg, pair!(d), op.k as u16);
                    set_pair!(d, result);
                    sreg = flags;
                }
                Code::Sbiw => {
                    time += 1;
                    let (result, flags) = alu::sub_word(sreg, pair!(d), op.k as u16);
                    set_pair!(d, result);
                    sreg = flags;
                }
                Code::Mul | Code::Muls | Code::Mulsu | Code::Fmul | Code::Fmuls | Code::Fmulsu => {
                    time += 1;
                    let (a, b) = (reg!(d), reg!(r));
                    let (sa, sb) = (i32::from(a.cast_signed()), i32::from(b.cast_signed()));
                    let result = match op.code {
                        Code::Mul | Code::Fmul => i32::from(a) * i32::from(b),
                        Code::Muls | Code::Fmuls => sa * sb,
                        _ => sa * i32::from(b),
                    };
                    let fractional = matches!(op.code, Code::Fmul | Code::Fmuls | Code::Fmulsu);
                    let (result, flags) = alu::product(sreg, result as u16, fractional);
                    set_pair!(0_u8, result);
                    sreg = flags;
                }
                Code::Lds => {
                    time += 1;
                    reg!(d) = load!(op.k as u16, time - 1);
                }
                Code::Sts => {
                    time += 1;
                    store!(op.k as u16, reg!(d), time);
                }
                Code::Ld => {
                    time += 1;
                    reg!(d) = load!(pair!(r).wrapping_add(op.k as u16), time - 1);
                }
                Code::St => {
                    time += 1;
                    store!(pair!(r).wrapping_add(op.k as u16), reg!(d), time);
                }
                Code::LdInc => {
                    time += 1;
                    let address = pair!(r);
                    set_pair!(r, address.wrapping_add(1));
                    reg!(d) = load!(address, time - 1);
                }
                Code::StInc => {
                    time += 1;
                    let (address, value) = (pair!(r), reg!(d));
                    set_pair!(r, address.wrapping_add(1));
                    store!(address, value, time);
                }
                Code::LdDec => {
                    time += 1;
                    let address = pair!(r).wrapping_sub(1);
                    set_pair!(r, address);
                    reg!(d) = load!(address, time - 1);
                }
                Code::StDec => {
                    time += 1;
                    let (address, value) = (pair!(r).wrapping_sub(1), reg!(d));
                    set_pair!(r, address);
                    store!(address, value, time);
                }
                Code::Push => {
                    time += 1;
                    let address = sp;
                    sp = sp.wrapping_sub(1) & sp_mask;
                    store!(address, reg!(d), time);
                }
                Code::Pop => {
                    time += 1;
                    sp = sp.wrapping_add(1) & sp_mask;
                    reg!(d) = load!(sp, time - 1);
                }
                Code::Lpm => {
                    time += 2;
                    if flash.guarded {
                        (self.request, limit) = (Request::Lpm(d, op.k as u8), 0);
                    } else {
                        let address = self.program_address(op.k as u8);
                        reg!(d) = flash.byte(address);
                    }
                }
                Code::Spm => (self.request, limit) = (Request::Spm, 0),
                Code::In => reg!(d) = load!(op.k as u16, time - 1),
                Code::Out => store!(op.k as u16, reg!(d), time),
                Code::Sbi | Code::Cbi => {
                    time += 1;
                    (self.pc, limit) = (pc, 0);
                    self.poll.spoil();
                    bus.write_bit(op.k as u16, r, op.code == Code::Sbi, time);
                }
                Code::Sbic => skip_if!(load!(op.k as u16, time - 1) & d == 0),
                Code::Sbis => skip_if!(load!(op.k as u16, time - 1) & d != 0),
                Code::Sbrc => skip_if!(reg!(d) & r == 0),
                Code::Sbrs => skip_if!(reg!(d) & r != 0),
                Code::Erased => {
                    self.nothing |= pc == 1;
                    skip_if!(reg!(31u8) & 0x80 != 0);
                }
                Code::Cpse => skip_if!(reg!(d) == reg!(r)),
                Code::Bst => sreg = sreg & !T | u8::from(reg!(d) & r != 0) * T,
                Code::Bld => reg!(d) = reg!(d) & !r | u8::from(sreg & T != 0) * r,
                Code::Bset => {
                    if d & !sreg & I != 0 {
                        (self.shadow, limit) = (true, 0);
                    }
                    sreg |= d;
                }
                Code::Bclr => sreg &= !d,
                Code::Brbs => {
                    if sreg & d != 0 {
                        (pc, time) = (op.k, time + 1);
                    }
                }
                Code::Brbc => {
                    if sreg & d == 0 {
                        (pc, time) = (op.k, time + 1);
                    }
                }
                Code::Delay => {
                    if sreg & Z == 0 {
                        (pc, time) = (op.k, time + 1);
                        self.sreg = sreg;
                        time += self.delay(flash, op.k, r, limit.saturating_sub(time));
                        sreg = self.sreg;
                    }
                }
                Code::Rjmp => (pc, time) = (op.k, time + 1),
                Code::Jmp => (pc, time) = (op.k, time + 2),
                Code::Ijmp => (pc, time) = (u32::from(pair!(30_u8)), time + 1),
                Code::Eijmp => (pc, time) = (self.far_target(), time + 1),
                Code::Rcall => call!(op.k, 2),
                Code::Call => call!(op.k, 3),
                Code::Icall => call!(u32::from(pair!(30_u8)), 2),
                Code::Eicall => call!(self.far_target(), 2),
                Code::Ret | Code::Reti => {
                    time += 3 + wide;
                    let first = sp.wrapping_add(1);
                    if wide == 0 && first.wrapping_sub(ram_start) < ram_bytes - 1 {
                        pc = u32::from(u16::from_be_bytes([self.data[usize::from(first)], self.data[usize::from(first) + 1]]));
                        sp = sp.wrapping_add(2) & sp_mask;
                    } else {
                        (self.sreg, self.sp, self.cycles) = (sreg, sp, time);
                        pc = self.pop_pc(bus);
                        (sp, limit) = (self.sp, 0);
                    }
                    if op.code == Code::Reti {
                        (self.shadow, limit) = (true, 0);
                        sreg |= I;
                    }
                }
                Code::Sleep => (self.request, limit) = (Request::Sleep, 0),
                Code::Wdr => {
                    bus.restart_watchdog(time);
                    limit = 0;
                }
                Code::Odd => bus.odd(op.k as u16, pc - 1),
            }
            if time >= limit {
                break;
            }
        }
        (self.pc, self.sreg, self.sp, self.cycles) = (pc & mask, sreg, sp, time);
        if limit == 0 && self.request == Request::None {
            self.cycles += bus.stall();
        }
    }
}
