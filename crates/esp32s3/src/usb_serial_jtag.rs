//! USB serial/JTAG controller (TRM chapter 33). Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

#[derive(Debug, Default)]
pub(crate) struct UsbSerialJtag {}

impl Soc {
    pub(crate) fn usb_reset(&mut self, _mem: &mut Memory) {
        self.usb = UsbSerialJtag::default();
    }
    pub(crate) fn usb_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        self.stub_read(Unit::UsbSerialJtag, offset)
    }
    pub(crate) fn usb_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        self.stub_write(Unit::UsbSerialJtag, offset, value);
    }
    pub(crate) fn usb_event(&mut self, _mem: &mut Memory) {}
}
