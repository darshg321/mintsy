//! Analog: SENS with the two converters and the temperature sensor (TRM chapter 39), `APB_SARADC` for DMA. Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

#[derive(Debug, Default)]
pub(crate) struct Adc {}

impl Soc {
    /// Both blocks. SENS belongs to the RTC part, and is reset with the rest until something depends on the difference.
    pub(crate) fn adc_reset(&mut self, _mem: &mut Memory) {
        self.adc = Adc::default();
    }
    /// Offset from 0x60008800.
    pub(crate) fn sens_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        self.scratch_read(0x6000_8800 + offset)
    }
    pub(crate) fn sens_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        self.scratch_write(0x6000_8800 + offset, value);
    }
    pub(crate) fn apb_adc_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        self.stub_read(Unit::ApbAdc, offset)
    }
    pub(crate) fn apb_adc_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        self.stub_write(Unit::ApbAdc, offset, value);
    }
    pub(crate) fn adc_event(&mut self, _mem: &mut Memory) {}
}
