//! A board with a thread of its own: time passes there, and commands are carried out between two stretches of it.
use crate::commands::{Answer, Command, Does, Wait, find};
use crate::config::Usual;
use crate::serial::Terminal;
use crate::{Args, World, mounted};
use board::{BoardSpec, Ns, Screen};
use host::time::{Duration, Instant};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

/// The page shows ten states a second. Putting one together takes about a millisecond.
const PUBLISH_EVERY: Duration = Duration::from_millis(100);
/// Wait for orders while nothing runs.
const IDLE: Duration = Duration::from_millis(250);
/// The same while this computer has the USB devices of the board.
const IDLE_WITH_CABLES: Duration = Duration::from_millis(20);
/// When the simulation falls further behind its speed than this, the lost time is given up.
const MOST_LAG: Duration = Duration::from_millis(100);
const GONE: &str = "this session has ended";

thread_local! {
    /// Boards that have no thread of their own, because there are none: in a browser. `turn` lets time pass for them.
    static HERE: RefCell<Vec<(Runner, Receiver<Order>)>> = const { RefCell::new(Vec::new()) };
}

/// Lets the boards of this thread run for about this long, and carries out what they were asked. Returns how soon they want
/// that again, or `None` when there are none.
pub fn turn(time: Duration) -> Option<Duration> {
    // taken out meanwhile: a command may end another board
    let mut boards = HERE.take();
    let share = time / boards.len().max(1) as u32;
    let mut next: Option<Duration> = None;
    boards.retain_mut(|(runner, inbox)| {
        let wants = runner.turn(inbox, Instant::now() + share);
        next = next.into_iter().chain(wants).min();
        wants.is_some()
    });
    HERE.with_borrow_mut(|here| here.splice(0..0, boards).for_each(drop));
    next
}

type Reply = Sender<Result<Value, String>>;

enum Order {
    Do(&'static Command, Args, Reply),
    /// A program on the network takes a serial port, uses it, and leaves it.
    Attach {
        client: u64,
        port: usize,
        output: Sender<Vec<u8>>,
    },
    Data {
        client: u64,
        data: Vec<u8>,
    },
    Detach {
        client: u64,
    },
    /// The settings of the program have changed.
    Suppose(Usual),
    End,
}

/// The board at one moment, for whoever follows it.
#[derive(Debug, Clone, Default)]
pub struct Live {
    /// Counts up with every publication.
    pub sequence: u64,
    /// Counts up when the board was built again: its nets and parts may be others.
    pub generation: u64,
    pub now: Ns,
    pub running: bool,
    /// Simulated per real time that is aimed at; `None` is as fast as possible.
    pub speed: Option<f64>,
    /// What it is.
    pub ratio: f64,
    pub trouble: Option<String>,
    pub spec: Arc<BoardSpec>,
    pub drawn: Arc<Drawn>,
    /// As `Fabric::describe`, with all findings.
    pub describe: Value,
    /// By processor.
    pub status: Value,
    pub terminals: Vec<Terminal>,
    /// Which USB devices are not in this computer, and why, if somebody may expect them there.
    pub kept_out: Option<String>,
    /// Pictures of displays and monitors, by reference.
    pub screens: BTreeMap<String, Arc<Screen>>,
    pub ended: bool,
    /// The copper of its layout is part of the circuit.
    pub laid: bool,
    /// Its USB devices are in this computer, where every program finds them.
    pub in_computer: bool,
    /// Why its project cannot be saved.
    pub unsaved: Option<String>,
}

/// The board as a thing: its file, for a drawing of it.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Drawn {
    /// As `kicad::Loaded::merged_nets`.
    pub merged_nets: BTreeMap<String, String>,
    pub pcb: PathBuf,
    /// As `kicad::Loaded::inner`.
    pub inner: Vec<kicad::Placed>,
    pub schematic: PathBuf,
    /// The design variant of the schematic, if not the design as drawn.
    pub variant: Option<String>,
}
impl Drawn {
    /// The board file as a drawing, with the parts of modules, of which it knows nothing.
    pub fn drawing(&self) -> Result<kicad::Drawing, String> {
        let mut drawing = kicad::draw(&self.pcb).map_err(|error| format!("{error:#}"))?;
        drawing.add_inner(&self.inner);
        Ok(drawing)
    }
}

