//! Whole programs and comparisons with other implementations.

mod programs;
mod suite;
mod vectors;

use crate::{Access, BlockId, Bus, BusError, Config, Cpu, Cycles, Memory, Width};

pub(super) const RAM: u32 = 0x8000_0000;

/// 1 MB of RAM and a core that starts there.
pub(super) fn machine(config: Config, code: &[u32]) -> (Cpu, Memory, BlockId) {
    let mut mem = Memory::new();
    let mut bytes: Vec<u8> = code.iter().flat_map(|word| word.to_le_bytes()).collect();
    bytes.resize(1 << 20, 0);
    let ram = mem.add_block(&bytes);
    mem.map(RAM, 1 << 20, ram, 0, Access::ALL).unwrap();
    let mut cpu = Cpu::new(0, config);
    cpu.set_pc(RAM);
    (cpu, mem, ram)
}

/// A device at 0x1000_0000: a register that counts reads, one that becomes 1 at a certain time, and interrupt inputs.
#[derive(Debug, Default)]
pub(super) struct Device {
    pub reads: u32,
    pub ready_at: Cycles,
    pub lines: u32,
    /// The inputs change to this then.
    pub change: Option<(Cycles, u32)>,
    pub written: Vec<(u32, u32, Cycles)>,
}

pub(super) const COUNT: u32 = 0x1000_0000;
pub(super) const READY: u32 = 0x1000_0004;

impl Bus for Device {
    fn read(&mut self, _: &mut Memory, _: usize, address: u32, _: Width, now: Cycles) -> Result<u32, BusError> {
        match address & !3 {
            COUNT => {
                self.reads += 1;
                Ok(self.reads)
            }
            READY => {
                self.reads += 1;
                Ok((now >= self.ready_at).into())
            }
            _ => Err(BusError),
        }
    }
    fn write(&mut self, _: &mut Memory, _: usize, address: u32, _: Width, value: u32, now: Cycles) -> Result<(), BusError> {
        if address >> 28 != 1 {
            return Err(BusError);
        }
        self.written.push((address, value, now));
        Ok(())
    }
    fn deadline(&self, _: usize) -> Cycles {
        self.change.map_or(Cycles::MAX, |(at, _)| at).min(if self.ready_at == 0 { Cycles::MAX } else { self.ready_at })
    }
    fn tick(&mut self, _: &mut Memory, _: usize, now: Cycles) {
        if let Some((at, lines)) = self.change.filter(|(at, _)| *at <= now) {
            debug_assert!(at <= now);
            self.lines = lines;
            self.change = None;
        }
        if self.ready_at <= now {
            self.ready_at = 0;
        }
    }
    fn irq_lines(&self, _: usize) -> u32 {
        self.lines
    }
    fn steady(&self, _: usize, address: u32) -> bool {
        address == READY
    }
    // the highest number first, to tell it from the default
    fn claim(&mut self, _: usize, pending: u32) -> u32 {
        31 - pending.leading_zeros()
    }
}
