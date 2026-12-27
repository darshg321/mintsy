//! PCNT, pulse counter (TRM chapter 38). Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

#[derive(Debug, Default)]
pub(crate) struct Pcnt {}

impl Soc {
    pub(crate) fn pcnt_reset(&mut self, _mem: &mut Memory) {
        self.pcnt = Pcnt::default();
    }
    pub(crate) fn pcnt_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        self.stub_read(Unit::Pcnt, offset)
    }
    pub(crate) fn pcnt_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        self.stub_write(Unit::Pcnt, offset, value);
    }
    pub(crate) fn pcnt_event(&mut self, _mem: &mut Memory) {}
}
