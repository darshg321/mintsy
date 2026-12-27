//! USB `OTG_FS`: the STM32F405 device controller, plugged into a virtual PC.
//!
//! `otg_device.rs` is the register file firmware talks to. `otg_host.rs` is the PC at the other end of the cable: it
//! enumerates whatever the firmware describes and exposes its serial port as a byte stream. This file ties the two
//! to virtual time. Nothing here runs unless the firmware touches a register or `next_event` falls due.
#[path = "otg_device.rs"]
mod device;
#[path = "otg_fifo.rs"]
mod fifo;
#[path = "otg_host.rs"]
mod host;
#[cfg(test)]
#[path = "otg_tests.rs"]
mod tests;

use board::Ns;
use device::Device;
use host::Host;
pub use host::Identity;

pub struct OtgFs {
    device: Device,
    host: Host,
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
        Self { device: Device::new(), host: Host::new(), now: 0, next: None }
    }

    /// Chip reset or RCC peripheral reset. The pull-up goes away, so the PC sees the device leave.
    pub fn reset(&mut self) {
        self.device.reset();
        self.host.lose_device();
        self.next = None;
    }

    /// Word access at `0x5000_0000` + `offset`.
    pub fn read(&mut self, offset: u32, now: Ns) -> u32 {
        self.now = now;
        let value = self.device.read(offset, now);
        if Device::read_has_effect(offset) {
            self.settle(now);
        }
        value
    }

    pub fn write(&mut self, offset: u32, value: u32, now: Ns) {
        self.now = now;
        self.device.write(offset, value, now);
        self.settle(now);
    }

    /// When to call `tick` next. May lie in the past after `set_cable`, `host_send` or `host_take`, which do not know
    /// the time: call `tick` as soon as possible then.
    pub fn next_event(&self) -> Option<Ns> {
        self.next
    }

    pub fn tick(&mut self, now: Ns) {
        self.now = now;
        self.device.tick(now);
        self.host.tick(now, &mut self.device);
        self.settle(now);
    }

    /// Level of the `OTG_FS` global interrupt, IRQ 67.
    pub fn irq(&self) -> bool {
        self.device.irq()
    }

    /// D+/D- reach a PC and VBUS is up.
    pub fn set_cable(&mut self, connected: bool) {
        if self.host.set_cable(connected) {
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

    /// Bytes written to the virtual serial port. They wait here until the device accepts them, also while the
    /// firmware reboots or the cable is out.
    pub fn host_send(&mut self, data: &[u8]) {
        if !data.is_empty() {
            self.host.send(data);
            self.wake();
        }
    }

    /// Everything the serial port received since the last call.
    pub fn host_take(&mut self) -> Vec<u8> {
        let (data, was_full) = self.host.take();
        if was_full {
            self.wake();
        }
        data
    }

    /// The PC has enumerated the device and opened its serial port.
    pub fn configured(&self) -> bool {
        self.host.is_open()
    }

    /// What the device calls itself, once the PC has read its descriptors.
    pub fn identity(&self) -> Option<&Identity> {
        self.host.identity()
    }

    fn wake(&mut self) {
        self.next = Some(self.now);
    }

    fn settle(&mut self, now: Ns) {
        self.host.follow(now, &mut self.device);
        self.device.follow_bus(now, self.host.drives_bus());
        self.device.update_irq();
        self.next = earliest(self.device.next_event(), self.host.next_event());
    }
}

fn earliest(a: Option<Ns>, b: Option<Ns>) -> Option<Ns> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}
