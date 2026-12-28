//! USB `OTG_FS`: the device controller of the STM32F405.
//!
//! `otg_device.rs` is the register file that firmware talks to, `otg_wire.rs` the bus to a computer. The computer itself is
//! somewhere else: it uses the chip as a `UsbFunction`, whether it is this program or the kernel of a real one. This file
//! ties them to virtual time. Nothing here runs unless the firmware touches a register, a computer wants something or
//! `next_event` falls due.
#[path = "otg_device.rs"]
mod device;
#[path = "otg_fifo.rs"]
mod fifo;
#[cfg(test)]
#[path = "otg_tests.rs"]
mod tests;
#[path = "otg_wire.rs"]
mod wire;

use board::{Control, Ns, UsbFunction};
use device::Device;
use wire::Wire;

pub struct OtgFs {
    device: Device,
    wire: Wire,
    /// Latest time the simulation told us about.
    now: Ns,
    next: Option<Ns>,
}

impl Default for OtgFs {
    fn default() -> Self {
        Self::new()
    }
}

impl OtgFs {
    pub fn new() -> Self {
        Self { device: Device::new(), wire: Wire::new(), now: 0, next: None }
    }

    /// Chip reset or RCC peripheral reset. The pull-up goes away, so the computer sees the device leave.
    pub fn reset(&mut self) {
        self.device.reset();
        self.wire.lose_device();
        self.next = None;
    }

    /// Word access at `0x5000_0000` + `offset`.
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

    /// Level of the `OTG_FS` global interrupt, IRQ 67.
    pub fn irq(&self) -> bool {
        self.device.irq()
    }

    /// D+/D- reach a computer and VBUS is up.
    pub fn set_cable(&mut self, connected: bool) {
        if self.wire.set_cable(connected) {
            self.wake();
        }
    }

    /// PA9 sees bus power. Only firmware that switches VBUS sensing on cares, but then it stays off the bus without it,
    /// whatever the cable does.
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
impl UsbFunction for OtgFs {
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
