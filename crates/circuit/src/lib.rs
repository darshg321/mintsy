//! The layout of a board as a part of the circuit that runs. `physics` knows what copper does, `board` runs the circuit, and here one is
//! made for the other: which pad is which pin, what the parts on it are like, and the answers in terms of pins.
#![cfg_attr(test, allow(clippy::unwrap_used))]
pub mod figures;
mod signals;

pub use signals::{Places, Signals};

use board::{BoardSpec, Copper, Fabric, NetId, PartId, PinId, Reply, Source};
use kicad::layout::Layout;
use kicad::{Loaded, Physics};
use physics::line::Lines;
use signals::Plan;
use std::cell::{Cell, OnceCell};
use std::collections::BTreeMap;
use std::thread::JoinHandle;

/// Gives a board that was just switched on the copper of its layout, unless its file says that it is to be ideal or it has no layout.
/// The copper is worked out on a thread of its own; the board waits for it when the first signal moves.
pub fn lay(loaded: &Loaded, fabric: &mut Fabric) {
    if loaded.physics == Physics::Ideal || !loaded.pcb.is_file() {
        return fabric.lay(None);
    }
    let (pcb, circuit) = (loaded.pcb.clone(), Circuit::new(&loaded.spec, fabric, &loaded.sits_at));
    let work = std::thread::spawn(move || Layout::load(&pcb).ok().map(|layout| circuit.signals(&layout)));
    fabric.lay(Some(Box::new(Later { work: Cell::new(Some(work)), done: OnceCell::new() })));
}

/// What has to be known about the running board. It can go to another thread.
pub struct Circuit {
    pub(crate) spec: BoardSpec,
    pub(crate) sits_at: BTreeMap<String, Vec<String>>,
    /// The pins of each part in the order of its entry, with the signal each is part of.
    pub(crate) pins: Vec<Vec<(PinId, Option<NetId>)>>,
}

impl Circuit {
    /// `sits_at` names the connectors of each plug-in.
    pub fn new(spec: &BoardSpec, fabric: &Fabric, sits_at: &BTreeMap<String, Vec<String>>) -> Self {
        let pins = |part: usize| fabric.pins(PartId(part as u32)).map(|(pin, _)| (pin, fabric.signal_of(pin))).collect();
        Self { spec: spec.clone(), sits_at: sits_at.clone(), pins: (0..spec.parts.len()).map(pins).collect() }
    }
    pub fn signals(self, layout: &Layout) -> Signals {
        let places = Places::new(&self, layout);
        let copper = physics::Copper::new(layout);
        let wiring = Plan::new(&self, layout, &places).build(&Lines::new(&copper));
        let mut rise = Vec::new();
        for (part, pins) in self.spec.parts.iter().zip(&self.pins) {
            let is_processor = self.spec.processors.contains(&part.reference);
            rise.extend(pins.iter().map(|_| figures::output_rise(part, is_processor)));
        }
        Signals { wiring, places, rise }
    }
}

/// Signals that are still being worked out.
struct Later {
    work: Cell<Option<JoinHandle<Option<Signals>>>>,
    /// `None` if it could not be done, which leaves the wires ideal.
    done: OnceCell<Option<Signals>>,
}

impl Copper for Later {
    fn answer(&self, source: &Source) -> Option<Reply> {
        let signals = self.done.get_or_init(|| self.work.take().and_then(|work| work.join().ok().flatten()));
        signals.as_ref()?.answer(source)
    }
}
