//! MCPWM0 and MCPWM1, motor control PWM (TRM chapter 36).
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::soc::{Soc, Unit};

#[derive(Debug, Default)]
pub(crate) struct Mcpwm {}

impl Soc {
    pub(crate) fn mcpwm_reset(&mut self, n: usize) {
        self.mcpwm[n] = Mcpwm::default();
    }
    pub(crate) fn mcpwm_read(&mut self, n: usize, offset: u32) -> u32 {
        self.stub_read(Unit::Mcpwm(n as u8), offset)
    }
    pub(crate) fn mcpwm_write(&mut self, n: usize, offset: u32, value: u32) {
        self.stub_write(Unit::Mcpwm(n as u8), offset, value);
    }
}
