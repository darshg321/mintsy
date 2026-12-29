//! The private peripheral bus: NVIC, system control block, SysTick, DWT and harmless debug registers.
//! DDI 0403E, B3.2 to B3.5 and C1.8.

use crate::cpu::{Cpu, Fault};
use crate::exception::{BUS_FAULT, MEM_FAULT, NMI, PENDSV, SVCALL, SYSTICK, USAGE_FAULT};
use crate::systick::SysTick;
use crate::{Arch, Cycles, IRQ_WORDS, Identity, Width};

const TRCENA: u32 = 1 << 24;

pub(crate) const CCR_UNALIGN_TRP: u32 = 1 << 3;
pub(crate) const CCR_DIV_0_TRP: u32 = 1 << 4;
pub(crate) const CCR_STKALIGN: u32 = 1 << 9;
pub(crate) const FPCCR_LSPACT: u32 = 1;
pub(crate) const FPCCR_LSPEN: u32 = 1 << 30;
pub(crate) const FPCCR_ASPEN: u32 = 1 << 31;

/// Registers of ARMv6-M that are the same as in ARMv7-M.
const fn in_v6m(address: u32) -> bool {
    matches!(
        address,
        0xE000_E010..=0xE000_E01C // SysTick
            | 0xE000_E100 | 0xE000_E180 | 0xE000_E200 | 0xE000_E280 // NVIC
            | 0xE000_E400..=0xE000_E41C
            | 0xE000_ED04..=0xE000_ED14 // ICSR, VTOR, AIRCR, SCR, CCR
            | 0xE000_ED1C | 0xE000_ED20 // SHPR2, SHPR3
            | 0xE000_ED90..=0xE000_EDA0 // MPU
    )
}

#[derive(Debug, Clone)]
pub(crate) struct Scs {
    /// Interrupt lines as last sampled from the bus.
    pub lines: [u32; IRQ_WORDS],
    pub enabled: [u32; IRQ_WORDS],
    pub pending: [u32; IRQ_WORDS],
    pub active: [u32; IRQ_WORDS],
    /// Priority bytes, four per word.
    priority: [u32; IRQ_WORDS * 8],
    /// Exceptions 2 to 15 as bits.
    pub system_pending: u32,
    pub system_active: u32,
    /// SHPR1 to SHPR3
    system_priority: [u32; 3],
    pub vtor: u32,
    pub priority_group: u32,
    pub scr: u32,
    pub ccr: u32,
    /// Fault enables, SHCSR bits 18:16.
    pub fault_enable: u32,
    pub cfsr: u32,
    pub hfsr: u32,
    dfsr: u32,
    pub mmfar: u32,
    pub bfar: u32,
    pub cpacr: u32,
    pub fpccr: u32,
    pub fpcar: u32,
    pub fpdscr: u32,
    pub systick: SysTick,
    pub identity: Identity,
    actlr: u32,
    demcr: u32,
    dwt_control: u32,
    /// CYCCNT minus the cycle count while running, plain CYCCNT while not.
    cycle_counter: u32,
    /// ITM TER, TPR, TCR; DBGMCU CR, APB1_FZ, APB2_FZ
    storage: [u32; 6],
    /// Kept for reading back; protection is not enforced.
    mpu_control: u32,
    mpu_region: u32,
    mpu: [[u32; 2]; 8],
}

impl Scs {
    pub fn new<A: Arch>() -> Self {
        Self {
            lines: [0; IRQ_WORDS],
            enabled: [0; IRQ_WORDS],
            pending: [0; IRQ_WORDS],
            active: [0; IRQ_WORDS],
            priority: [0; IRQ_WORDS * 8],
            system_pending: 0,
            system_active: 0,
            system_priority: [0; 3],
            vtor: 0,
            priority_group: 0,
            scr: 0,
            ccr: if A::V6M { CCR_STKALIGN | CCR_UNALIGN_TRP } else { CCR_STKALIGN },
            fault_enable: 0,
            cfsr: 0,
            hfsr: 0,
            dfsr: 0,
            mmfar: 0,
            bfar: 0,
            cpacr: 0,
            fpccr: FPCCR_ASPEN | FPCCR_LSPEN,
            fpcar: 0,
            fpdscr: 0,
            systick: SysTick::new(),
            identity: Identity::default(),
            actlr: 0,
            demcr: 0,
            dwt_control: 0,
            cycle_counter: 0,
            storage: [0; 6],
            mpu_control: 0,
            mpu_region: 0,
            mpu: [[0; 2]; 8],
        }
    }

