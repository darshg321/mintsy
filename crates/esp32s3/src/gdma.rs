//! GDMA, five pairs of channels between peripherals and memory (TRM chapter 3). Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

/// Peripheral numbers of `GDMA_IN_PERI_SEL` and `GDMA_OUT_PERI_SEL` (TRM table 3-1).
pub(crate) mod dma_peripheral {
    /// SPI2, SPI3.
    pub const SPI: usize = 0;
    pub const UHCI: usize = 2;
    pub const I2S: usize = 3;
    pub const LCD_CAM: usize = 5;
    pub const AES: usize = 6;
    pub const SHA: usize = 7;
    pub const ADC: usize = 8;
    pub const RMT: usize = 9;
}

#[derive(Debug, Default)]
pub(crate) struct Gdma {}

impl Soc {
    pub(crate) fn gdma_reset(&mut self, _mem: &mut Memory) {
        self.gdma = Gdma::default();
    }
    pub(crate) fn gdma_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        self.stub_read(Unit::Gdma, offset)
    }
    pub(crate) fn gdma_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        self.stub_write(Unit::Gdma, offset, value);
    }
    pub(crate) fn gdma_event(&mut self, _mem: &mut Memory, _channel: usize) {}

    /// Bytes for a peripheral, from the memory that the descriptors of its out channel list. Returns how many there were;
    /// fewer than asked for means the list has ended, or that no channel serves this peripheral.
    pub(crate) fn gdma_take(&mut self, _mem: &mut Memory, _peripheral: usize, _out: &mut [u8]) -> usize {
        0
    }
    /// Bytes from a peripheral into the memory that the descriptors of its in channel list. `last` ends the frame
    /// (`SUC_EOF`). Returns how many found room.
    pub(crate) fn gdma_give(&mut self, _mem: &mut Memory, _peripheral: usize, _data: &[u8], _last: bool) -> usize {
        0
    }
}
