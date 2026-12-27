//! I2C0 and I2C1 (TRM chapter 27). Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

#[derive(Debug, Default)]
pub(crate) struct I2c {}

impl Soc {
    pub(crate) fn i2c_reset(&mut self, _mem: &mut Memory, n: usize) {
        self.i2c[n] = I2c::default();
    }
    pub(crate) fn i2c_read(&mut self, _mem: &mut Memory, n: usize, offset: u32) -> u32 {
        self.stub_read(Unit::I2c(n as u8), offset)
    }
    pub(crate) fn i2c_write(&mut self, _mem: &mut Memory, n: usize, offset: u32, value: u32) {
        self.stub_write(Unit::I2c(n as u8), offset, value);
    }
    pub(crate) fn i2c_event(&mut self, _mem: &mut Memory, _n: usize) {}
}