    /// Priority byte of an exception with a configurable one.
    pub fn priority_byte(&self, exception: u32) -> u32 {
        let (word, byte) = if exception < 16 {
            (self.system_priority.get((exception as usize / 4).wrapping_sub(1)), exception % 4)
        } else {
            (self.priority.get((exception as usize - 16) / 4), exception % 4)
        };
        word.map_or(0, |word| (word >> (byte * 8)) & 0xFF)
    }

    /// Enabled and pending, by exception number for the system ones and by IRQ for the rest.
    pub fn ready_system(&self) -> u32 {
        let faults = (1 << MEM_FAULT) | (1 << BUS_FAULT) | (1 << USAGE_FAULT);
        let enabled_faults = self.fault_enable >> 16 << MEM_FAULT;
        self.system_pending & (!faults | enabled_faults)
    }

    #[inline(always)]
    pub fn any_ready(&self) -> bool {
        let irq = self.pending[0] & self.enabled[0] | self.pending[1] & self.enabled[1] | self.pending[2] & self.enabled[2];
        let irq = irq | self.pending[3] & self.enabled[3];
        irq | self.system_pending != 0
    }

    /// None, one or several.
    pub fn active_count(&self) -> u32 {
        let of = |word: u32| u32::from(word != 0) + u32::from(word & word.wrapping_sub(1) != 0);
        self.active.iter().fold(of(self.system_active), |all, word| all + of(*word))
    }

    /// A line that is still high pends its interrupt again as soon as it is not being handled.
    pub fn repend_lines(&mut self) {
        for ((pending, line), active) in self.pending.iter_mut().zip(self.lines).zip(self.active) {
            *pending |= line & !active;
        }
    }

    fn cycle_counter_on(&self) -> bool {
        self.demcr & TRCENA != 0 && self.dwt_control & 1 != 0
    }

    fn cyccnt(&self, now: Cycles) -> u32 {
        if self.cycle_counter_on() { self.cycle_counter.wrapping_add(now as u32) } else { self.cycle_counter }
    }

    /// Change something that starts or stops the cycle counter without a jump in its value.
    fn with_cycle_counter(&mut self, now: Cycles, change: impl FnOnce(&mut Self)) {
        let value = self.cyccnt(now);
        change(self);
        self.set_cyccnt(value, now);
    }

    fn set_cyccnt(&mut self, value: u32, now: Cycles) {
        self.cycle_counter = if self.cycle_counter_on() { value.wrapping_sub(now as u32) } else { value };
    }
}

/// Architectural identification registers from 0xE000_ED40, as on the Cortex-M4 (TRM table 4-1). The M3 shows the same here.
const FEATURES: [u32; 13] = [
    0x30,
    0x200,
    0x0010_0000,
    0,
    0x0010_0030,
    0,
    0x0100_0000,
    0,
    0x0114_1110,
    0x0211_2000,
    0x2123_2231,
    0x0111_1131,
    0x0131_0102,
];

impl<A: Arch> Cpu<A> {
    pub(crate) fn private_read(&mut self, address: u32, width: Width, now: Cycles) -> Result<u32, Fault> {
        if self.unprivileged && self.exception == 0 {
            return Err(Fault::Data { address, write: false });
        }
        let word = if A::V6M { self.v6m_word(address & !3, now) } else { self.private_word(address & !3, now) };
        let word = word >> ((address & 3) * 8);
        Ok(match width {
            Width::Byte => word & 0xFF,
            Width::Half => word & 0xFFFF,
            Width::Word => word,
        })
    }

    /// What ARMv6-M has of all this (DDI 0419E, B3.2 to B3.5); the rest reads as zero.
    fn v6m_word(&mut self, address: u32, now: Cycles) -> u32 {
        match address {
            0xE000_ED0C => 0xFA05 << 16,
            0xE000_ED24 => ((self.scs.system_pending >> SVCALL) & 1) << 15,
            _ if in_v6m(address) => self.private_word(address, now),
            _ => 0,
        }
    }

