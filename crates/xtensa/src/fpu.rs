//! Floating point: not there yet.

use crate::cpu::Cpu;

impl Cpu {
    pub(crate) fn set_fcr(&mut self, value: u32) {
        self.fcr = value & 0x7F;
    }
    pub(crate) fn set_fsr(&mut self, value: u32) {
        self.fsr = value & 0xF80;
    }
}
