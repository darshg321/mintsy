//! What plug-in modules share: their supply range, and a UART whose characters leave one after the other in real
//! time.
use board::{Ctx, PartSpec, PinId, SerialByte};
use std::collections::VecDeque;

/// Supply voltages a module works with. The numbers of the real module go into the harness file.
pub(crate) fn supply_range(spec: &PartSpec, min: f64, max: f64) -> (f64, f64) {
    (spec.param_f64("volts_min", min), spec.param_f64("volts_max", max))
}

pub(crate) struct Transmitter {
    pin: Option<PinId>,
    pub baud: u32,
    /// Timer token of the module that belongs to this transmitter.
    token: u32,
    queue: VecDeque<u8>,
    running: bool,
}

impl Transmitter {
    pub fn new(baud: u32, token: u32) -> Self {
        Self { pin: None, baud, token, queue: VecDeque::new(), running: false }
    }
    pub fn attach(&mut self, pin: Option<PinId>) {
        self.pin = pin;
    }
    /// Power came or went: nothing is on its way any more.
    pub fn reset(&mut self, ctx: &mut Ctx, baud: u32) {
        ctx.cancel(self.token);
        self.queue.clear();
        (self.running, self.baud) = (false, baud);
    }
    /// Characters still to send.
    pub fn queued(&self) -> usize {
        self.queue.len()
    }
    pub fn send(&mut self, ctx: &mut Ctx, bytes: impl IntoIterator<Item = u8>) {
        self.queue.extend(bytes);
        if !self.running {
            self.next(ctx);
        }
    }
    fn next(&mut self, ctx: &mut Ctx) {
        self.running = !self.queue.is_empty();
        if self.running {
            ctx.after(SerialByte::new(0, self.baud).duration(), self.token);
        }
    }
    /// The character in the shift register is out. Call this from `Part::on_timer` for the token.
    pub fn on_timer(&mut self, ctx: &mut Ctx) {
        if let (Some(value), Some(pin)) = (self.queue.pop_front(), self.pin) {
            ctx.send_serial(pin, SerialByte::new(value, self.baud));
        }
        self.next(ctx);
    }
}
