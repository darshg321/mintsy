//! The USB controller "DWC2" of Synopsys as a device, which many microcontrollers have: `OTG_FS` of the STM32F405 (RM0090, chapter
//! 34), USB OTG of the ESP32-S3 (TRM, chapter 32). What differs between them is in `Chip`.
//!
//! `device.rs` is the register file that firmware talks to, `wire.rs` the bus to a computer. The computer itself is
//! somewhere else: it uses the chip as a `UsbFunction`, whether it is this program or the kernel of a real one. `port.rs`
//! ties them to virtual time, for the controllers of other makers too. Nothing here runs unless the firmware touches a register, a computer wants something or
//! `next_event` falls due.
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod device;
mod fifo;
mod port;
#[cfg(test)]
mod tests;
pub mod wire;

use board::{Ns, UsbFunction};
use device::Device;
pub use port::Port;
use wire::Gadget;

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
    port: Port<Device>,
}

impl Otg {
    pub fn new(chip: &'static Chip) -> Self {
        Self { port: Port::new(Device::new(chip)) }
    }

    /// Chip reset or RCC peripheral reset. The pull-up goes away, so the computer sees the device leave.
    pub fn reset(&mut self) {
        self.port.device.reset();
        self.port.lose_device();
    }

    /// Word access.
    pub fn read(&mut self, offset: u32, now: Ns) -> u32 {
        let port = self.port.at(now);
        let value = port.device.read(offset, now);
        if Device::read_has_effect(offset) {
            port.settle();
        }
        value
    }

    pub fn write(&mut self, offset: u32, value: u32, now: Ns) {
        let port = self.port.at(now);
        port.device.write(offset, value, now);
        port.settle();
    }

    /// When to call `tick` next. May lie in the past after `set_cable` and `set_vbus`, which do not know the time: call
    /// `tick` as soon as possible then.
    pub fn next_event(&self) -> Option<Ns> {
        self.port.next_event()
    }

    pub fn tick(&mut self, now: Ns) {
        self.port.tick(now);
    }

    /// Level of the interrupt.
    pub fn irq(&self) -> bool {
        self.port.device.irq()
    }

    /// D+/D- reach a computer and VBUS is up.
    pub fn set_cable(&mut self, connected: bool) {
        if self.port.set_cable(connected) {
            self.port.wake();
        }
    }

    /// The chip sees bus power. On an STM32 only firmware that switches VBUS sensing on cares, but then it stays off the bus
    /// without it, whatever the cable does.
    pub fn set_vbus(&mut self, present: bool) {
        if self.port.device.set_vbus(present) {
            self.port.wake();
        }
    }

    /// Something the firmware set up in a way that works here but not on a chip, in words for the user. Reported once
    /// per reset.
    pub fn take_fault(&mut self) -> Option<String> {
        self.port.device.take_fault()
    }

    /// The device wants to pull D+ up. Whether it gets there is up to the pads.
    pub fn pulls_up(&self) -> bool {
        self.port.device.pulled_up()
    }

    /// A computer has chosen a configuration.
    pub fn is_configured(&self) -> bool {
        self.port.is_configured()
    }

    /// The port for a computer that looks at it at this time. Afterwards `next_event` and `irq` may have changed.
    pub fn at(&mut self, now: Ns) -> &mut dyn UsbFunction {
        self.port.at(now)
    }
}
