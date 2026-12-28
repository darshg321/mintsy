//! The layout of a board as a part of the circuit that runs. `physics` knows what copper does, `board` runs the circuit, and here one is
//! made for the other: which pad is which pin, what the parts on it are like, and the answers in terms of pins.
#![cfg_attr(test, allow(clippy::unwrap_used))]
mod emission;
pub mod figures;
mod signals;
mod store;
mod supply;

pub use signals::{Places, Signals};
pub use store::folder as kept_in;
pub use supply::{Holder, RailData};

use board::{Air, BoardSpec, Copper, Fabric, Feeder, Field, NetId, PartId, PartSpec, PinId, Rate, Reply, Source, Supply};
use emission::Emitter;
use host::time::{Duration, Instant};
use kicad::layout::Layout;
use kicad::{Loaded, Physics};
use physics::line::Lines;
use signals::Plan;
use std::cell::{Cell, OnceCell};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread::JoinHandle;

/// How far the copper of a board is, for whoever shows it.
#[derive(Clone)]
pub struct Work {
    percent: Arc<AtomicU32>,
    tell: fn(u32),
}

impl Work {
    fn new(tell: fn(u32)) -> Self {
        Self { percent: Arc::default(), tell }
    }
    /// Of a hundred.
    pub fn percent(&self) -> u32 {
        self.percent.load(Ordering::Acquire).min(100)
    }
    fn add(&self, percent: u32) {
        self.percent.fetch_add(percent, Ordering::AcqRel);
        // without threads nobody can look meanwhile
        if host::IN_BROWSER && self.percent() < 100 {
            (self.tell)(self.percent());
        }
    }
    /// Returns when it is done, or when it takes longer than an instant and nobody wants to wait any more: whether it is done. Whoever is to
    /// be told hears how far it is, but also only after that instant. The work itself goes on, and its result is kept for the next time.
    pub fn wait(&self, goes_on: impl Fn() -> bool) -> bool {
        const INSTANT: Duration = Duration::from_millis(400);
        const LOOK: Duration = Duration::from_millis(20);
        let start = Instant::now();
        let mut told = None;
        while self.percent() < 100 {
            if start.elapsed() > INSTANT {
                if !goes_on() {
                    return false;
                }
                if told != Some(self.percent()) {
                    told = Some(self.percent());
                    (self.tell)(self.percent());
                }
            }
            host::thread::sleep(LOOK);
        }
        true
    }
}

/// Counts as done whatever happens to the thread that does it.
struct Ends(Work);
impl Drop for Ends {
    fn drop(&mut self) {
        self.0.add(100);
    }
}

/// Gives a board that was just switched on the copper of its layout, unless its file says that it is to be ideal or it has no layout.
/// The copper is worked out on a thread of its own; the board waits for it when the first signal moves. `None` if there is nothing to do.
/// Where there are no threads, as in a browser, it is done when this returns.
pub fn lay(loaded: &Loaded, fabric: &mut Fabric) -> Option<Work> {
    lay_and_tell(loaded, fabric, |_| ())
}
/// The same. `tell` hears how far it is, in percent.
pub fn lay_and_tell(loaded: &Loaded, fabric: &mut Fabric, tell: fn(u32)) -> Option<Work> {
    fabric.lay(None);
    if loaded.physics == Physics::Ideal || !host::fs::is_file(&loaded.pcb) {
        return None;
    }
    let (pcb, circuit) = (loaded.pcb.clone(), Circuit::new(&loaded.spec, fabric, &loaded.sits_at));
    let progress = Work::new(tell);
    let ends = Ends(progress.clone());
    let work = move || {
        let text = host::fs::read(&pcb).ok()?;
        let layout = Layout::load(&pcb).ok()?;
        ends.0.add(5);
        let places = Places::new(&circuit, &layout);
        let plan = Plan::new(&circuit, &layout, &places);
        // everything that the result depends on: the board with its stackup, the parts with their figures, what feeds the supplies
        let held_at: Vec<u32> = circuit.holders.iter().map(|holder| holder.pin.0).collect();
        let input = serde_json::to_vec(&(&plan, held_at, &circuit.holders, &circuit.ground, &circuit.spec.parts)).ok()?;
        let kept = store::kept(store::key(&[&text, &input]), || circuit.work_out(&layout, &places, &plan, &ends.0));
        Some(circuit.finish(kept, places))
    };
    let later = if host::IN_BROWSER {
        Later { work: Cell::new(None), done: OnceCell::from(work()) }
    } else {
        let thread = std::thread::Builder::new().name("copper".into()).spawn(work);
        Later { work: Cell::new(Some(thread.ok()?)), done: OnceCell::new() }
    };
    fabric.lay(Some(Box::new(later)));
    Some(progress)
}

