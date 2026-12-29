//! Memory accesses the fast path does not cover, block transfers and special registers.

use crate::cpu::{Cpu, Fault};
use crate::memory::Memory;
use crate::op::{FLAG0, FLAG1, Kind, Op};
use crate::scs::CCR_UNALIGN_TRP;
use crate::softfloat::{AHP, DN, FZ};
use crate::{Arch, Bus, BusError, Cycles, Width};

/// The private peripheral bus, 0xE000_0000 to 0xE00F_FFFF.
pub(crate) const fn is_private(address: u32) -> bool {
    address >> 20 == 0xE00
}

/// Device and strongly ordered memory never allows unaligned accesses. B3.1.
const fn is_device(address: u32) -> bool {
    matches!(address >> 28, 4 | 5 | 0xA..=0xF)
}

impl<A: Arch> Cpu<A> {
    /// Any read by the CPU. `self.limit` is up to date afterwards.
    #[inline(never)]
    pub(crate) fn read_slow<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        width: Width,
        now: Cycles,
    ) -> Result<u32, Fault> {
        if address & (width.bytes() - 1) != 0 {
            return self.read_unaligned(mem, bus, address, width, now);
        }
        if is_private(address) {
            let value = self.private_read(address, width, now)?;
            if self.check_exceptions {
                self.limit = 0;
            }
            return Ok(value);
        }
        if mem.covers(address) {
            let value = match width {
                Width::Byte => mem.read_u8(address).map(u32::from),
                Width::Half => mem.read_u16(address).map(u32::from),
                Width::Word => mem.read_u32(address),
            };
            if let Ok(value) = value {
                return Ok(value);
            }
        }
        let value = bus.read(mem, address, width, now);
        self.after_bus(bus);
        value.map_err(|BusError| Fault::Data { address, write: false })
    }

    fn read_unaligned<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        width: Width,
        now: Cycles,
    ) -> Result<u32, Fault> {
        if self.scs.ccr & CCR_UNALIGN_TRP != 0 || is_device(address) {
            return Err(Fault::Unaligned(address));
        }
        let mut value = 0;
        for index in 0..width.bytes() {
            let byte = self.read_slow(mem, bus, address.wrapping_add(index), Width::Byte, now)?;
            value |= byte << (index * 8);
        }
        Ok(value)
    }

    /// Any write by the CPU. Bits of `value` above `width` are ignored.
    #[inline(never)]
    pub(crate) fn write_slow<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        width: Width,
        value: u32,
        now: Cycles,
    ) -> Result<(), Fault> {
        if address & (width.bytes() - 1) != 0 {
            return self.write_unaligned(mem, bus, address, width, value, now);
        }
        if is_private(address) {
            self.private_write(address, width, value, now)?;
            self.after_bus(bus); // SysTick or a pending bit may have changed
            return Ok(());
        }
        if mem.covers(address) && mem.is_writable(address) {
            let written = match width {
                Width::Byte => mem.write_u8(address, value as u8),
                Width::Half => mem.write_u16(address, value as u16),
                Width::Word => mem.write_u32(address, value),
            };
            return written.map_err(|BusError| Fault::Data { address, write: true });
        }
        let value = match width {
            Width::Byte => value & 0xFF,
            Width::Half => value & 0xFFFF,
            Width::Word => value,
        };
        let written = bus.write(mem, address, width, value, now);
        self.after_bus(bus);
        written.map_err(|BusError| Fault::Data { address, write: true })
    }

    fn write_unaligned<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        width: Width,
        value: u32,
        now: Cycles,
    ) -> Result<(), Fault> {
        if self.scs.ccr & CCR_UNALIGN_TRP != 0 || is_device(address) {
            return Err(Fault::Unaligned(address));
        }
        for index in 0..width.bytes() {
            let byte = (value >> (index * 8)) & 0xFF;
            self.write_slow(mem, bus, address.wrapping_add(index), Width::Byte, byte, now)?;
        }
        Ok(())
    }

    // `op` by reference: by value, the caller's hot loop would assemble it on every dispatch.
    /// LDM, STM, PUSH, POP, LDRD, STRD and their FPU relatives. Returns the extra cycles. A loaded PC is left in
    /// `r[15]` for the caller to branch to.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    #[inline(never)]
    pub(crate) fn multiple<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        kind: Kind,
        op: &Op,
        pc: u32,
        now: Cycles,
    ) -> Result<u64, Fault> {
        let base = usize::from(op.b & 15);
        let count = op.imm.count_ones();
        match kind {
            Kind::Push => {
                let address = self.r[13].wrapping_sub(count * 4);
                self.store_registers(mem, bus, address, op.imm, now)?;
                self.r[13] = address;
            }
            Kind::Pop | Kind::PopPc => {
                let address = self.r[13];
                self.load_registers(mem, bus, address, op.imm, now)?;
                self.r[13] = address.wrapping_add(count * 4);
            }
            Kind::Ldm | Kind::LdmPc | Kind::Stm => {
                let bottom = self.r[base].wrapping_sub(count * 4);
                let top = self.r[base].wrapping_add(count * 4);
                let (address, moved) = if op.b & FLAG1 != 0 { (bottom, bottom) } else { (self.r[base], top) };
                if kind == Kind::Stm {
                    self.store_registers(mem, bus, address, op.imm, now)?;
                } else {
                    self.load_registers(mem, bus, address, op.imm, now)?;
                }
                if op.b & FLAG0 != 0 {
                    self.r[base] = moved;
                }
            }
            Kind::Ldrd | Kind::LdrdL | Kind::Strd => {
                let start = if kind == Kind::LdrdL { pc & !3 } else { self.r[base] };
                let moved = start.wrapping_add(op.imm);
                // pre-indexed or plain offset, or post-indexed
                let address = if kind == Kind::LdrdL || op.b & FLAG0 != 0 { moved } else { start };
                let registers = [usize::from(op.a & 15), usize::from(op.c & 15)];
                if kind == Kind::Strd {
                    self.write_words(mem, bus, address, &registers.map(|index| self.r[index]), now)?;
                } else {
                    let mut words = [0; 2];
                    self.read_words(mem, bus, address, &mut words, now)?;
                    for (index, word) in registers.into_iter().zip(words) {
                        self.r[index] = word;
                    }
                }
                if kind != Kind::LdrdL && op.b & FLAG1 != 0 {
                    self.r[base] = moved;
                }
                return Ok(2);
            }
            _ => return self.fp_block(mem, bus, op, pc, now),
        }
        Ok(count.into())
    }

    /// VLDM, VSTM, VPUSH, VPOP and the doubleword VLDR and VSTR; see `decode_fp::load_store`.
    #[allow(clippy::trivially_copy_pass_by_ref)]
    fn fp_block<B: Bus>(&mut self, mem: &mut Memory, bus: &mut B, op: &Op, pc: u32, now: Cycles) -> Result<u64, Fault> {
        let base = usize::from(op.b & 15);
        let start = if base == 15 { (pc & !3).wrapping_add(4) } else { self.r[base] };
        let address = start.wrapping_add(op.imm as i16 as u32);
        let first = usize::from(op.a & 31);
        let count = (op.imm >> 16) as usize;
        let range = first..(first + count).min(32);
        let mut registers = self.s;
        if op.b & FLAG0 != 0 {
            self.read_words(mem, bus, address, registers.get_mut(range).unwrap_or_default(), now)?;
            self.s = registers;
        } else {
            self.write_words(mem, bus, address, registers.get(range).unwrap_or_default(), now)?;
        }
        if op.b & FLAG1 != 0 {
            self.r[base] = if address == start { start.wrapping_add(count as u32 * 4) } else { address };
        }
        Ok(count as u64)
    }

    #[inline(always)]
    fn load_registers<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        mut list: u32,
        now: Cycles,
    ) -> Result<(), Fault> {
        let count = list.count_ones() as usize;
        if let Some(bytes) = mem.words(address, count) {
            for word in bytes.as_chunks().0 {
                self.r[(list.trailing_zeros() & 15) as usize] = u32::from_le_bytes(*word);
                list &= list.wrapping_sub(1);
            }
            return Ok(());
        }
        // Nothing may change if any of the loads faults.
        let mut words = [0; 16];
        let words = &mut words[..count.min(16)];
        self.read_words(mem, bus, address, words, now)?;
        for word in words {
            self.r[(list.trailing_zeros() & 15) as usize] = *word;
            list &= list.wrapping_sub(1);
        }
        Ok(())
    }

    #[inline(always)]
    fn store_registers<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        mut list: u32,
        now: Cycles,
    ) -> Result<(), Fault> {
        let count = list.count_ones() as usize;
        if let Some(bytes) = mem.words_mut(address, count) {
            for word in bytes.as_chunks_mut().0 {
                *word = self.r[(list.trailing_zeros() & 15) as usize].to_le_bytes();
                list &= list.wrapping_sub(1);
            }
            return Ok(());
        }
        let mut words = [0; 16];
        let words = &mut words[..count.min(16)];
        for word in &mut *words {
            *word = self.r[(list.trailing_zeros() & 15) as usize];
            list &= list.wrapping_sub(1);
        }
        self.write_words(mem, bus, address, words, now)
    }

    /// Consecutive words, from memory in one go or one by one from the bus. Always wants alignment.
    fn read_words<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        words: &mut [u32],
        now: Cycles,
    ) -> Result<(), Fault> {
        if let Some(bytes) = mem.words(address, words.len()) {
            for (word, bytes) in words.iter_mut().zip(bytes.as_chunks().0) {
                *word = u32::from_le_bytes(*bytes);
            }
            return Ok(());
        }
        if address % 4 != 0 {
            return Err(Fault::Unaligned(address));
        }
        if A::V6M {
            if let Some(held) = Self::held(bus, now) {
                return Err(held);
            }
        }
        self.idle.spoil(); // only single accesses are looked at
        for (index, word) in (0..).zip(words) {
            let address = address.wrapping_add(index * 4);
            *word = self.read_slow(mem, bus, address, Width::Word, now + u64::from(index))?;
        }
        Ok(())
    }

    fn write_words<B: Bus>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        words: &[u32],
        now: Cycles,
    ) -> Result<(), Fault> {
        if let Some(bytes) = mem.words_mut(address, words.len()) {
            for (word, bytes) in words.iter().zip(bytes.as_chunks_mut().0) {
                *bytes = word.to_le_bytes();
            }
            return Ok(());
        }
        if address % 4 != 0 {
            return Err(Fault::Unaligned(address));
        }
        if A::V6M {
            if let Some(held) = Self::held(bus, now) {
                return Err(held);
            }
        }
        self.idle.spoil(); // only single accesses are looked at
        for (index, &word) in (0..).zip(words) {
            let address = address.wrapping_add(index * 4);
            self.write_slow(mem, bus, address, Width::Word, word, now + u64::from(index))?;
        }
        Ok(())
    }

    /// MRS. Special register numbers are in B5.1.1.
    #[inline(never)]
    pub(crate) fn read_special(&self, number: u32) -> u32 {
        let privileged = !self.unprivileged || self.exception != 0;
        match number {
            0..=7 => {
                let flags = if number & 4 == 0 { self.apsr() } else { 0 };
                flags | if number & 1 != 0 { self.exception } else { 0 } // EPSR reads as zero
            }
            20 => u32::from(self.unprivileged) | (u32::from(self.use_psp) << 1) | (u32::from(self.fp_context) << 2),
            _ if !privileged => 0,
            8 => self.main_sp(),
            9 => self.process_sp(),
            16 => self.primask.into(),
            17 | 18 => self.basepri.into(),
            19 => self.faultmask.into(),
            _ => 0,
        }
    }

    /// MSR. `operand` is bits 11:0 of the instruction: which half of the APSR, then the register number.
    #[inline(never)]
    pub(crate) fn write_special(&mut self, operand: u32, value: u32) {
        let privileged = !self.unprivileged || self.exception != 0;
        match operand & 0xFF {
            0..=3 => {
                if operand & 0x800 != 0 {
                    self.set_nzcv(value);
                    self.q = !A::V6M && (value >> 27) & 1 != 0;
                }
                if operand & 0x400 != 0 && !A::V6M {
                    self.ge = ((value >> 16) & 15) as u8;
                }
            }
            _ if !privileged => {}
            8 => {
                if self.use_psp && self.exception == 0 {
                    self.other_sp = value & !3;
                } else {
                    self.r[13] = value & !3;
                }
            }
            9 => {
                if self.use_psp && self.exception == 0 {
                    self.r[13] = value & !3;
                } else {
                    self.other_sp = value & !3;
                }
            }
            16 => self.primask = value & 1 != 0,
            17..=19 if A::V6M => {}
            17 => self.basepri = value as u8 & 0xF0,
            18 => {
                let value = value as u8 & 0xF0;
                if value != 0 && (value < self.basepri || self.basepri == 0) {
                    self.basepri = value;
                }
            }
            19 => self.set_faultmask(value & 1 != 0),
            20 => {
                self.unprivileged = value & 1 != 0;
                if self.exception == 0 {
                    self.switch_context(0, value & 2 != 0);
                }
                self.fp_context = value & 4 != 0;
                self.fp_ready = false;
            }
            _ => {}
        }
    }

    fn main_sp(&self) -> u32 {
        if self.use_psp && self.exception == 0 { self.other_sp } else { self.r[13] }
    }

    fn process_sp(&self) -> u32 {
        if self.use_psp && self.exception == 0 { self.r[13] } else { self.other_sp }
    }

    pub(crate) fn set_fpscr(&mut self, value: u32) {
        const FLAGS: u32 = 0x9F;
        self.fpscr = value & (AHP | DN | FZ | (3 << 22) | FLAGS);
        self.fp_flags = value & 0xF000_0000;
        self.update_fp_host();
    }
}