    fn private_word(&mut self, address: u32, now: Cycles) -> u32 {
        let scs = &mut self.scs;
        let index = ((address >> 2) & 31) as usize;
        match address {
            0xE000_1000 => (4 << 28) | scs.dwt_control, // four comparators
            0xE000_1004 => scs.cyccnt(now),
            // ITM stimulus ports always have room, so nothing waits for a debugger
            0xE000_0000..=0xE000_007C => 1,
            0xE000_0E00 => scs.storage[0],
            0xE000_0E40 => scs.storage[1],
            0xE000_0E80 => scs.storage[2],
            0xE000_E004 => u32::from(scs.identity.interrupts.saturating_sub(1)) / 32,
            0xE000_E008 => scs.actlr,
            0xE000_E010..=0xE000_E01C => {
                if scs.systick.advance(now) {
                    self.pend_systick();
                }
                self.scs.systick.read(address - 0xE000_E010, now)
            }
            0xE000_E100..=0xE000_E10C | 0xE000_E180..=0xE000_E18C => scs.enabled[index],
            0xE000_E200..=0xE000_E20C | 0xE000_E280..=0xE000_E28C => scs.pending[index],
            0xE000_E300..=0xE000_E30C => scs.active[index],
            0xE000_E400..=0xE000_E47C => scs.priority[index],
            0xE000_ED00 => A::CPUID,
            0xE000_ED04 => self.icsr(),
            0xE000_ED08 => scs.vtor,
            0xE000_ED0C => (0xFA05 << 16) | (scs.priority_group << 8),
            0xE000_ED10 => scs.scr,
            0xE000_ED14 => scs.ccr,
            0xE000_ED18..=0xE000_ED20 => scs.system_priority[index - 6],
            0xE000_ED24 => {
                let bit = |mask: u32, exception: u32, at: u32| ((mask >> exception) & 1) << at;
                let (active, pending) = (scs.system_active, scs.system_pending);
                scs.fault_enable
                    | bit(active, MEM_FAULT, 0)
                    | bit(active, BUS_FAULT, 1)
                    | bit(active, USAGE_FAULT, 3)
                    | bit(active, SVCALL, 7)
                    | bit(active, PENDSV, 10)
                    | bit(active, SYSTICK, 11)
                    | bit(pending, USAGE_FAULT, 12)
                    | bit(pending, MEM_FAULT, 13)
                    | bit(pending, BUS_FAULT, 14)
                    | bit(pending, SVCALL, 15)
            }
            0xE000_ED28 => scs.cfsr,
            0xE000_ED2C => scs.hfsr,
            0xE000_ED30 => scs.dfsr,
            0xE000_ED34 => scs.mmfar,
            0xE000_ED38 => scs.bfar,
            0xE000_ED40..=0xE000_ED70 => FEATURES.get(index - 16).copied().unwrap_or(0),
            0xE000_ED88 => scs.cpacr,
            0xE000_ED90 => 0x800, // eight regions
            0xE000_ED94 => scs.mpu_control,
            0xE000_ED98 => scs.mpu_region,
            0xE000_ED9C..=0xE000_EDB8 => scs.mpu[scs.mpu_region as usize % 8][(index + 1) % 2],
            0xE000_EDFC => scs.demcr,
            0xE000_EF34 => scs.fpccr,
            0xE000_EF38 => scs.fpcar,
            0xE000_EF3C => scs.fpdscr,
            0xE000_EF40 if A::FPU => 0x1011_0021,
            0xE000_EF44 if A::FPU => 0x1100_0011,
            0xE004_2000 => scs.identity.device_id,
            0xE004_2004..=0xE004_200C => scs.storage[index + 2],
            _ => 0,
        }
    }

    fn icsr(&self) -> u32 {
        let scs = &self.scs;
        let irq_pending = scs.pending.iter().any(|&word| word != 0);
        let next = self.next_exception().map_or(0, |(exception, _)| exception);
        self.exception
            | (u32::from(scs.active_count() <= 1) << 11)
            | (next << 12)
            | (u32::from(irq_pending) << 22)
            | (((scs.system_pending >> SYSTICK) & 1) << 26)
            | (((scs.system_pending >> PENDSV) & 1) << 28)
            | (((scs.system_pending >> NMI) & 1) << 31)
    }