/// A board as it is now, for whoever looks at it: one of this program, or one that another program tells about (`wire::follow`).
#[derive(Default)]
pub struct Watch {
    live: Mutex<Arc<Live>>,
    changed: Condvar,
}
impl Watch {
    pub fn live(&self) -> Arc<Live> {
        lock(&self.live).clone()
    }
    /// Waits for something newer than `sequence`, or returns `None` after `timeout`.
    pub fn next(&self, sequence: u64, timeout: Duration) -> Option<Arc<Live>> {
        let guard = lock(&self.live);
        let waited = self.changed.wait_timeout_while(guard, timeout, |live| live.sequence <= sequence);
        let (guard, result) = waited.unwrap_or_else(PoisonError::into_inner);
        (!result.timed_out()).then(|| guard.clone())
    }
    pub(crate) fn publish(&self, live: Arc<Live>) {
        *lock(&self.live) = live;
        self.changed.notify_all();
    }
}

/// A thread that panicked while holding the lock leaves a complete value behind: it is replaced in one step.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Talks to a board on its thread. Clone freely; the board is switched off when the last one is gone.
#[derive(Clone)]
pub struct Session {
    orders: Sender<Order>,
    shared: Arc<Watch>,
    /// Its board is on this thread and needs `turn`.
    here: bool,
}

impl Session {
    /// Starts with a board that is built on its own thread, because it cannot move. `running`: time passes from the start.
    pub fn start(build: impl FnOnce() -> Result<World, String> + Send + 'static, running: bool) -> Result<Self, String> {
        if host::IN_BROWSER {
            return Self::start_here(build, running);
        }
        let (orders, inbox) = mpsc::channel();
        let shared = Arc::new(Watch::default());
        let (ready, built) = mpsc::channel();
        let own = shared.clone();
        let thread = std::thread::Builder::new().name("board".into());
        let spawned = thread.spawn(move || match build() {
            Ok(world) => {
                let mut runner = Runner::new(world, running, own);
                runner.publish();
                let _ = ready.send(Ok(()));
                runner.run(&inbox);
            }
            Err(error) => _ = ready.send(Err(error)),
        });
        spawned.map_err(|error| format!("cannot start a thread for the board: {error}"))?;
        built.recv().map_err(|_| "the board could not be built".to_owned())??;
        Ok(Self { orders, shared, here: false })
    }
    /// The same without a thread for the board.
    fn start_here(build: impl FnOnce() -> Result<World, String>, running: bool) -> Result<Self, String> {
        let (orders, inbox) = mpsc::channel();
        let shared = Arc::new(Watch::default());
        let mut runner = Runner::new(build()?, running, shared.clone());
        runner.publish();
        HERE.with_borrow_mut(|boards| boards.push((runner, inbox)));
        Ok(Self { orders, shared, here: true })
    }

    /// Carries out a command and waits for its result.
    pub fn call(&self, command: &'static Command, args: Args) -> Result<Value, String> {
        let answer = self.ask(command, args)?;
        if !self.here {
            return answer.recv().map_err(|_| GONE.to_owned())?;
        }
        loop {
            match answer.try_recv() {
                Err(TryRecvError::Empty) => _ = turn(Duration::ZERO),
                Err(TryRecvError::Disconnected) => return Err(GONE.into()),
                Ok(result) => return result,
            }
        }
    }
    /// Has a command carried out. The result comes when it is there.
    pub fn ask(&self, command: &'static Command, args: Args) -> Result<Receiver<Result<Value, String>>, String> {
        let (reply, answer) = mpsc::channel();
        self.orders.send(Order::Do(command, args, reply)).map_err(|_| GONE.to_owned())?;
        Ok(answer)
    }
    /// What counts for this board as far as nobody has chosen something else for it.
    pub fn suppose(&self, usual: Usual) {
        let _ = self.orders.send(Order::Suppose(usual));
    }
    pub fn end(&self) {
        let _ = self.orders.send(Order::End);
    }

