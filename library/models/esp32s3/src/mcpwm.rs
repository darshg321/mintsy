//! MCPWM0 and MCPWM1, motor control PWM (TRM chapter 36). Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

#[derive(Debug, Default)]
pub(crate) struct Mcpwm {}

impl Soc {
    pub(crate) fn mcpwm_reset(&mut self, _mem: &mut Memory, n: usize) {
        self.mcpwm[n] = Mcpwm::default();
    }
    pub(crate) fn mcpwm_read(&mut self, _mem: &mut Memory, n: usize, offset: u32) -> u32 {
        self.stub_read(Unit::Mcpwm(n as u8), offset)
    }
    pub(crate) fn mcpwm_write(&mut self, _mem: &mut Memory, n: usize, offset: u32, value: u32) {
        self.stub_write(Unit::Mcpwm(n as u8), offset, value);
    }
    pub(crate) fn mcpwm_event(&mut self, _mem: &mut Memory, _n: usize) {}
}