/// What has to be known about the running board. It can go to another thread.
pub struct Circuit {
    pub(crate) spec: BoardSpec,
    pub(crate) sits_at: BTreeMap<String, Vec<String>>,
    /// The pins of each part in the order of its entry, with the signal each is part of: none for supplies, and for wires on which nothing is
    /// that BoardSim simulates, which are not worth working out.
    pub(crate) pins: Vec<Vec<(PinId, Option<NetId>)>>,
    pub(crate) ground: Option<String>,
    /// What each supply gets its voltage from, now that the board is on.
    pub(crate) holders: Vec<Holder>,
}

impl Circuit {
    /// `sits_at` names the connectors of each plug-in.
    pub fn new(spec: &BoardSpec, fabric: &Fabric, sits_at: &BTreeMap<String, Vec<String>>) -> Self {
        let pins = |part: usize| {
            fabric
                .pins(PartId(part as u32))
                .map(|(pin, _)| (pin, fabric.signal_of(pin).filter(|_| fabric.is_used(pin))))
                .collect()
        };
        let name = |net: NetId| fabric.net_name(net).to_owned();
        let holder = |feeder: Feeder| Holder { net: name(feeder.net), pin: feeder.pin, ohms: feeder.ohms, volts: feeder.volts };
        Self {
            spec: spec.clone(),
            sits_at: sits_at.clone(),
            pins: (0..spec.parts.len()).map(pins).collect(),
            ground: fabric.ground().map(name),
            holders: fabric.feeders().into_iter().map(holder).collect(),
        }
    }
    /// The part a pin belongs to.
    pub(crate) fn owner(&self, pin: PinId) -> Option<&PartSpec> {
        let index = self.pins.iter().position(|pins| pins.iter().any(|(own, _)| *own == pin))?;
        self.spec.parts.get(index)
    }
    /// Works everything out, without a look at what was kept.
    pub fn signals(&self, layout: &Layout) -> Signals {
        let places = Places::new(self, layout);
        let plan = Plan::new(self, layout, &places);
        self.finish(self.work_out(layout, &places, &plan, &Work::new(|_| ())), places)
    }
    fn work_out(&self, layout: &Layout, places: &Places, plan: &Plan, progress: &Work) -> store::Kept {
        let copper = physics::Copper::new(layout);
        let lines = Lines::new(&copper);
        progress.add(15);
        // tells that this much is done when it is
        let step = |percent: u32| progress.add(percent);
        host::thread::scope(|scope| {
            let rails = scope.spawn(|| {
                let rails = supply::rails(self, layout, places, &lines);
                step(25);
                rails
            });
            let emitter = scope.spawn(|| {
                let emitter = Emitter::new(self, layout, &lines, plan.nets());
                step(10);
                emitter
            });
            const WIRING: f64 = 40.0;
            let told = AtomicU32::new(0);
            let wiring = plan.build(&lines, &|share| {
                let now = (share.clamp(0.0, 1.0) * WIRING) as u32;
                step(now.saturating_sub(told.fetch_max(now, Ordering::AcqRel)));
            });
            step((WIRING as u32).saturating_sub(told.load(Ordering::Acquire)));
            store::Kept {
                wiring,
                rails: rails.join().unwrap_or_default(),
                emitter: emitter.join().unwrap_or_default(),
                bounces: supply::bounces(self, layout, places),
            }
        })
    }
    fn finish(&self, kept: store::Kept, places: Places) -> Signals {
        let mut rise = Vec::new();
        for (part, pins) in self.spec.parts.iter().zip(&self.pins) {
            let is_processor = self.spec.processors.contains(&part.reference);
            rise.extend(pins.iter().map(|_| figures::output_rise(part, is_processor)));
        }
        Signals {
            wiring: kept.wiring,
            places,
            rise,
            rails: kept.rails.into_iter().map(Arc::new).collect(),
            emitter: kept.emitter,
            bounces: kept.bounces,
        }
    }
}

/// Signals that are still being worked out.
struct Later {
    work: Cell<Option<JoinHandle<Option<Signals>>>>,
    /// `None` if it could not be done, which leaves the wires ideal.
    done: OnceCell<Option<Signals>>,
}

impl Later {
    fn signals(&self) -> Option<&Signals> {
        self.done.get_or_init(|| self.work.take().and_then(|work| work.join().ok().flatten())).as_ref()
    }
}

impl Copper for Later {
    fn answer(&self, source: &Source) -> Option<Reply> {
        self.signals()?.answer(source)
    }
    fn picks_up(&self, pin: PinId, air: Air) -> Option<f64> {
        self.signals()?.picks_up(pin, air)
    }
    fn bounces(&self) -> Vec<(PinId, f64)> {
        self.signals().map_or_else(Vec::new, Copper::bounces)
    }
    fn supplies(&self) -> Vec<Box<dyn Supply>> {
        self.signals().map_or_else(Vec::new, Copper::supplies)
    }
    fn radiates(&self, source: &Source, swing: f64, rate: Rate, hertz: &[f64]) -> Option<Vec<Field>> {
        self.signals()?.radiates(source, swing, rate, hertz)
    }
}