    pub(crate) fn private_write(&mut self, address: u32, width: Width, value: u32, now: Cycles) -> Result<(), Fault> {
        if self.unprivileged && self.exception == 0 {
            return Err(Fault::Data { address, write: true });
        }
        let shift = (address & 3) * 8;
        let mask = match width {
            Width::Byte => 0xFF,
            Width::Half => 0xFFFF,
            Width::Word => u32::MAX,
        } << shift;
        if !A::V6M || in_v6m(address & !3) {
            self.write_word(address & !3, (value << shift) & mask, mask, now);
        }
        // Most of these can let an exception in or out.
        self.check_exceptions |= self.scs.any_ready();
        Ok(())
    }

    /// `value` is zero outside `mask`, the bytes being written. That is what write-one registers want; plain
    /// ones merge.
    fn write_word(&mut self, address: u32, value: u32, mask: u32, now: Cycles) {
        let scs = &mut self.scs;
        let index = ((address >> 2) & 31) as usize;
        let merge = |old: u32| old & !mask | value;
        match address {
            0xE000_1000 => scs.with_cycle_counter(now, |scs| scs.dwt_control = merge(scs.dwt_control) & 0x0FFF_FFFF),
            0xE000_1004 => scs.set_cyccnt(value, now),
            0xE000_0E00 => scs.storage[0] = value,
            0xE000_0E40 => scs.storage[1] = value,
            0xE000_0E80 => scs.storage[2] = value,
            0xE000_E008 => scs.actlr = merge(scs.actlr),
            0xE000_E010..=0xE000_E01C => {
                if scs.systick.advance(now) {
                    self.pend_systick();
                }
                self.scs.systick.write(address - 0xE000_E010, value, now);
            }
            0xE000_E100..=0xE000_E10C => scs.enabled[index] |= value & scs.identity.irq_mask(index),
            0xE000_E180..=0xE000_E18C => scs.enabled[index] &= !value,
            0xE000_E200..=0xE000_E20C => scs.pending[index] |= value,
            0xE000_E280..=0xE000_E28C => {
                scs.pending[index] &= !value;
                scs.repend_lines();
            }
            0xE000_E400..=0xE000_E47C => scs.priority[index] = merge(scs.priority[index]) & u32::from_ne_bytes([A::PRIORITY; 4]),
            0xE000_ED04 => {
                let mut pend = |set: u32, exception: u32| scs.system_pending |= ((value >> set) & 1) << exception;
                pend(31, NMI);
                pend(28, PENDSV);
                pend(26, SYSTICK);
                scs.system_pending &= !((((value >> 27) & 1) << PENDSV) | (((value >> 25) & 1) << SYSTICK));
            }
            // table 2-3 of the Cortex-M0+ TRM: bits 31:8
            0xE000_ED08 if A::MOVES_VECTORS => scs.vtor = merge(scs.vtor) & if A::V6M { !0xFF } else { !0x7F },
            0xE000_ED0C if value >> 16 == 0x05FA => {
                scs.priority_group = if A::V6M { 0 } else { (value >> 8) & 7 };
                if value & 4 != 0 {
                    self.reset_requested = true;
                    self.check_exceptions = true; // makes the hot loop return
                }
            }
            0xE000_ED10 => scs.scr = merge(scs.scr) & 0x16,
            0xE000_ED14 if A::V6M => {} // unaligned accesses and stack alignment are fixed
            0xE000_ED14 => scs.ccr = merge(scs.ccr) & 0x31B,
            0xE000_ED18..=0xE000_ED20 => {
                scs.system_priority[index - 6] = merge(scs.system_priority[index - 6]) & u32::from_ne_bytes([A::PRIORITY; 4]);
            }
            0xE000_ED24 => scs.fault_enable = merge(scs.fault_enable) & 0x7_0000,
            0xE000_ED28 => scs.cfsr &= !value,
            0xE000_ED2C => scs.hfsr &= !value,
            0xE000_ED30 => scs.dfsr &= !value,
            0xE000_ED34 => scs.mmfar = merge(scs.mmfar),
            0xE000_ED38 => scs.bfar = merge(scs.bfar),
            0xE000_ED88 if A::FPU => {
                scs.cpacr = merge(scs.cpacr) & 0x00F0_0000; // only CP10 and CP11 exist
                self.fp_ready = false;
            }
            0xE000_ED94 => scs.mpu_control = value & 7,
            0xE000_ED98 => scs.mpu_region = value & 7,
            0xE000_ED9C..=0xE000_EDB8 => {
                let attributes = (index + 1) % 2;
                if attributes == 0 && value & 0x10 != 0 {
                    scs.mpu_region = value & 7;
                }
                scs.mpu[scs.mpu_region as usize % 8][attributes] = value;
            }
            0xE000_EDFC => scs.with_cycle_counter(now, |scs| scs.demcr = merge(scs.demcr)),
            0xE000_EF00 => {
                let irq = value & 0x1FF;
                if let Some(word) = scs.pending.get_mut(irq as usize / 32) {
                    *word |= 1 << (irq % 32);
                }
            }
            0xE000_EF34 => {
                scs.fpccr = merge(scs.fpccr);
                self.fp_ready = false;
            }
            0xE000_EF38 => scs.fpcar = merge(scs.fpcar) & !7,
            0xE000_EF3C => scs.fpdscr = merge(scs.fpdscr) & 0x07C0_0000,
            0xE004_2004..=0xE004_200C => scs.storage[index + 2] = merge(scs.storage[index + 2]),
            _ => {}
        }
    }

