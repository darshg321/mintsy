//! The simulation thread: runs the board in slices, carries out requests between slices and publishes what the
//! page shows.
use crate::capture::Capture;
use crate::knobs::{Knobs, Settings};
use crate::motion::{Motion, Mount, Steer};
use crate::sim::{Builder, Built};
use crate::video::Attitude;
use board::{BoardSpec, Ns};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// Simulated time between looks at the outside world. Short enough for a responsive USB port.
const SLICE: Ns = 5_000_000;
/// How long supplies stay off in a power cycle: long enough for every rail and chip to notice.
const POWER_OFF: Ns = 100_000_000;
const PUBLISH_EVERY: Duration = Duration::from_millis(33);
/// Wait for requests while nothing runs.
const IDLE: Duration = Duration::from_millis(250);
/// When the simulation falls further behind the clock than this, the lost time is given up.
const MAX_LAG: Duration = Duration::from_millis(100);

/// What a user can do from the page.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Action {
    Set {
        part: String,
        key: String,
        value: Value,
    },
    Steer(Steer),
    Run {
        on: bool,
    },
    Speed {
        max: bool,
    },
    PowerCycle,
    /// Builds the board again from the start with these faults. Flash contents are lost.
    Restart {
        faults: Vec<String>,
    },
}

/// What an action comes back with.
type Answer = Result<(), String>;

pub enum Request {
    Act(Action, Sender<Answer>),
    Capture { nets: Vec<String>, length: Ns, reply: crate::capture::Reply },
    UsbOpen { client: u64, output: Sender<Vec<u8>> },
    UsbData { client: u64, data: Vec<u8> },
    UsbClose { client: u64 },
}

/// One published moment.
#[derive(Debug, Clone, Default)]
pub struct State {
    /// Counts up with every publication.
    pub sequence: u64,
    /// Counts up when the board was rebuilt, so the page knows its netlist is old.
    pub generation: u64,
    pub now: Ns,
    pub running: bool,
    pub max_speed: bool,
    /// Simulated time per real time.
    pub ratio: f64,
    /// Why the simulation stopped: a CPU lockup, or a board that cannot be built.
    pub error: Option<String>,
    /// From `Built`.
    pub notice: Option<String>,
    pub spec: Arc<BoardSpec>,
    /// As in `Built`.
    pub merged_nets: Arc<BTreeMap<String, String>>,
    pub describe: Value,
    pub status: Value,
    pub attitude: Attitude,
    pub usb_ready: bool,
    pub usb_client: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<Arc<State>>,
    changed: Condvar,
}

/// Talks to the simulation thread. Clone freely.
#[derive(Clone)]
pub struct Handle {
    requests: Sender<Request>,
    shared: Arc<Shared>,
}

/// A thread that panicked while holding the lock leaves a complete value behind: it is replaced in one step.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Handle {
    pub fn state(&self) -> Arc<State> {
        lock(&self.shared.state).clone()
    }
    /// Waits for a state newer than `sequence`, or returns `None` after `timeout`.
    pub fn next_state(&self, sequence: u64, timeout: Duration) -> Option<Arc<State>> {
        let guard = lock(&self.shared.state);
        let waited = self.shared.changed.wait_timeout_while(guard, timeout, |s| s.sequence <= sequence);
        let (guard, result) = waited.unwrap_or_else(PoisonError::into_inner);
        (!result.timed_out()).then(|| guard.clone())
    }
    pub fn send(&self, request: Request) -> Result<(), String> {
        self.requests.send(request).map_err(|_| "the simulation has stopped".to_owned())
    }
    pub fn act(&self, action: Action) -> Result<(), String> {
        let (reply, answer) = mpsc::channel();
        self.send(Request::Act(action, reply))?;
        answer.recv().map_err(|_| "the simulation has stopped".to_owned())?
    }
    pub fn capture(&self, nets: Vec<String>, length: Ns) -> Result<Value, String> {
        let (reply, answer) = mpsc::channel();
        self.send(Request::Capture { nets, length, reply })?;
        answer.recv().map_err(|_| "the recording was dropped".to_owned())?
    }
}

pub struct Options {
    pub faults: Vec<String>,
    pub max_speed: bool,
    /// How the motion chip sits on the board.
    pub mount: Mount,
}