    /// Waits until it has ended and everything is on the disk, but not longer than this.
    pub fn wait_for_the_end(&self, most: Duration) {
        if self.here {
            while !self.live().ended && turn(Duration::ZERO).is_some() {}
            return;
        }
        let guard = lock(&self.shared.live);
        drop(self.shared.changed.wait_timeout_while(guard, most, |live| !live.ended));
    }
    pub fn live(&self) -> Arc<Live> {
        self.shared.live()
    }
    /// For whoever only looks.
    pub fn watch(&self) -> Arc<Watch> {
        self.shared.clone()
    }

    pub fn attach(&self, client: u64, port: usize, output: Sender<Vec<u8>>) -> Result<(), String> {
        self.orders.send(Order::Attach { client, port, output }).map_err(|_| GONE.to_owned())
    }
    pub fn data(&self, client: u64, data: Vec<u8>) -> Result<(), String> {
        self.orders.send(Order::Data { client, data }).map_err(|_| GONE.to_owned())
    }
    pub fn detach(&self, client: u64) {
        let _ = self.orders.send(Order::Detach { client });
    }
}

/// Carries out a command on a board of this program.
pub fn on_board(session: &Session, name: &str, given: Map<String, Value>) -> Result<Value, String> {
    let command = find(name).ok_or_else(|| format!("no command {name}"))?;
    let args = Args::new(command.name, command.args, given)?;
    match command.does {
        Does::Board(_) | Does::Either(..) => session.call(command, args),
        Does::Alone(action) => action(&args),
        Does::Desk if command.name == "stop" => {
            session.end();
            Ok(json!({ "stopped": true }))
        }
        Does::Desk => Err(format!("{name} is not for one board")),
    }
}

struct Runner {
    world: World,
    shared: Arc<Watch>,
    running: bool,
    pace: Pace,
    waiting: Vec<(Wait, Reply)>,
    /// Results since the last publication.
    answers: Vec<(Reply, Result<Value, String>)>,
    spec: Arc<BoardSpec>,
    drawn: Arc<Drawn>,
    screens: BTreeMap<String, Arc<Screen>>,
    generation: u64,
    last_publish: Instant,
    /// Somebody wants it to end.
    ending: bool,
    /// It has ended, and everything is on the disk.
    ended: bool,
}

/// Does work in a thread of its own; its result goes straight to who has asked.
fn aside(work: impl FnOnce() -> Result<Value, String> + Send + 'static, reply: Reply) {
    // a browser has no other thread for it, so the board stands still meanwhile
    if host::IN_BROWSER {
        let _ = reply.send(work());
        return;
    }
    let started = std::thread::Builder::new().name("aside".into()).spawn(move || {
        let _ = reply.send(work());
    });
    // without a thread the reply is dropped, and who waits for it hears that
    drop(started);
}

impl Runner {
    fn new(world: World, running: bool, shared: Arc<Watch>) -> Self {
        Self {
            world,
            shared,
            running,
            pace: Pace::new(0),
            waiting: Vec::new(),
            answers: Vec::new(),
            spec: Arc::default(),
            drawn: Arc::default(),
            screens: BTreeMap::new(),
            generation: 0,
            last_publish: Instant::now(),
            ending: false,
            ended: false,
        }
    }

    fn run(&mut self, inbox: &Receiver<Order>) {
        while !self.ending {
            let wait = self.wait();
            let first = if wait.is_zero() {
                inbox.try_recv().map_err(|error| error == TryRecvError::Disconnected)
            } else {
                inbox.recv_timeout(wait).map_err(|error| error == RecvTimeoutError::Disconnected)
            };
            match first {
                Ok(order) => self.take_all(order, inbox),
                Err(true) => break,
                Err(false) => self.go_on(),
            }
        }
        self.finish();
    }
    /// The same for a board without a thread, until this moment. Returns when it wants to go on, `None` when it has ended.
    fn turn(&mut self, inbox: &Receiver<Order>, until: Instant) -> Option<Duration> {
        loop {
            match inbox.try_recv() {
                Ok(order) => self.take_all(order, inbox),
                Err(TryRecvError::Disconnected) => self.ending = true,
                Err(TryRecvError::Empty) => {}
            }
            if self.ending {
                self.finish();
                return None;
            }
            let wait = self.wait();
            if !wait.is_zero() {
                return Some(wait);
            }
            self.go_on();
            if Instant::now() >= until {
                return Some(Duration::ZERO);
            }
        }
    }