    pub(crate) fn pend_systick(&mut self) {
        self.scs.system_pending |= 1 << SYSTICK;
        self.check_exceptions = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(cpu: &mut Cpu, address: u32, now: Cycles) -> u32 {
        cpu.private_read(address, Width::Word, now).unwrap()
    }

    fn write(cpu: &mut Cpu, address: u32, value: u32, now: Cycles) {
        cpu.private_write(address, Width::Word, value, now).unwrap();
    }

    #[test]
    fn cycle_counter_needs_both_enables_and_keeps_its_value() {
        let mut cpu: Cpu = Cpu::new();
        write(&mut cpu, 0xE000_1004, 5, 100);
        write(&mut cpu, 0xE000_1000, 1, 100);
        assert_eq!(read(&mut cpu, 0xE000_1004, 200), 5);
        write(&mut cpu, 0xE000_EDFC, TRCENA, 200);
        assert_eq!(read(&mut cpu, 0xE000_1004, 230), 35);
        write(&mut cpu, 0xE000_1000, 0, 240);
        assert_eq!(read(&mut cpu, 0xE000_1004, 900), 45);
    }

    #[test]
    fn priority_registers_take_bytes_and_implement_four_bits() {
        let mut cpu: Cpu = Cpu::new();
        cpu.private_write(0xE000_E400 + 37, Width::Byte, 0xAB, 0).unwrap();
        assert_eq!(cpu.scs.priority_byte(16 + 37), 0xA0);
        assert_eq!(cpu.private_read(0xE000_E400 + 37, Width::Byte, 0), Ok(0xA0));
        cpu.private_write(0xE000_ED23, Width::Byte, 0xF0, 0).unwrap();
        assert_eq!(cpu.scs.priority_byte(SYSTICK), 0xF0);
    }

    #[test]
    fn enable_registers_set_and_clear() {
        let mut cpu: Cpu = Cpu::new();
        write(&mut cpu, 0xE000_E104, 0b110, 0);
        write(&mut cpu, 0xE000_E184, 0b010, 0);
        assert_eq!(read(&mut cpu, 0xE000_E104, 0), 0b100);
        assert_eq!(read(&mut cpu, 0xE000_E184, 0), 0b100);
    }

    #[test]
    fn reset_request_needs_the_key() {
        let mut cpu: Cpu = Cpu::new();
        write(&mut cpu, 0xE000_ED0C, 4, 0);
        assert!(!cpu.reset_requested);
        write(&mut cpu, 0xE000_ED0C, 0x05FA_0004, 0);
        assert!(cpu.reset_requested);
    }
}