/// Starts the simulation thread. It ends when every `Handle` is gone.
pub fn spawn(builder: Builder, options: Options) -> Result<Handle, String> {
    let (requests, inbox) = mpsc::channel();
    let shared = Arc::new(Shared::default());
    let runner_shared = shared.clone();
    std::thread::Builder::new()
        .name("simulation".into())
        .spawn(move || Runner::new(builder, options, inbox, runner_shared).run())
        .map_err(|e| format!("cannot start the simulation thread: {e}"))?;
    Ok(Handle { requests, shared })
}

struct Runner {
    builder: Builder,
    inbox: Receiver<Request>,
    /// Results of the actions carried out since the last publish.
    answers: Vec<(Sender<Answer>, Answer)>,
    shared: Arc<Shared>,
    built: Option<Built>,
    spec: Arc<BoardSpec>,
    merged_nets: Arc<BTreeMap<String, String>>,
    knobs: Knobs,
    motion: Motion,
    mount: Mount,
    /// What the user changed, applied again after a restart.
    settings: Settings,
    faults: Vec<String>,
    capture: Option<Capture>,
    usb: Option<(u64, Sender<Vec<u8>>)>,
    /// Supplies come back at this time.
    power_back: Option<Ns>,
    running: bool,
    max_speed: bool,
    error: Option<String>,
    generation: u64,
    clock: Pace,
    last_publish: Instant,
}

impl Runner {
    fn new(builder: Builder, options: Options, inbox: Receiver<Request>, shared: Arc<Shared>) -> Self {
        Self {
            builder,
            inbox,
            shared,
            built: None,
            spec: Arc::default(),
            merged_nets: Arc::default(),
            knobs: Knobs::default(),
            motion: Motion::default(),
            mount: options.mount,
            settings: Settings::new(),
            answers: Vec::new(),
            faults: options.faults,
            capture: None,
            usb: None,
            power_back: None,
            running: true,
            max_speed: options.max_speed,
            error: None,
            generation: 0,
            clock: Pace::new(0),
            last_publish: Instant::now(),
        }
    }

    fn run(mut self) {
        self.build();
        self.publish();
        loop {
            let active = self.running && self.error.is_none() && self.built.is_some();
            let wait = match (active, self.max_speed) {
                (false, _) => IDLE,
                (true, true) => Duration::ZERO,
                (true, false) => self.clock.time_until_due(self.now()),
            };
            let first = if wait.is_zero() {
                self.inbox.try_recv().map_err(|e| e == TryRecvError::Disconnected)
            } else {
                self.inbox.recv_timeout(wait).map_err(|e| e == RecvTimeoutError::Disconnected)
            };
            match first {
                Ok(request) => {
                    self.handle(request);
                    while let Ok(request) = self.inbox.try_recv() {
                        self.handle(request);
                    }
                    self.publish();
                    // Answer only now, so that whoever asked sees the result in the state they read next.
                    for (reply, result) in self.answers.drain(..) {
                        let _ = reply.send(result); // nobody waits when the page was closed
                    }
                    continue;
                }
                Err(true) => return,
                Err(false) => {}
            }
            if active {
                self.slice();
                if self.last_publish.elapsed() >= PUBLISH_EVERY || self.error.is_some() {
                    self.publish();
                }
            }
        }
    }

    fn now(&self) -> Ns {
        self.built.as_ref().map_or(0, |b| b.sim.now())
    }

    fn build(&mut self) {
        self.built = None; // two boards at once would need twice the memory
        self.generation += 1;
        self.power_back = None;
        if let Some(capture) = self.capture.take() {
            capture.cancel("the board was restarted");
        }
        match (self.builder)(&self.faults) {
            Ok(mut built) => {
                self.error = None;
                self.spec = Arc::new(built.spec.clone());
                self.merged_nets = Arc::new(built.merged_nets.clone());
                self.knobs = Knobs::find(&built.spec);
                for ((part, key), value) in &self.settings {
                    // A fault may have removed the part; the setting waits for it to come back.
                    let _ = built.sim.set(part, key, value);
                }
                self.built = Some(built);
            }
            Err(error) => self.error = Some(error),
        }
        self.clock = Pace::new(self.now());
    }

