//! The same as `guard` for chips that run a program: a bug in the model of one ends in a finding, and the board goes on.
use crate::guard::words;
use crate::processor::{Control, Line, Processor, SerialPort, UsbFunction};
use crate::{Fabric, Kind, NewProcessor, Ns, PartId, PartSpec, Severity};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::Path;

/// Lends the board to a chip for as long as `work` takes. It is swapped into the chip, where `place` says, so that peripherals
/// reach it without a detour, and it comes back on every way out: also when the model breaks down, or the board would be lost
/// with it.
pub fn lend<C, R>(
    chip: &mut C,
    board: &mut Box<Fabric>,
    place: fn(&mut C) -> &mut Box<Fabric>,
    work: impl FnOnce(&mut C) -> R,
) -> R {
    std::mem::swap(place(chip), board);
    let result = catch_unwind(AssertUnwindSafe(|| work(chip)));
    std::mem::swap(place(chip), board);
    result.unwrap_or_else(|panic| resume_unwind(panic))
}

struct Guard {
    /// `None` when it broke down before it was made. In a cell because a chip hands out its ports only for an exclusive
    /// reference, also for a mere question.
    inner: RefCell<Option<Box<dyn Processor>>>,
    /// What the model said when it broke down. It never runs again, because nobody knows what state it is in.
    broken: RefCell<Option<String>>,
    told: bool,
    reference: String,
    part: PartId,
    /// The serial port that was asked for last.
    port: usize,
}

/// Makes a chip whose panics stay in this module.
pub fn processor(
    spec: &PartSpec,
    board: &mut Box<Fabric>,
    part: PartId,
    program: Option<&Path>,
    new: NewProcessor,
) -> Result<Box<dyn Processor>, String> {
    let (inner, broken) = match catch_unwind(AssertUnwindSafe(|| new(spec, board, part, program))) {
        Ok(chip) => (Some(chip?), None),
        Err(panic) => (None, Some(words(panic.as_ref()))),
    };
    let (inner, broken) = (RefCell::new(inner), RefCell::new(broken));
    Ok(Box::new(Guard { inner, broken, told: false, reference: spec.reference.clone(), part, port: 0 }))
}

impl Guard {
    /// One call of the model. `None` once it is broken.
    fn ask<R>(&self, action: impl FnOnce(&mut dyn Processor) -> R) -> Option<R> {
        if self.broken.borrow().is_some() {
            return None;
        }
        let mut inner = self.inner.borrow_mut();
        let chip = inner.as_deref_mut()?;
        match catch_unwind(AssertUnwindSafe(|| action(chip))) {
            Ok(result) => Some(result),
            Err(panic) => {
                *self.broken.borrow_mut() = Some(words(panic.as_ref()));
                None
            }
        }
    }
    fn ask_usb<R>(&self, action: impl FnOnce(&mut dyn UsbFunction) -> R) -> Option<R> {
        self.ask(|chip| chip.usb().map(action)).flatten()
    }
    fn ask_port<R>(&self, action: impl FnOnce(&mut dyn SerialPort) -> R) -> Option<R> {
        self.ask(|chip| chip.serial(self.port).map(action)).flatten()
    }
    /// Lets go of every pin and says so, once.
    #[cold]
    fn dead(&mut self, board: &mut Fabric) -> String {
        let (name, why) = (&self.reference, self.broken.get_mut().clone().unwrap_or_default());
        if !std::mem::replace(&mut self.told, true) {
            for pin in board.pins(self.part).map(|(pin, _)| pin).collect::<Vec<_>>() {
                board.release(pin);
                board.load(pin, 0.0);
            }
            board.report(Severity::Error, Kind::Program, &[name], || {
                format!(
                    "the model of {name} has a bug and stopped: {why}. {name} is dead from here on, the rest of the board goes on"
                )
            });
        }
        format!("the model of {name} has a bug: {why}")
    }
}

impl Processor for Guard {
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String> {
        match self.ask(|chip| chip.run_until(board, until)) {
            Some(result) => result,
            None => Err(self.dead(board)),
        }
    }
    fn status(&self) -> Value {
        self.ask(|chip| chip.status()).unwrap_or_else(|| {
            let why = self.broken.borrow().clone().unwrap_or_default();
            json!({ "name": self.reference, "state": "broken", "lockup": format!("its model has a bug: {why}") })
        })
    }
    /// What a chip that broke down holds is worth nothing: whoever keeps it stays with what he had before.
    fn flash(&mut self) -> Option<&[u8]> {
        if self.broken.get_mut().is_some() {
            return None;
        }
        let chip = self.inner.get_mut().as_deref_mut()?;
        // moved in, so that what comes out may live as long as the chip
        let ask = move || {
            let chip = chip;
            chip.flash()
        };
        match catch_unwind(AssertUnwindSafe(ask)) {
            Ok(flash) => flash,
            Err(panic) => {
                *self.broken.get_mut() = Some(words(panic.as_ref()));
                None
            }
        }
    }
    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        self.ask_usb(|_| ()).is_some().then_some(self as &mut dyn UsbFunction)
    }
    fn serial(&mut self, index: usize) -> Option<&mut dyn SerialPort> {
        self.port = index;
        self.ask_port(|_| ()).is_some().then_some(self as &mut dyn SerialPort)
    }
}

/// What a computer sees of a chip that breaks down while it is being asked: a device that is gone.
impl UsbFunction for Guard {
    fn attached(&self) -> bool {
        self.ask_usb(|usb| usb.attached()).unwrap_or(false)
    }
    fn is_high_speed(&self) -> bool {
        self.ask_usb(|usb| usb.is_high_speed()).unwrap_or(false)
    }
    fn control(&mut self, setup: [u8; 8], data: &[u8]) -> Control {
        self.ask_usb(|usb| usb.control(setup, data)).unwrap_or(Control::Stall)
    }
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize {
        self.ask_usb(|usb| usb.bulk_out(endpoint, data)).unwrap_or(0)
    }
    fn bulk_in(&mut self, endpoint: u8, limit: usize) -> Option<Vec<u8>> {
        self.ask_usb(|usb| usb.bulk_in(endpoint, limit)).flatten()
    }
    fn is_halted(&self, endpoint: u8) -> bool {
        self.ask_usb(|usb| usb.is_halted(endpoint)).unwrap_or(false)
    }
}

impl SerialPort for Guard {
    fn name(&self) -> String {
        self.ask_port(|port| port.name()).unwrap_or_else(|| self.reference.clone())
    }
    fn ready(&self) -> bool {
        self.ask_port(|port| port.ready()).unwrap_or(false)
    }
    fn send(&mut self, data: &[u8]) {
        self.ask_port(|port| port.send(data));
    }
    fn take(&mut self) -> Vec<u8> {
        self.ask_port(|port| port.take()).unwrap_or_default()
    }
    fn configure(&mut self, line: Line) {
        self.ask_port(|port| port.configure(line));
    }
}
