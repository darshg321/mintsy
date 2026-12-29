//! A controller at its end of the cable, in virtual time.
use crate::wire::{Gadget, Wire};
use board::{Control, Ns, UsbFunction};

/// The registers of a controller, the bus, and the time that both have reached. It is what a chip shows to a computer.
pub struct Port<D> {
    pub device: D,
    wire: Wire,
    now: Ns,
    /// Something changed outside, and nobody said when.
    is_stale: bool,
}

impl<D: Gadget> Port<D> {
    pub fn new(device: D) -> Self {
        Self { device, wire: Wire::new(), now: 0, is_stale: false }
    }
    /// Whoever uses the port does so at this time. Afterwards `next_event` and the interrupts may have changed.
    pub fn at(&mut self, now: Ns) -> &mut Self {
        self.now = self.now.max(now);
        self
    }
    /// D+ and D- reach a computer. Returns whether that is new; then `settle` or `wake` has to follow.
    pub fn set_cable(&mut self, connected: bool) -> bool {
        self.wire.set_cable(connected)
    }
    /// Lets `next_event` ask for a `tick` as soon as possible.
    pub fn wake(&mut self) {
        self.is_stale = true;
    }
    /// The controller was reset, and its pull-up is gone. The cable stays.
    pub fn lose_device(&mut self) {
        self.wire.lose_device();
    }
    pub fn is_configured(&self) -> bool {
        self.wire.is_configured()
    }
    pub fn is_driven(&self) -> bool {
        self.wire.is_driven()
    }

    /// Runs after every change of the registers.
    pub fn settle(&mut self) {
        self.is_stale = false;
        self.wire.follow(self.now, &mut self.device);
        self.device.follow_bus(self.now, self.wire.is_driven());
    }
    pub fn tick(&mut self, now: Ns) {
        self.now = self.now.max(now);
        self.device.tick(now);
        self.wire.tick(now, &mut self.device);
        self.settle();
    }
    pub fn next_event(&self) -> Option<Ns> {
        let stale = self.is_stale.then_some(self.now);
        [stale, self.device.next_event(), self.wire.next_event()].into_iter().flatten().min()
    }
}

/// `at` sets the time for these.
impl<D: Gadget> UsbFunction for Port<D> {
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