    /// Somebody who waits for simulated time gets it as fast as possible, unless the board runs anyway.
    fn is_in_a_hurry(&self) -> bool {
        !self.running && !self.waiting.is_empty()
    }
    /// How long nothing is to be done unless an order comes.
    fn wait(&mut self) -> Duration {
        let hurry = self.is_in_a_hurry();
        // a program that has the board plugged in sets the pace itself
        let has_program = self.world.has_program();
        match (self.running || hurry, self.world.speed) {
            (false, _) if self.world.cables.is_some() => IDLE_WITH_CABLES,
            (false, _) => IDLE,
            (true, Some(speed)) if !hurry && !has_program => self.pace.until_due(self.world.now(), speed),
            (true, _) => Duration::ZERO,
        }
    }
    /// Carries out this order and all that have come after it.
    fn take_all(&mut self, order: Order, inbox: &Receiver<Order>) {
        self.take(order);
        while let Ok(order) = inbox.try_recv() {
            self.take(order);
        }
        self.world.keep(false);
        self.publish();
    }
    /// What there is to do without an order.
    fn go_on(&mut self) {
        if self.running || self.is_in_a_hurry() {
            self.pass_time();
            self.world.keep(false);
            if self.last_publish.elapsed() >= PUBLISH_EVERY || !self.answers.is_empty() {
                self.publish();
            }
        } else if self.world.cables.is_some() {
            self.world.attend();
            if self.last_publish.elapsed() >= IDLE {
                self.publish();
            }
        }
    }
    fn finish(&mut self) {
        // whoever sees that it has ended finds everything on the disk, and can open the project
        self.world.keep_now();
        self.world.keeper = None;
        self.ended = true;
        for (_, reply) in self.waiting.drain(..) {
            let _ = reply.send(Err(GONE.into()));
        }
        self.publish();
    }

    fn pass_time(&mut self) {
        let now = self.world.now();
        self.world.real_time = self.running && self.world.speed.is_some();
        let nearest = self.waiting.iter().map(|(wait, _)| wait.until.saturating_sub(now).max(1)).min();
        self.world.advance(nearest.unwrap_or(Ns::MAX));
        self.pace.ran(self.world.now());
        self.finish_waiting();
    }

    fn finish_waiting(&mut self) {
        let mut at = 0;
        while at < self.waiting.len() {
            let wait = &mut self.waiting[at].0;
            let early = wait.early.as_mut().is_some_and(|early| early(&mut self.world));
            if early || self.world.now() >= wait.until {
                let (wait, reply) = self.waiting.remove(at);
                match (wait.then)(&mut self.world) {
                    Ok(Answer::Now(value)) => self.answers.push((reply, Ok(value))),
                    Ok(Answer::Later(more)) => self.waiting.push((more, reply)),
                    Ok(Answer::Aside(work)) => aside(work, reply),
                    Err(error) => self.answers.push((reply, Err(error))),
                }
            } else {
                at += 1;
            }
        }
    }

    fn take(&mut self, order: Order) {
        match order {
            Order::Do(command, args, reply) => {
                if let Some(result) = self.own(command.name, &args) {
                    self.answers.push((reply, result));
                    return;
                }
                let (Does::Board(action) | Does::Either(_, action)) = command.does else {
                    self.answers.push((reply, Err(format!("{} is not for a board", command.name))));
                    return;
                };
                let generation = self.world.generation;
                let answer = action(&mut self.world, &args);
                if self.world.generation != generation {
                    self.pace = Pace::new(self.world.now());
                    for (_, reply) in self.waiting.drain(..) {
                        let _ = reply.send(Err("the board was switched on again from the start meanwhile".into()));
                    }
                }
                match answer {
                    Ok(Answer::Now(value)) => self.answers.push((reply, Ok(value))),
                    Ok(Answer::Later(wait)) => self.waiting.push((wait, reply)),
                    Ok(Answer::Aside(work)) => aside(work, reply),
                    Err(error) => self.answers.push((reply, Err(error))),
                }
                self.finish_waiting();
            }
            Order::Attach { client, port, output } => self.world.terminals.attach(client, port, output),
            Order::Data { client, data } => {
                if let Some(port) = self.world.terminals.port_of(client) {
                    // a device that is not there hears nothing, as in reality
                    let _ = self.world.terminals.send(&mut self.world.computer, port, &data);
                }
            }
            Order::Detach { client } => self.world.terminals.detach(client),
            Order::Suppose(usual) => self.world.suppose(usual),
            Order::End => self.ending = true,
        }
    }