    fn slice(&mut self) {
        let Some(built) = self.built.as_mut() else { return };
        let sim = built.sim.as_mut();
        let felt = self.motion.advance(SLICE);
        self.knobs.feel(sim, felt, self.mount);
        if self.power_back.is_some_and(|at| sim.now() >= at) {
            self.power_back = None;
            self.error = self.knobs.power(sim, true, &self.settings).err();
        }
        if let Err(error) = sim.run_for(SLICE) {
            self.error = Some(error);
        }
        let output = sim.usb_take();
        if !output.is_empty()
            && let Some((_, client)) = &self.usb
            && client.send(output).is_err()
        {
            self.usb = None;
        }
        if self.capture.as_mut().is_some_and(|c| c.collect(sim)) {
            self.capture = None;
        }
        let now = sim.now();
        self.clock.ran(now);
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Act(action, reply) => {
                let result = self.act(action);
                self.answers.push((reply, result));
            }
            Request::Capture { nets, length, reply } => {
                let Some(built) = self.built.as_mut().filter(|_| self.error.is_none()) else {
                    let _ = reply.send(Err("the board is not running".into()));
                    return;
                };
                if let Some(old) = self.capture.take() {
                    old.cancel("another recording was started");
                }
                if !self.running {
                    let _ = reply.send(Err("the simulation is paused".into()));
                    return;
                }
                self.capture = Capture::start(built.sim.as_mut(), &built.spec, &nets, length, reply);
            }
            // The newest client wins: a browser that lost its network would otherwise block the port.
            Request::UsbOpen { client, output } => self.usb = Some((client, output)),
            Request::UsbData { client, data } => {
                if self.usb.as_ref().is_some_and(|(current, _)| *current == client)
                    && let Some(built) = self.built.as_mut()
                {
                    built.sim.usb_send(&data);
                }
            }
            Request::UsbClose { client } => {
                self.usb.take_if(|(current, _)| *current == client);
            }
        }
    }

    fn act(&mut self, action: Action) -> Result<(), String> {
        match action {
            Action::Set { part, key, value } => {
                let built = self.built.as_mut().ok_or("the board is not running")?;
                built.sim.set(&part, &key, &value)?;
                self.settings.insert((part, key), value);
            }
            Action::Steer(steer) => self.motion.steer(steer),
            Action::Run { on } => {
                self.running = on;
                self.clock = Pace::new(self.now());
                if let Some(capture) = self.capture.take_if(|_| !on) {
                    capture.cancel("the simulation was paused");
                }
            }
            Action::Speed { max } => {
                self.max_speed = max;
                self.clock = Pace::new(self.now());
            }
            Action::PowerCycle => {
                let built = self.built.as_mut().ok_or("the board is not running")?;
                self.knobs.power(built.sim.as_mut(), false, &self.settings)?;
                self.power_back = Some(built.sim.now() + POWER_OFF);
                self.error = None; // a locked-up CPU gets its reset
            }
            Action::Restart { faults } => {
                self.faults = faults;
                self.build();
                if let Some(error) = &self.error {
                    return Err(error.clone());
                }
            }
        }
        Ok(())
    }

    fn publish(&mut self) {
        self.last_publish = Instant::now();
        let mut state = State {
            generation: self.generation,
            running: self.running && self.error.is_none(),
            max_speed: self.max_speed,
            ratio: self.clock.ratio,
            error: self.error.clone(),
            notice: self.built.as_ref().and_then(|b| b.notice.clone()),
            spec: self.spec.clone(),
            merged_nets: self.merged_nets.clone(),
            attitude: self.motion.attitude(),
            usb_client: self.usb.is_some(),
            ..State::default()
        };
        if let Some(built) = self.built.as_mut() {
            state.now = built.sim.now();
            state.describe = built.sim.describe();
            state.status = built.sim.status();
            state.usb_ready = built.sim.usb_ready();
        }
        let mut current = lock(&self.shared.state);
        state.sequence = current.sequence + 1;
        *current = Arc::new(state);
        drop(current);
        self.shared.changed.notify_all();
    }
}

/// Keeps the simulation from running ahead of the wall clock, and measures how fast it is.
struct Pace {
    start: Instant,
    start_ns: Ns,
    window: Instant,
    window_ns: Ns,
    ratio: f64,
}

impl Pace {
    fn new(now: Ns) -> Self {
        let start = Instant::now();
        Self { start, start_ns: now, window: start, window_ns: now, ratio: 0.0 }
    }
    fn time_until_due(&mut self, now: Ns) -> Duration {
        let simulated = Duration::from_nanos(now.saturating_sub(self.start_ns));
        let real = self.start.elapsed();
        if real > simulated + MAX_LAG {
            self.start = Instant::now();
            self.start_ns = now;
        }
        simulated.saturating_sub(real)
    }
    fn ran(&mut self, now: Ns) {
        let real = self.window.elapsed();
        if real >= Duration::from_millis(500) {
            self.ratio = now.saturating_sub(self.window_ns) as f64 / real.as_nanos() as f64;
            self.window = Instant::now();
            self.window_ns = now;
        }
    }
}
