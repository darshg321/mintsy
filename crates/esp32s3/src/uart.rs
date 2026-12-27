//! UART0 to UART2 (TRM chapter 26). Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};

#[derive(Debug, Default)]
pub(crate) struct Uart {}

impl Soc {
    pub(crate) fn uart_reset(&mut self, _mem: &mut Memory, n: usize) {
        self.uart[n] = Uart::default();
    }
    pub(crate) fn uart_read(&mut self, _mem: &mut Memory, n: usize, offset: u32) -> u32 {
        self.stub_read(Unit::Uart(n as u8), offset)
    }
    pub(crate) fn uart_write(&mut self, _mem: &mut Memory, n: usize, offset: u32, value: u32) {
        self.stub_write(Unit::Uart(n as u8), offset, value);
    }
    pub(crate) fn uart_event(&mut self, _mem: &mut Memory, _n: usize) {}
}
