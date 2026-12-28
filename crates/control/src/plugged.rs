//! The cables between the board and the computer that this program runs on.
use crate::World;
use crate::serial::Terminals;
use board::Ns;
use usb::Computer;
use usb::vhci::{Cables, Hub};

/// Until then the program of `exec` has started.
const LENT: Ns = 3_000_000_000;

/// Whether the USB devices of a board belong into this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Wish {
    /// Nobody has said anything about this board: the settings count, and what would act by itself stays out.
    #[default]
    AsUsual,
    In,
    Out,
}

impl World {
    /// Somebody wants the USB devices of the board in this computer, all of them. Needs the setup that `setup usb` describes.
    pub fn connect(&mut self) -> Result<(), String> {
        if let Some(cables) = &mut self.cables {
            cables.let_all_in();
            if cables.take_change() {
                self.share();
            }
        } else {
            self.unconnected = None;
            self.plug_in(false)?;
        }
        self.wish = Wish::In;
        Ok(())
    }
    /// After the start, and whenever the devices are there again: plugs them in as far as that is wanted. When nobody has asked for
    /// it, nothing is said about a board without such devices or a computer that is not set up for them.
    pub fn join(&mut self) {
        self.lent = None;
        if self.cables.is_some() {
            return;
        }
        match self.wish {
            Wish::In => self.unconnected = self.plug_in(false).err(),
            Wish::AsUsual if self.usual.connects => _ = self.plug_in(true),
            Wish::AsUsual | Wish::Out => {}
        }
    }
    fn plug_in(&mut self, only_quiet: bool) -> Result<(), String> {
        if self.has_program() {
            return Err(format!("{} has the devices of the board; `exec stop` ends it", self.program_name()));
        }
        let all: Vec<String> = self.loaded.spec.parts.iter().map(|part| part.reference.clone()).collect();
        // first the board: a computer is not asked for something that nobody needs
        if !all.iter().any(|part| usb::Board::usb(&mut self.machine, part, &mut |_| ())) {
            return Err("this board has no USB device that can be plugged into this computer".into());
        }
        let program = std::env::current_exe().map_err(|error| format!("this program: {error}"))?;
        let cables = Cables::new(Hub::open()?, &mut self.machine, all.iter().map(String::as_str));
        self.cables = Some(if only_quiet { cables.only_quiet() } else { cables });
        self.terminals = Terminals::with(program);
        self.share();
        Ok(())
    }
    /// The simulated computer gets what is not for this one: chips that are only simulated as a serial port, and what is kept out.
    fn share(&mut self) {
        let taken: Vec<String> = self.cables.as_ref().map_or_else(Vec::new, |cables| {
            cables.connections().into_iter().filter(|c| c.acts.is_none()).map(|c| c.reference).collect()
        });
        let all = self.loaded.spec.parts.iter().map(|part| part.reference.as_str());
        self.computer = Computer::new(&mut self.machine, all.filter(|part| !taken.iter().any(|taken| taken == part)));
    }
    /// Lets the devices and the kernel have what they have for each other. True when something happened.
    pub(crate) fn attend_cables(&mut self) -> bool {
        let Some(cables) = &mut self.cables else { return false };
        let is_busy = cables.poll(&mut self.machine);
        if cables.take_change() {
            self.share();
        }
        is_busy
    }

    /// Pulls them out of this computer. The simulated one gets them.
    pub(crate) fn leave(&mut self) {
        if self.cables.take().is_some() {
            self.share();
            (self.files, self.terminals) = (Vec::new(), Terminals::default());
        }
    }
    /// The same, because somebody wants it: they do not come back by themselves.
    pub fn disconnect(&mut self) {
        self.wish = Wish::Out;
        self.leave();
    }
    /// For a program that `exec` starts, perhaps `after` some time. `Err` when somebody wants them in this computer.
    pub fn lend_devices(&mut self, after: Option<Ns>) -> Result<(), String> {
        if self.cables.is_none() {
            return Ok(());
        }
        if self.wish == Wish::In {
            return Err("the board is plugged into this computer, where every program finds it: start this one as usual".into());
        }
        self.leave();
        self.lent = Some(self.now() + after.unwrap_or(0) + LENT);
        Ok(())
    }

    /// Whether this computer has a device of the board, or will as soon as it answers.
    pub fn is_in_this_computer(&self) -> bool {
        self.cables.as_ref().is_some_and(|cables| cables.connections().iter().any(|connection| connection.acts.is_none()))
    }
    /// One sentence about what is not in this computer although somebody may expect it.
    pub fn not_in_this_computer(&self) -> Option<String> {
        let kept_out = || {
            let cables = self.cables.as_ref()?;
            let each: Vec<String> = cables.kept_out().map(|(part, acts)| format!("{part} is {}", acts.name())).collect();
            (!each.is_empty()).then(|| {
                format!("{}, which is not plugged into this computer by itself; `usb connect` does it", each.join(" and "))
            })
        };
        self.unconnected.clone().or_else(kept_out)
    }
}
