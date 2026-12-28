//! A board with everything that runs on it: the `Fabric`, its processors and their programs.
#![cfg_attr(test, allow(clippy::unwrap_used))]
#[cfg(test)]
mod tests;

use board::{BoardSpec, Fabric, Kind, ModelFactory, NewProcessor, Ns, Processor, Program, SerialPort, Severity, UsbFunction};
use loader::Make;
use serde_json::Value;
use std::path::Path;

/// How long one of several processors runs before it is the next one's turn. What one does to a pin reaches those that
/// had their turn before it this much late.
const TURN: Ns = 1_000;
/// How often the board as a whole is looked at.
const LOOK: Ns = 100_000_000;

struct Slot {
    reference: String,
    chip: Box<dyn Processor>,
}

pub struct Machine {
    board: Box<Fabric>,
    /// In the order of `BoardSpec::processors`.
    processors: Vec<Slot>,
    /// Serial ports a computer gets from this board: part, and number at that part.
    ports: Vec<(String, usize)>,
    over_usb: Vec<Program>,
    now: Ns,
}

impl Machine {
    /// Switches a board on. Processors without a program stay empty, and without any processor only the parts live.
    /// `Err` is for programs that cannot be used; everything wrong with the board itself is a finding.
    pub fn new(spec: &BoardSpec, models: ModelFactory, programs: &[Program]) -> Result<Self, String> {
        let mut board = Box::new(Fabric::new(spec, models)?);
        for program in programs.iter().filter(|program| program.into.is_some()) {
            fill_memory(&mut board, program)?;
        }
        let mut processors = Vec::new();
        for part in board.processors().to_vec() {
            let reference = board.part_name(part).to_owned();
            let own = programs.iter().find(|p| p.processor == reference && p.into.is_none() && p.over.is_none());
            let Some(entry) = spec.parts.get(part.0 as usize) else { continue };
            match maker(&entry.model) {
                Ok(new) => {
                    let chip = new(entry, &mut board, part, own.map(|program| program.file.as_path()))?;
                    processors.push(Slot { reference, chip });
                }
                Err(why) => board.report(Severity::Error, Kind::Library, &[&reference], || {
                    format!("{reference} runs no program and its pins float: {why}")
                }),
            }
        }
        let over_usb: Vec<Program> = programs.iter().filter(|program| program.over.is_some()).cloned().collect();
        let mut machine = Self { board, processors, ports: Vec::new(), over_usb, now: 0 };
        for part in &spec.parts {
            while machine.serial(&part.reference, machine.ports_of(&part.reference), |_| ()).is_some() {
                let index = machine.ports_of(&part.reference);
                machine.ports.push((part.reference.clone(), index));
            }
        }
        Ok(machine)
    }

    /// Runs the board. `Err` when no processor can go on, for example because the only one locked up; the board can still
    /// be inspected, and run on.
    pub fn run_for(&mut self, ns: Ns) -> Result<(), String> {
        let end = self.now + ns;
        let turn = if self.processors.len() > 1 { TURN } else { Ns::MAX };
        while self.now < end {
            let look = (self.now / LOOK + 1) * LOOK;
            let until = end.min(self.now.saturating_add(turn)).min(look);
            let mut running = self.processors.is_empty();
            let mut trouble = None;
            for Slot { chip, .. } in &mut self.processors {
                match chip.run_until(&mut self.board, until) {
                    Ok(()) => running = true,
                    Err(reason) => trouble = trouble.or(Some(reason)),
                }
            }
            self.board.advance_to(until);
            self.now = until;
            if until == look {
                self.board.inspect();
            }
            if let Some(reason) = trouble.filter(|_| !running) {
                return Err(reason);
            }
        }
        Ok(())
    }

    /// Time since power-on.
    pub fn now(&self) -> Ns {
        self.now
    }
    pub fn board(&mut self) -> &mut Fabric {
        &mut self.board
    }
    /// What runs on the board, with the references of the parts.
    pub fn processors(&self) -> impl Iterator<Item = (&str, &dyn Processor)> {
        self.processors.iter().map(|slot| (slot.reference.as_str(), slot.chip.as_ref()))
    }
    /// `{reference: Processor::status}`.
    pub fn status(&self) -> Value {
        self.processors().map(|(reference, chip)| (reference.to_owned(), chip.status())).collect()
    }

    fn ports_of(&self, reference: &str) -> usize {
        self.ports.iter().filter(|(part, _)| part == reference).count()
    }

    // ---- the computer's side -----------------------------------------------------------------------------
    /// The serial ports a computer gets from this board, as part and number for `serial`.
    pub fn ports(&self) -> &[(String, usize)] {
        &self.ports
    }
    /// Uses a serial port of a processor or of another part. `None` when there is no such port.
    pub fn serial<R>(&mut self, reference: &str, index: usize, action: impl FnOnce(&mut dyn SerialPort) -> R) -> Option<R> {
        match self.processors.iter_mut().find(|slot| slot.reference == reference) {
            Some(slot) => slot.chip.serial(index).map(action),
            None => self.board.serial(reference, index, action),
        }
    }
    /// The same for a USB device port.
    pub fn usb<R>(&mut self, reference: &str, action: impl FnOnce(&mut dyn UsbFunction) -> R) -> Option<R> {
        match self.processors.iter_mut().find(|slot| slot.reference == reference) {
            Some(slot) => slot.chip.usb().map(action),
            None => self.board.usb(reference, action),
        }
    }
    /// The flash inside a processor: see `Processor::flash`.
    pub fn flash(&mut self, reference: &str) -> Option<&[u8]> {
        self.processors.iter_mut().find(|slot| slot.reference == reference)?.chip.flash()
    }
    /// Programs that a tool on the computer loads through a USB chip once the board has power (`Program::over`). Whoever
    /// plays that tool takes them from here: `usb::load_programs`.
    pub fn take_over_usb(&mut self) -> Vec<Program> {
        std::mem::take(&mut self.over_usb)
    }
}

/// What makes a processor of this model: a module of the library, or why there is none.
fn maker(model: &str) -> Result<NewProcessor, String> {
    match loader::find(model)? {
        Some((_, Make::Processor(new))) => Ok(new),
        _ => Err(format!("BoardSim has no CPU for {model}")),
    }
}

/// Puts a program into the memory chip it starts from. A fault may have removed that chip, which is no reason to give up.
fn fill_memory(board: &mut Fabric, program: &Program) -> Result<(), String> {
    let (chip, file) = (program.into.as_deref().unwrap_or_default(), program.file.as_path());
    let data = read(file)?;
    let end = program.offset + data.len();
    match board.contents(chip) {
        Some(memory) => match memory.get_mut(program.offset..end) {
            Some(place) => place.copy_from_slice(&data),
            None => return Err(format!("{} ends at byte {end}, but {chip} has only {}", file.display(), memory.len())),
        },
        None => board.report(Severity::Error, Kind::Program, &[chip], || {
            format!("{} is meant for {chip}, which is not a memory chip that is on the board", file.display())
        }),
    }
    Ok(())
}

fn read(file: &Path) -> Result<Vec<u8>, String> {
    host::fs::read(file).map_err(|error| format!("cannot read {}: {error}", file.display()))
}
