//! The registers of the vector extension and what its instructions do.

use crate::access::Fault;
use crate::cpu::Cpu;
use crate::op::Op;
use crate::{Bus, Cycles, Memory, sr};

#[derive(Debug, Clone, Default)]
#[allow(dead_code)] // the instructions are still to come
pub(crate) struct Registers {
    pub q: [u128; 8],
    pub user: [u32; 19],
}

/// Why an instruction did not happen.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
pub(crate) enum Failure {
    Fault(Fault),
    /// This crate cannot do it.
    Unknown,
}

impl Registers {
    pub fn read(&self, number: u8) -> u32 {
        self.user.get(usize::from(number)).copied().unwrap_or(0)
    }

    pub fn write(&mut self, number: u8, value: u32) {
        if let Some(register) = self.user.get_mut(usize::from(number)) {
            *register = value;
        }
    }
}

impl Cpu {
    pub(crate) fn set_gpio_out<B: Bus>(&mut self, bus: &mut B, value: u8, now: Cycles) {
        self.vector.write(sr::GPIO_OUT, value.into());
        bus.gpio_out(self.core(), value, now);
    }

    #[allow(clippy::unused_self)] // until then
    #[inline(never)]
    pub(crate) fn vector_op<B: Bus>(&mut self, _: &mut Memory, _: &mut B, _: Op, _: Cycles) -> Result<(), Failure> {
        Err(Failure::Unknown)
    }
}
