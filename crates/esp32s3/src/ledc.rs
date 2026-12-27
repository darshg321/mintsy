//! LEDC, LED PWM controller (TRM chapter 35). Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

#[derive(Debug, Default)]
pub(crate) struct Ledc {}

impl Soc {
    pub(crate) fn ledc_reset(&mut self, _mem: &mut Memory) {
        self.ledc = Ledc::default();
    }
    pub(crate) fn ledc_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        self.stub_read(Unit::Ledc, offset)
    }
    pub(crate) fn ledc_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        self.stub_write(Unit::Ledc, offset, value);
    }
    pub(crate) fn ledc_event(&mut self, _mem: &mut Memory) {}
}
