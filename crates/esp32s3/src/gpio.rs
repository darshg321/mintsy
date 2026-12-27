//! Pins: GPIO matrix with sigma delta (TRM chapter 6), IO MUX and RTC IO. The only place that drives pads. Owner: espio.
//!
//! Empty so far: the registers read back what was written, and the firmware gets a finding.
use crate::memory::Memory;
use crate::soc::{Soc, Unit};
use board::{Level, PinId, SerialByte};

/// Pad numbers go to 48; 22 to 25 do not exist.
pub(crate) const PADS: usize = 49;

#[derive(Debug)]
pub(crate) struct Gpio {
    /// Pads that are soldered to something, `GPIO0` to `GPIO48`.
    pins: [Option<PinId>; PADS],
}

impl Gpio {
    /// `pin` finds a pin of the chip by the name of its role.
    pub fn new(pin: impl Fn(&str) -> Option<PinId>) -> Self {
        Self { pins: std::array::from_fn(|n| pin(&format!("GPIO{n}"))) }
    }
    pub fn pin(&self, pad: usize) -> Option<PinId> {
        self.pins[pad]
    }
}

impl Soc {
    /// GPIO matrix, IO MUX and sigma delta. The pads float, except for the pull-ups and pull-downs of the reset state.
    pub(crate) fn gpio_reset(&mut self, _mem: &mut Memory) {}
    /// RTC IO: survives a reset of the core.
    pub(crate) fn rtc_io_reset(&mut self, _mem: &mut Memory) {}

    pub(crate) fn gpio_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        self.stub_read(Unit::Gpio, offset)
    }
    pub(crate) fn gpio_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        self.stub_write(Unit::Gpio, offset, value);
    }
    pub(crate) fn io_mux_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        self.stub_read(Unit::IoMux, offset)
    }
    pub(crate) fn io_mux_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        self.stub_write(Unit::IoMux, offset, value);
    }
    /// Offset from 0x60008400.
    pub(crate) fn rtc_io_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        self.scratch_read(0x6000_8400 + offset)
    }
    pub(crate) fn rtc_io_write(&mut self, _mem: &mut Memory, offset: u32, value: u32) {
        self.scratch_write(0x6000_8400 + offset, value);
    }
    pub(crate) fn gpio_event(&mut self, _mem: &mut Memory) {}

    /// The board moved a pin of the chip to another level.
    pub(crate) fn gpio_level(&mut self, _mem: &mut Memory, _pin: PinId, _level: Level) {}
    /// A character arrived at a pin of the chip.
    pub(crate) fn gpio_serial(&mut self, _mem: &mut Memory, _pin: PinId, _byte: SerialByte) {}
}
