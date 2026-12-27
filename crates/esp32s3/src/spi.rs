//! SPI2 and SPI3, the general-purpose SPI (TRM chapter 30); `n` = 0 is SPI2. Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

#[derive(Debug, Default)]
pub(crate) struct Spi {}

impl Soc {
    pub(crate) fn spi_reset(&mut self, _mem: &mut Memory, n: usize) {
        self.spi[n] = Spi::default();
    }
    pub(crate) fn spi_read(&mut self, _mem: &mut Memory, n: usize, offset: u32) -> u32 {
        self.stub_read(Unit::Spi(n as u8), offset)
    }
    pub(crate) fn spi_write(&mut self, _mem: &mut Memory, n: usize, offset: u32, value: u32) {
        self.stub_write(Unit::Spi(n as u8), offset, value);
    }
    pub(crate) fn spi_event(&mut self, _mem: &mut Memory, _n: usize) {}
}