/// ARMv6-M, where the length of an access depends on what answers.
impl<A: Arch> Cpu<A> {
    /// Whether the bus is somebody else's in this cycle, as the "fault" that ends the instruction before it did anything.
    #[inline]
    pub(crate) fn held<B: Bus>(bus: &B, now: Cycles) -> Option<Fault> {
        (now >= bus.held_from()).then_some(Fault::Held(now))
    }
    /// A read that plain memory did not answer: the value and the cycles beyond the first.
    #[inline(never)]
    pub(crate) fn read_v6m<B: Bus, const WATCH: bool>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        width: Width,
        now: Cycles,
    ) -> Result<(u32, Cycles), Fault> {
        if let Some(value) = mem.lines.load(address, width.bytes() as usize) {
            return Ok((value, 1));
        }
        if let Some(held) = Self::held(bus, now).filter(|_| !is_private(address)) {
            return Err(held);
        }
        let value = self.read_slow(mem, bus, address, width, now)?;
        if is_private(address) {
            self.idle.spoil();
            return Ok((value, 1));
        }
        if WATCH {
            let steady = bus.steady(address, now);
            self.watch_load(steady);
        }
        Ok((value, bus.extra_cycles()))
    }

    /// A write that plain memory did not take: the cycles beyond the first.
    #[inline(never)]
    pub(crate) fn write_v6m<B: Bus, const WATCH: bool>(
        &mut self,
        mem: &mut Memory,
        bus: &mut B,
        address: u32,
        width: Width,
        value: u32,
        now: Cycles,
    ) -> Result<Cycles, Fault> {
        if let Some(held) = Self::held(bus, now).filter(|_| !is_private(address)) {
            return Err(held);
        }
        if is_private(address) {
            self.idle.spoil();
        } else if WATCH {
            self.watch_bus_store();
        }
        self.write_slow(mem, bus, address, width, value, now)?;
        Ok(if is_private(address) { 1 } else { bus.extra_cycles() })
    }
}