    /// The commands about time itself.
    fn own(&mut self, name: &str, args: &Args) -> Option<Result<Value, String>> {
        match name {
            "run" if args.number("seconds").is_none() => self.running = true,
            "pause" => self.running = false,
            "speed" => match args.value("to") {
                Some(Value::String(word)) if word == "max" => self.world.speed = None,
                Some(value) if value.as_f64().is_some_and(|speed| speed > 0.0 && speed.is_finite()) => {
                    self.world.speed = value.as_f64();
                }
                _ => return Some(Err("speed is \"max\", or how many simulated seconds pass per second, like 1 or 0.1".into())),
            },
            _ => return None,
        }
        self.world.speed_is_chosen |= name == "speed";
        self.pace = Pace::new(self.world.now());
        let speed = self.world.speed.map_or(json!("max"), |speed| json!(speed));
        Some(Ok(json!({ "running": self.running, "speed": speed, "time": seconds(self.world.now()) })))
    }

    fn publish(&mut self) {
        self.last_publish = Instant::now();
        let world = &mut self.world;
        if self.generation != world.generation {
            self.generation = world.generation;
            self.spec = Arc::new(world.loaded.spec.clone());
            let loaded = &world.loaded;
            self.drawn = Arc::new(Drawn {
                merged_nets: loaded.merged_nets.clone(),
                pcb: loaded.pcb.clone(),
                inner: loaded.inner.clone(),
                schematic: loaded.schematic.clone(),
                variant: loaded.variant.clone(),
            });
            self.screens.clear();
        }
        let mut describe = world.machine.board().describe();
        describe["findings"] = json!(world.findings());
        for part in &world.displays {
            let degrees = world.turned(part);
            let Some(screen) = world.machine.board().screen(part) else { continue };
            if self.screens.get(part).is_none_or(|old| old.version != mounted::version(screen, degrees)) {
                self.screens.insert(part.clone(), Arc::new(mounted::turn(screen, degrees)));
            }
            describe["parts"][part]["state"]["turned"] = json!(degrees);
        }
        let live = Live {
            sequence: self.shared.live().sequence + 1,
            generation: self.generation,
            now: world.now(),
            running: self.running,
            speed: world.speed,
            ratio: self.pace.ratio,
            trouble: world.trouble.clone(),
            spec: self.spec.clone(),
            drawn: self.drawn.clone(),
            describe,
            status: world.status(),
            terminals: world.ports(),
            kept_out: world.not_in_this_computer(),
            screens: self.screens.clone(),
            ended: self.ended,
            laid: world.machine.board().is_laid(),
            in_computer: world.is_in_this_computer(),
            unsaved: world.keeper.as_ref().and_then(crate::keeper::Keeper::trouble),
        };
        self.shared.publish(Arc::new(live));
        // only now, so that whoever asked sees the result in what they look at next
        for (reply, result) in self.answers.drain(..) {
            let _ = reply.send(result);
        }
    }
}

/// Nanoseconds as seconds, without the noise of binary fractions.
pub fn seconds(ns: Ns) -> f64 {
    (ns / 1000) as f64 / 1e6
}

/// Keeps the simulation from running ahead of its speed, and measures how fast it is.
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
    fn until_due(&mut self, now: Ns, speed: f64) -> Duration {
        let due = Duration::from_nanos((now.saturating_sub(self.start_ns) as f64 / speed) as u64);
        let real = self.start.elapsed();
        if real > due + MOST_LAG {
            self.start = Instant::now();
            self.start_ns = now;
        }
        due.saturating_sub(real)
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
