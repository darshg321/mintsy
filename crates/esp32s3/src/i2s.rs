//! I2S0 and I2S1 (TRM chapter 28). Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

#[derive(Debug, Default)]
pub(crate) struct I2s {}

impl Soc {
    pub(crate) fn i2s_reset(&mut self, _mem: &mut Memory, n: usize) {
        self.i2s[n] = I2s::default();
    }
    pub(crate) fn i2s_read(&mut self, _mem: &mut Memory, n: usize, offset: u32) -> u32 {
        self.stub_read(Unit::I2s(n as u8), offset)
    }
    pub(crate) fn i2s_write(&mut self, _mem: &mut Memory, n: usize, offset: u32, value: u32) {
        self.stub_write(Unit::I2s(n as u8), offset, value);
    }
    pub(crate) fn i2s_event(&mut self, _mem: &mut Memory, _n: usize) {}
}
