//! USB OTG (TRM chapter 32) as a device, which is what TinyUSB drives: keyboards, disks, serial ports made by firmware. The
//! controller is Synopsys' and lives in the crate `otg`; here are its registers' place, its clock, its interrupt and the
//! pads GPIO19 and GPIO20, which it shares with the USB serial/JTAG controller (`usb_serial_jtag`). As a host it has no model.
use crate::clock::{ns, ticks_at};
use crate::events::{NEVER, slot};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::Soc;
use otg::Otg;

/// `USB_WRAP_OTG_CONF_REG`
const PHY_SEL: u32 = 1 << 2;
const EXCHG_PINS_OVERRIDE: u32 = 1 << 5;
const EXCHG_PINS: u32 = 1 << 6;
const PAD_PULL_OVERRIDE: u32 = 1 << 12;
const DP_PULLUP: u32 = 1 << 13;
const PULLUP_VALUE: u32 = 1 << 17;
const PAD_ENABLE: u32 = 1 << 18;
/// The pads are on, and so are the clocks (`soc/usb_wrap_reg.h`).
const CONF_AFTER_RESET: u32 = PAD_ENABLE | 3 << 19;
/// `USB_SRP_BVALID_IN_IDX` in the GPIO matrix: there is bus power. ESP-IDF ties it to a constant, or to the pin that a board with
/// a supply of its own measures the bus with.
const BVALID: usize = 60;

pub(crate) struct UsbOtg {
    pub core: Otg,
    conf: u32,
    test: u32,
    pulls_up: bool,
}

impl UsbOtg {
    pub fn new() -> Self {
        Self { core: Otg::new(&otg::ESP32S3), conf: CONF_AFTER_RESET, test: 0, pulls_up: false }
    }

    /// What it does to its pads when it has them: whether they are on, the pull-up on D+ with its resistance, and whether D+ and
    /// D- have changed places.
    pub fn pads(&self) -> (bool, Option<f64>, bool) {
        let is_on = self.conf & (PAD_ENABLE | PHY_SEL) == PAD_ENABLE;
        let pulls = if self.conf & PAD_PULL_OVERRIDE != 0 { self.conf & DP_PULLUP != 0 } else { self.pulls_up };
        let ohms = if self.conf & PULLUP_VALUE != 0 { 1.1e3 } else { 2.2e3 };
        let is_swapped = self.conf & (EXCHG_PINS_OVERRIDE | EXCHG_PINS) == EXCHG_PINS_OVERRIDE | EXCHG_PINS;
        (is_on, pulls.then_some(ohms), is_swapped)
    }
}

impl Soc {
    /// `SYSTEM_USB_RST`: the controller and the pads' register go back. The computer sees the device leave.
    pub(crate) fn otg_reset(&mut self, mem: &mut Memory) {
        self.otg.core.reset();
        (self.otg.conf, self.otg.test) = (CONF_AFTER_RESET, 0);
        self.otg_changed(mem);
    }

    /// Call after everything that may have moved the controller on.
    pub(crate) fn otg_changed(&mut self, mem: &mut Memory) {
        self.otg.core.set_vbus(self.gpio.input(BVALID));
        let pulls_up = self.otg.core.pulls_up();
        if std::mem::replace(&mut self.otg.pulls_up, pulls_up) != pulls_up {
            self.usb_pads(mem);
        }
        self.otg_schedule();
    }
    pub(crate) fn otg_schedule(&mut self) {
        self.events.set(slot::USB_OTG, self.otg.core.next_event().map_or(NEVER, ticks_at));
        self.set_source(source::USB_OTG, self.otg.core.irq());
    }
    pub(crate) fn otg_event(&mut self, mem: &mut Memory) {
        self.otg.core.tick(ns(self.now));
        self.otg_changed(mem);
    }

    pub(crate) fn otg_read(&mut self, mem: &mut Memory, offset: u32) -> u32 {
        let value = self.otg.core.read(offset, ns(self.now));
        self.otg_changed(mem);
        value
    }
    pub(crate) fn otg_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        self.otg.core.write(offset, value, ns(self.now));
        self.otg_changed(mem);
    }

    /// `USB_WRAP`
    pub(crate) fn wrap_read(&self, offset: u32) -> u32 {
        match offset {
            0x000 => self.otg.conf,
            0x004 => self.otg.test,
            0x3FC => 0x210_2010,
            _ => 0,
        }
    }
    pub(crate) fn wrap_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        match offset {
            0x000 => {
                self.otg.conf = value;
                self.usb_pads(mem);
            }
            0x004 => self.otg.test = value,
            _ => {}
        }
    }
}
