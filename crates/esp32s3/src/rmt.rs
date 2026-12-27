//! RMT, remote control peripheral (TRM chapter 37). Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

#[derive(Debug, Default)]
pub(crate) struct Rmt {}

impl Soc {
    pub(crate) fn rmt_reset(&mut self, _mem: &mut Memory) {
        self.rmt = Rmt::default();
    }
    pub(crate) fn rmt_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        self.stub_read(Unit::Rmt, offset)
    }
    pub(crate) fn rmt_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        self.stub_write(Unit::Rmt, offset, value);
    }
    pub(crate) fn rmt_event(&mut self, _mem: &mut Memory) {}
}
