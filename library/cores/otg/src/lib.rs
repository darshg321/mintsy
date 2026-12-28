//! The USB controller "DWC2" of Synopsys as a device, which many microcontrollers have: `OTG_FS` of the STM32F405 (RM0090, chapter
//! 34), USB OTG of the ESP32-S3 (TRM, chapter 32). What differs between them is in `Chip`.
//!
//! `device.rs` is the register file that firmware talks to, `wire.rs` the bus to a computer. The computer itself is
//! somewhere else: it uses the chip as a `UsbFunction`, whether it is this program or the kernel of a real one. This file
//! ties them to virtual time. Nothing here runs unless the firmware touches a register, a computer wants something or
//! `next_event` falls due.
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod device;
mod fifo;
#[cfg(test)]
mod tests;
mod wire;

use board::{Control, Ns, UsbFunction};
use device::Device;

pub use device::Token;
pub use wire::{Controller, Wire};

/// How the controller was built into a chip.
#[derive(Debug)]
pub struct Chip {
    /// Endpoints in each direction, with the control endpoint.
    pub endpoints: usize,
    /// Transmit FIFOs, with the one of the control endpoint: as many IN endpoints can work at a time.
    pub transmit_fifos: usize,
    /// Words of FIFO memory.
    pub words: u32,
    /// `GUID` after a reset, `GSNPSID` and `GHWCFG1` to `4`: drivers read from them what there is. The values are from
    /// `dwc2_info.md` of TinyUSB, which people have read from the chips.
    pub guid: u32,
    pub release: u32,
    pub hardware: [u32; 4],
    /// ST's register `GCCFG` switches the transceiver on and says where the bus voltage is seen. Without it both are the
    /// business of the chip around the controller.
    pub has_gccfg: bool,
}

pub const STM32F405: Chip = Chip {
    endpoints: 4,
    transmit_fifos: 4,
    words: 320,
    guid: 0x1200,
    release: 0x4F54_281A,
    hardware: [0, 0x229D_CD20, 0x0200_01E8, 0x0FF0_8030],
    has_gccfg: true,
};
pub const ESP32S3: Chip = Chip {
    endpoints: 7,
    transmit_fifos: 5,
    words: 256,
    guid: 0,
    release: 0x4F54_400A,
    hardware: [0, 0x224D_D930, 0x00C8_04B5, 0xD3F0_A030],
    has_gccfg: false,
};

pub struct Otg {
    device: Device,
    wire: Wire,
    /// Latest time the simulation told us about.
    now: Ns,
    next: Option<Ns>,
}

impl Otg {
    pub fn new(chip: &'static Chip) -> Self {
        Self { device: Device::new(chip), wire: Wire::new(), now: 0, next: None }
    }

    /// Chip reset or RCC peripheral reset. The pull-up goes away, so the computer sees the device leave.
    pub fn reset(&mut self) {
        self.device.reset();
        self.wire.lose_device();
        self.next = None;
    }

    /// Word access.
    pub fn read(&mut self, offset: u32, now: Ns) -> u32 {
        self.now = now;
        let value = self.device.read(offset, now);
        if Device::read_has_effect(offset) {
            self.settle();
        }
        value
    }

    pub fn write(&mut self, offset: u32, value: u32, now: Ns) {
        self.now = now;
        self.device.write(offset, value, now);
        self.settle();
    }

    /// When to call `tick` next. May lie in the past after `set_cable` and `set_vbus`, which do not know the time: call
    /// `tick` as soon as possible then.
    pub fn next_event(&self) -> Option<Ns> {
        self.next
    }

    pub fn tick(&mut self, now: Ns) {
        self.now = now;
        self.device.tick(now);
        self.wire.tick(now, &mut self.device);
        self.settle();
    }

    /// Level of the interrupt.
    pub fn irq(&self) -> bool {
        self.device.irq()
    }

    /// D+/D- reach a computer and VBUS is up.
    pub fn set_cable(&mut self, connected: bool) {
        if self.wire.set_cable(connected) {
            self.wake();
        }
    }

    /// The chip sees bus power. On an STM32 only firmware that switches VBUS sensing on cares, but then it stays off the bus
    /// without it, whatever the cable does.
    pub fn set_vbus(&mut self, present: bool) {
        if self.device.set_vbus(present) {
            self.wake();
        }
    }

    /// Something the firmware set up in a way that works here but not on a chip, in words for the user. Reported once
    /// per reset.
    pub fn take_fault(&mut self) -> Option<String> {
        self.device.take_fault()
    }

    /// The device wants to pull D+ up. Whether it gets there is up to the pads.
    pub fn pulls_up(&self) -> bool {
        self.device.pulled_up()
    }

    /// A computer has chosen a configuration.
    pub fn is_configured(&self) -> bool {
        self.wire.is_configured()
    }

    /// The port for a computer that looks at it at this time. Afterwards `next_event` and `irq` may have changed.
    pub fn at(&mut self, now: Ns) -> &mut dyn UsbFunction {
        self.now = self.now.max(now);
        self
    }

    fn wake(&mut self) {
        self.next = Some(self.now);
    }

    fn settle(&mut self) {
        self.wire.follow(self.now, &mut self.device);
        self.device.follow_bus(self.now, self.wire.is_driven());
        self.device.update_irq();
        self.next = earliest(self.device.next_event(), self.wire.next_event());
    }
}

/// `at` sets the time for these.
impl UsbFunction for Otg {
    fn attached(&self) -> bool {
        self.wire.is_attached()
    }
    fn control(&mut self, setup: [u8; 8], data: &[u8]) -> Control {
        let answer = self.wire.control(self.now, &mut self.device, setup, data);
        self.settle();
        answer
    }
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize {
        let count = self.wire.bulk_out(self.now, &mut self.device, endpoint, data);
        self.settle();
        count
    }
    fn bulk_in(&mut self, endpoint: u8, _limit: usize) -> Option<Vec<u8>> {
        let packet = self.wire.bulk_in(self.now, &mut self.device, endpoint);
        self.settle();
        packet
    }
    fn is_halted(&self, endpoint: u8) -> bool {
        self.wire.is_halted(&self.device, endpoint)
    }
}

fn earliest(a: Option<Ns>, b: Option<Ns>) -> Option<Ns> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}
