//! A board that is switched on, with everything around it: the computer at its USB plugs, hands on its buttons, probes.
use crate::compared::{Deed, Running, Story};
use crate::config::Usual;
use crate::contents::Contents;
use crate::guest::Program;
use crate::keeper::{Keeper, Memories};
use crate::mounted;
use crate::plugged::Wish;
use crate::record::Probe;
use crate::serial::{Terminal, Terminals};
use board::{Fabric, Finding, Kind, Ns, PartSpec, PinId, Screen, Setting, SettingKind, Severity};
use host::time::{Duration, Instant};
use kicad::{Changes, Harness, Loaded, Source, State, load_with};
use machine::Machine;
use project::{Lock, Project};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use usb::Computer;
use usb::vhci::{Cables, Connection};

/// Which board, and what is different from its file.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub path: PathBuf,
    pub changes: Changes,
    /// The processors get no program.
    pub blank: bool,
    /// Somebody did not want to wait for the copper of the layout: it takes part as soon as it has been worked out once.
    pub skips_copper: bool,
}

/// Longest stretch between two looks at the outside world. Short enough for a responsive serial port.
const SLICE: Ns = 5_000_000;
const USB_SLICE: Ns = 1_000_000;
/// How often the computer looks after its devices while no program uses one of them.
const IDLE_LOOK: Ns = 1_000_000;
/// The USB devices are taken for unused by this computer when nothing has happened for this long.
const USB_REST: Ns = 20_000_000;
/// How often to look which serial ports they have become. It reads a dozen small files.
const FILES_EVERY: Duration = Duration::from_millis(200);
/// How long supplies stay off in a power cycle: long enough for every rail and chip to notice.
const POWER_OFF: Ns = 100_000_000;
/// Plugs that supply the board.
pub const SUPPLIES: [&str; 4] = ["Battery", "LiPo", "UsbHost", "Supply"];

pub struct World {
    pub plan: Plan,
    pub loaded: Loaded,
    pub machine: Machine,
    pub computer: Computer,
    /// USB cables to the computer this program runs on. While they are there `computer` leaves the devices alone.
    pub cables: Option<Cables>,
    /// Why there are none although somebody wanted them.
    pub unconnected: Option<String>,
    /// What the user has said about them for this board.
    pub(crate) wish: Wish,
    /// `exec` has the devices for its program, at least until this time.
    pub(crate) lent: Option<Ns>,
    /// Serial ports that the cables have become, with their parts, and when they were last looked for.
    pub(crate) files: Vec<(String, PathBuf)>,
    looked: Instant,
    /// The kernel or a chip had something to say at this time.
    last_use: Ns,
    pub terminals: Terminals,
    /// The last program that `exec` started here. While it runs it has the USB devices, and `computer` has none.
    pub program: Option<Program>,
    /// The board is not to run faster than the real one, even if a program only waits for it.
    pub real_time: bool,
    /// What the user changed on parts, to be done again after a restart.
    pub settings: BTreeMap<(String, String), Value>,
    /// Parts that show a picture.
    pub displays: Vec<String>,
    /// Displays whose pictures do not stand upright on the board, by degrees (`mounted`).
    lies: BTreeMap<String, u16>,
    /// Plugs that the user put in or pulled out.
    pub plugged: BTreeMap<String, bool>,
    /// What is due at a time: supplies come back.
    due: Vec<(Ns, String, String, Value)>,
    pub probes: BTreeMap<u64, Probe>,
    next_probe: u64,
    /// How each processor got its program at last, also when it has none now.
    pub ways: Vec<board::Program>,
    /// Processors whose program another program on this computer has written since, or erased, and when.
    pub written: BTreeMap<String, String>,
    pub(crate) contents: Contents,
    /// What a hand has done to buttons before the board was that far, in order.
    moves: Vec<(Ns, String, bool)>,
    /// What was done to it since it is on.
    pub(crate) story: Story,
    pub(crate) comparing: Option<Running>,
    /// Which button was down, from and to.
    presses: Vec<(String, Ns, Ns)>,
    /// Something that supplies the board was in at some time since it was switched on.
    had_supply: bool,
    /// Why no program runs any more.
    pub trouble: Option<String>,
    /// Counts up when the board was built again.
    pub generation: u64,
    /// Simulated per real time that is aimed at. `None` is as fast as possible.
    pub speed: Option<f64>,
    /// Somebody has chosen it for this board.
    pub speed_is_chosen: bool,
    pub(crate) usual: Usual,
    /// The project it is kept in. A board that was only loaded to look at it has none.
    pub keeper: Option<Keeper>,
}

/// The setting of buttons and switches whether they do.
const BOUNCE: &str = "bounce";
/// The setting of displays by how many degrees their picture is turned, clockwise.
const TURNED: Setting = Setting::number("turned", "Picture turned by", [0.0, 270.0], 90.0, "°");

impl World {
    pub fn new(plan: Plan) -> Result<Self, String> {
        Self::with(plan, true)
    }
    /// Without the programs that a tool on the computer loads through a USB chip.
    pub fn unloaded(plan: Plan) -> Result<Self, String> {
        Self::with(plan, false)
    }
    fn with(plan: Plan, loads: bool) -> Result<Self, String> {
        let state = Harness::load(&plan.path).map_err(|error| format!("{error:#}"))?.state;
        Self::start(plan, state, &Memories::default(), loads)
    }

    /// A board with its project, which nobody else has. `faults` come on top of those it had.
    pub fn open(project: Project, lock: Lock, faults: Vec<String>, blank: bool) -> Result<Self, String> {
        let mut keeper = Keeper::new(project, lock);
        let harness = keeper.project.harness()?;
        if let Err(why) = keeper.project.keep_source(&harness) {
            keeper.notes.push(format!("the drawings could not be copied into the project: {why}"));
        }
        let (mut state, broken) = keeper.project.state();
        keeper.notes.extend(broken);
        for fault in faults {
            if !state.faults.contains(&fault) {
                state.faults.push(fault);
            }
        }
        let plan = Plan { path: keeper.project.board_file(), changes: Changes::default(), blank, ..Plan::default() };
        keeper.refresh_parts();
        let mut world = Self::start(plan, state, &Memories(keeper.project.memories()), true)?;
        keeper.adopt(&Changes::default(), &world.ways)?;
        keeper.notes.extend(Keeper::outdated(&keeper.project.harness()?));
        keeper.keep_parts(&world.loaded);
        world.loaded.notes.append(&mut keeper.notes);
        world.keeper = Some(keeper);
        Ok(world)
    }

    /// One more board that lives through the same.
    pub(crate) fn replay(plan: Plan, state: State, memories: &Memories) -> Result<Self, String> {
        Self::start(plan, state, memories, true)
    }

    fn start(mut plan: Plan, state: State, memories: &Memories, loads: bool) -> Result<Self, String> {
        let began = state.clone();
        plan.changes.faults.splice(0..0, state.faults);
        let kept: Vec<String> = memories.0.keys().cloned().collect();
        let Built { loaded, ways, machine, computer, displays, lies } = build(&mut plan, memories, loads)?;
        let mut world = Self {
            plan,
            ways,
            loaded,
            machine,
            computer,
            cables: None,
            unconnected: None,
            wish: Wish::default(),
            lent: None,
            files: Vec::new(),
            looked: Instant::now(),
            last_use: 0,
            terminals: Terminals::default(),
            program: None,
            real_time: false,
            settings: BTreeMap::new(),
            displays,
            lies,
            plugged: state.plugged,
            written: state.written,
            contents: Contents::default(),
            due: Vec::new(),
            moves: Vec::new(),
            story: Story { began, deeds: Vec::new() },
            comparing: None,
            probes: BTreeMap::new(),
            next_probe: 0,
            presses: Vec::new(),
            had_supply: false,
            trouble: None,
            generation: 1,
            speed: state.speed.map_or(Some(1.0), |speed| (speed > 0.0).then_some(speed)),
            speed_is_chosen: state.speed.is_some(),
            usual: Usual::default(),
            keeper: None,
        };
        if kept.is_empty() {
            world.written.clear(); // the memories start from the files again
        }
        world.note_contents(&kept);
        for (part, own) in state.settings {
            for (key, value) in own {
                world.set(&part, &key, value).map_err(|error| format!("the board file sets {key} of {part}: {error}"))?;
            }
        }
        for (part, plugged) in world.plugged.clone() {
            world.plug(&part, plugged).map_err(|error| format!("the board file has {part} plugged in or not: {error}"))?;
        }
        world.story.deeds.clear(); // they are in the state
        Ok(world)
    }

    /// Switches the board on again from the start, with another plan. When that plan does not work, everything stays as it was.
    /// In a project the memories keep what they hold, but for those that get a program with the new plan.
    pub fn rebuild(&mut self, plan: Plan) -> Result<(), String> {
        self.keep_now();
        let filled: Vec<String> = plan
            .changes
            .programs
            .iter()
            .map(|program| program.into.clone().unwrap_or_else(|| program.processor.clone()))
            .collect();
        self.build_again(plan, &filled)
    }
    /// The settings of the program. They count as far as nobody has chosen something else for this board, and they are not
    /// written into its project.
    pub fn suppose(&mut self, usual: Usual) {
        let before = std::mem::replace(&mut self.usual, usual);
        if !self.speed_is_chosen {
            self.speed = usual.speed;
        }
        if usual.bounces != before.bounces {
            self.wear_usual();
        }
        if usual.connects != before.connects && self.wish == Wish::AsUsual {
            if usual.connects { self.join() } else { self.leave() }
        }
    }
    fn wear_usual(&mut self) {
        let board = self.machine.board();
        let parts: Vec<String> = self.loaded.spec.parts.iter().map(|part| part.reference.clone()).collect();
        for part in parts {
            let bounces = |setting: &board::Setting| setting.key == BOUNCE;
            if !self.settings.contains_key(&(part.clone(), BOUNCE.into())) && board.settings(&part).iter().any(bounces) {
                let _ = board.set(&part, BOUNCE, &json!(self.usual.bounces));
            }
        }
    }
    /// The board as it came from the factory, with its programs.
    pub fn renew(&mut self) -> Result<(), String> {
        self.keep_now();
        (self.settings, self.plugged) = (BTreeMap::new(), BTreeMap::new());
        let mut plan = self.plan.clone();
        plan.changes.faults.clear();
        let all: Vec<String> = self.loaded.spec.parts.iter().map(|part| part.reference.clone()).collect();
        self.build_again(plan, &all)
    }
    /// `filled`: parts whose memory starts anew.
    fn build_again(&mut self, mut plan: Plan, filled: &[String]) -> Result<(), String> {
        let given: Vec<String> = plan.changes.programs.iter().map(|program| program.processor.clone()).collect();
        let mut memories = Memories(self.keeper.as_ref().map_or_default(|keeper| keeper.project.memories()));
        memories.0.retain(|part, _| !filled.contains(part));
        if let Some(keeper) = &mut self.keeper {
            keeper.refresh_parts();
        }
        let Built { mut loaded, ways, machine, computer, displays, lies } = build(&mut plan, &memories, true)?;
        if let Some(keeper) = &mut self.keeper {
            for part in filled {
                keeper.forget(part)?;
            }
            keeper.adopt(&plan.changes, &[])?;
            // from now on they are in the board file
            (plan.changes.programs, plan.changes.plugs, plan.changes.parts) = (Vec::new(), BTreeMap::new(), BTreeMap::new());
            keeper.keep_parts(&loaded);
            loaded.notes.append(&mut keeper.notes);
        }
        self.end_program("the board was switched on again from the start");
        (self.plan, self.loaded, self.ways, self.machine, self.computer) = (plan, loaded, ways, machine, computer);
        (self.displays, self.lies) = (displays, lies);
        let kept: Vec<String> = memories.0.keys().cloned().collect();
        self.written.retain(|part, _| !kept.is_empty() && !filled.contains(part) && !given.contains(part));
        self.note_contents(&kept);
        self.last_use = 0;
        let had_ports = !std::mem::take(&mut self.files).is_empty();
        self.cables = None;
        self.join(); // the devices of the new board
        if had_ports && self.cables.is_none() {
            self.terminals = Terminals::default(); // the ports of this computer have gone with the old ones
        }
        self.due.clear();
        self.moves.clear();
        self.probes.clear();
        self.presses.clear();
        self.comparing = None;
        self.story = Story { began: self.state(), deeds: Vec::new() };
        self.terminals.restart();
        (self.trouble, self.had_supply) = (None, false);
        self.generation += 1;
        if !self.usual.bounces {
            self.wear_usual();
        }
        for ((part, key), value) in self.settings.clone() {
            // a fault may have removed the part; the setting waits for it to come back
            if self.machine.board().set(&part, &key, &value).is_ok() {
                self.note_finger(&part, &key, &value);
            }
        }
        for (part, plugged) in &self.plugged {
            let _ = self.machine.board().plug(part, *plugged);
        }
        Ok(())
    }

    pub fn now(&self) -> Ns {
        self.machine.now()
    }
    pub fn board(&mut self) -> &mut Fabric {
        self.machine.board()
    }

    /// How the processors are doing. One that starts with the contents of its memory still has the program that was put into it.
    pub fn status(&self) -> Value {
        let mut status = self.machine.status();
        for way in &self.ways {
            let name = way.file.file_name().unwrap_or_default().to_string_lossy();
            let name = name.strip_prefix(&format!("{}-", way.processor)).filter(|_| self.keeper.is_some()).unwrap_or(&name);
            if let Some(chip) = status.get_mut(&way.processor).filter(|chip| chip["firmware"].is_string()) {
                chip["firmware"] = name.into();
            }
        }
        for processor in self.written.keys() {
            if let (Some(chip), Some(how)) = (status.get_mut(processor), self.written_by_another(processor)) {
                chip["firmware"] = if self.has_program_in(processor) { how.into() } else { Value::Null };
            }
        }
        status
    }

    /// Lets all of this time pass, as fast as it goes.
    pub fn pass(&mut self, time: Ns) {
        let end = self.now() + time;
        while self.now() < end {
            self.advance(end - self.now());
        }
    }
    /// Lets this much time pass at most, and returns how much it was.
    pub fn advance(&mut self, most: Ns) -> Ns {
        let start = self.now();
        if self.lent.is_some_and(|until| start >= until) && !self.has_program() {
            self.join();
        }
        self.had_supply = self.had_supply || self.has_supply();
        // a program on this computer waits for each answer, so with cables the slices are shorter
        let mut end = start + most.min(if self.cables.is_some() || self.has_program() { USB_SLICE } else { SLICE });
        let due = self.due.iter().map(|(at, ..)| *at).chain(self.moves.iter().map(|(at, ..)| *at));
        end = due.map(|at| at.max(start + 1)).fold(end, Ns::min);
        end = self.probes.values().filter_map(|probe| probe.next_look(start)).fold(end, Ns::min);
        while self.now() < end {
            if let Some(program) = self.program.as_mut().filter(|program| program.is_running()) {
                let left = end - self.machine.now();
                if let Some(computer) = program.step(&mut self.machine, left, self.real_time) {
                    self.computer = computer;
                }
                continue;
            }
            let is_used = |port: &usb::Port| port.open && port.device.is_some();
            let is_used = self.computer.ports().iter().any(is_used);
            let is_busy = is_used || self.cables.is_some() && self.now() < self.last_use + USB_REST;
            let step = if is_busy { usb::FRAME } else { IDLE_LOOK };
            // a processor that locked up does not stop the rest of the board
            self.trouble = self.machine.run_for(step.min(end - self.now())).err();
            self.computer.poll(&mut self.machine);
            if self.attend_cables() {
                self.last_use = self.now();
            }
        }
        let now = self.now();
        let (due, later) = std::mem::take(&mut self.due).into_iter().partition(|(at, ..)| *at <= now);
        self.due = later;
        for (_, part, key, value) in due {
            let _ = self.do_set(&part, &key, &value);
        }
        while self.moves.first().is_some_and(|(at, ..)| *at <= now) {
            let (_, part, down) = self.moves.remove(0);
            let _ = self.push(&part, down);
        }
        self.look_at_programs();
        self.collect();
        if !self.probes.is_empty() {
            let events = self.machine.board().take_trace();
            for probe in self.probes.values_mut() {
                probe.look(&events, self.machine.board(), now);
            }
        }
        now - start
    }

    /// While no time passes the devices still have to answer this computer: whoever opens or closes a port of a paused board
    /// would otherwise wait in the kernel, where nothing can end it.
    pub fn attend(&mut self) {
        if self.cables.is_some() {
            self.attend_cables();
            self.collect();
        }
    }

    /// Fetches what the serial ports got.
    pub fn collect(&mut self) {
        if let Some(cables) = &self.cables
            && self.looked.elapsed() >= FILES_EVERY
        {
            self.looked = Instant::now();
            let ports = |c: Connection| {
                let is_port = |path: &PathBuf| path.to_str().is_some_and(|path| path.starts_with("/dev/tty"));
                c.files.into_iter().filter(is_port).map(move |path| (c.reference.clone(), path))
            };
            self.files = cables.connections().into_iter().filter(|c| c.plugged).flat_map(ports).collect();
        }
        self.terminals.collect(&mut self.computer, &self.files);
    }

    /// Closes or opens a push button.
    pub fn push(&mut self, part: &str, down: bool) -> Result<(), String> {
        self.do_set(part, "closed", &json!(down))
    }
    /// Remembers when a finger is on a button. What stays closed by itself is a switch.
    fn note_finger(&mut self, part: &str, key: &str, value: &Value) {
        if key != "closed" || self.machine.board().state(part)["latching"] == true {
            return;
        }
        let now = self.now();
        let on_it = self.presses.iter_mut().find(|(button, _, end)| button == part && *end == Ns::MAX);
        match (on_it, *value == true) {
            (None, true) => self.presses.push((part.to_owned(), now, Ns::MAX)),
            (Some((.., end)), false) => *end = now,
            _ => {}
        }
    }

    /// The same for a hand that may be quicker than the board: a click can be over before any time has passed there. It is down for `least`, or was up
    /// for so long before.
    pub fn touch(&mut self, part: &str, down: bool, least: Ns) -> Result<(), String> {
        let to_come = self.moves.iter().rfind(|(_, button, _)| button == part).map(|(at, ..)| *at);
        let was = || {
            self.presses.iter().rfind(|(button, ..)| button == part).map(|(_, from, to)| if *to == Ns::MAX { *from } else { *to })
        };
        let now = self.now();
        let at = to_come.or_else(was).map_or(now, |last| now.max(last + least));
        if at > now {
            self.moves.push((at, part.to_owned(), down));
            self.moves.sort_by_key(|(at, ..)| *at); // stable
        } else {
            self.push(part, down)?;
        }
        // so that it is still held after a restart
        self.settings.insert((part.to_owned(), "closed".to_owned()), json!(down));
        Ok(())
    }

    /// Changes something about a part, and remembers it.
    pub fn set(&mut self, part: &str, key: &str, value: Value) -> Result<(), String> {
        if let ("connected", Some(plugged), true) = (key, value.as_bool(), self.is_plug(part)) {
            return self.plug(part, plugged);
        }
        if key == TURNED.key && self.is_display(part) {
            let degrees = value.as_f64().filter(|degrees| degrees % 90.0 == 0.0).map(|degrees| degrees.rem_euclid(360.0) as u16);
            let degrees = degrees.ok_or("a picture is turned by 0, 90, 180 or 270 degrees, clockwise")?;
            self.settings.insert((part.to_owned(), key.to_owned()), json!(degrees));
            return Ok(());
        }
        // a text that was typed is something that happened, not a state
        let known = self.machine.board().settings(part);
        let happens = known.iter().any(|setting| setting.key == key && matches!(setting.kind, SettingKind::Text));
        self.do_set(part, key, &value)?;
        if !happens {
            self.settings.insert((part.to_owned(), key.to_owned()), value);
        }
        Ok(())
    }
    /// The same later, and only this once.
    pub fn set_at(&mut self, at: Ns, part: &str, key: &str, value: Value) {
        self.due.push((at, part.to_owned(), key.to_owned(), value));
    }

    pub fn is_plug(&self, part: &str) -> bool {
        self.loaded.spec.parts.iter().any(|known| known.external && known.reference == part)
    }
    /// Puts a plug in or pulls it out, and remembers it.
    pub fn plug(&mut self, part: &str, into: bool) -> Result<(), String> {
        self.do_plug(part, into)?;
        self.plugged.insert(part.to_owned(), into);
        Ok(())
    }
    /// What a part says about itself.
    pub fn state_of(&mut self, part: &str) -> Value {
        let mut state = self.machine.board().state(part);
        if state.is_object() && self.is_display(part) {
            state[TURNED.key] = json!(self.turned(part));
        }
        state
    }
    /// What can be changed about a part.
    pub fn settings_of(&mut self, part: &str) -> Vec<Setting> {
        let mut all = self.machine.board().settings(part);
        all.extend(self.is_display(part).then_some(TURNED));
        all
    }
    fn is_display(&self, part: &str) -> bool {
        self.displays.iter().any(|display| display == part)
    }
    /// By how many degrees the picture of a display is turned, clockwise: as somebody has said, or as its module lies on the board.
    pub fn turned(&self, part: &str) -> u16 {
        let said = self.settings.get(&(part.to_owned(), TURNED.key.to_owned())).and_then(Value::as_u64);
        said.map_or_else(|| self.lies.get(part).copied().unwrap_or(0), |degrees| degrees as u16)
    }
    /// What a display shows, as somebody sees it who looks at the board.
    pub fn screen(&mut self, part: &str) -> Option<Screen> {
        let degrees = self.turned(part);
        self.machine.board().screen(part).map(|screen| mounted::turn(screen, degrees))
    }
    /// The USB devices that a computer sees now, in words.
    pub fn usb_devices(&self) -> Vec<String> {
        if let Some(cables) = self.cables.as_ref().filter(|_| self.is_in_this_computer()) {
            return cables.connections().into_iter().filter(|c| c.plugged).map(|c| c.reference).collect();
        }
        let known = self.computer_now().devices().map(|(_, part, device)| format!("{part} {}", device.name));
        known.chain(self.own_ports().map(|port| port.name.clone())).collect()
    }
    /// Ports of chips that are a USB device themselves and are only simulated as a serial port.
    pub fn own_ports(&self) -> impl Iterator<Item = &usb::Port> {
        self.computer_now().ports().iter().filter(|port| port.device.is_none() && port.ready)
    }

    pub fn supplies(&self) -> Vec<String> {
        // a USB cable without its supply contact only carries data
        let gives =
            |part: &&PartSpec| part.pins.iter().any(|pin| matches!(pin.name.as_str(), "POS" | "VBUS") && pin.net.is_some());
        let supplies = self.loaded.spec.parts.iter().filter(|part| SUPPLIES.contains(&part.model.as_str()));
        supplies.filter(gives).map(|part| part.reference.clone()).collect()
    }
    fn is_wanted(&self, supply: &str) -> bool {
        let from_start = || !self.loaded.spec.parts.iter().any(|part| part.pulled_out && part.reference == supply);
        self.plugged.get(supply).copied().unwrap_or_else(from_start)
    }
    /// Takes all supplies away, or gives those back that the user had not unplugged.
    pub fn power(&mut self, on: bool) -> Result<(), String> {
        for part in self.supplies() {
            let connected = on && self.is_wanted(&part);
            self.do_plug(&part, connected)?;
        }
        Ok(())
    }
    /// At the board itself, and remembered with its time.
    pub(crate) fn do_set(&mut self, part: &str, key: &str, value: &Value) -> Result<(), String> {
        self.machine.board().set(part, key, value)?;
        self.note_finger(part, key, value);
        self.story.add(self.machine.now(), Deed::Set(part.to_owned(), key.to_owned(), value.clone()));
        Ok(())
    }
    pub(crate) fn do_plug(&mut self, part: &str, into: bool) -> Result<(), String> {
        self.machine.board().plug(part, into)?;
        self.story.add(self.machine.now(), Deed::Plug(part.to_owned(), into));
        Ok(())
    }
    /// Off, and on again when it has been off for long enough. Returns when that is.
    pub fn power_cycle(&mut self) -> Result<Ns, String> {
        self.power(false)?;
        let back = self.now() + POWER_OFF;
        for part in self.supplies() {
            let connected = self.is_wanted(&part);
            self.set_at(back, &part, "connected", json!(connected));
        }
        Ok(back)
    }

    pub fn add_probe(&mut self, probe: Probe) -> u64 {
        self.machine.board().set_trace(true);
        self.next_probe += 1;
        self.probes.insert(self.next_probe, probe);
        self.next_probe
    }
    pub fn take_probe(&mut self, id: u64) -> Option<Probe> {
        let probe = self.probes.remove(&id);
        if self.probes.is_empty() {
            self.machine.board().set_trace(false);
        }
        probe
    }

    // ---- lookups ---------------------------------------------------------------------------------------------
    /// The net somebody means: by its name, with or without the slash, by a pin ("U1.5", "U1.SCL"), or by a net that a
    /// fault has joined to another one.
    pub fn net(&self, wanted: &str) -> Result<String, String> {
        let spec = &self.loaded.spec;
        let named = |name: &str| spec.nets.iter().find(|net| *net == name || net.strip_prefix('/') == Some(name)).cloned();
        if let Some(net) = named(wanted).or_else(|| self.loaded.merged_nets.get(wanted).cloned()) {
            return Ok(net);
        }
        if let Some((part, pin)) = wanted.rsplit_once('.')
            && let Some(part) = spec.parts.iter().find(|p| p.reference == part)
        {
            let found = part.pins.iter().find(|p| p.number == pin).or_else(|| part.pins.iter().find(|p| p.name == pin));
            return match found {
                Some(pin) => pin.net.clone().ok_or_else(|| format!("{wanted} is not connected to anything")),
                None => Err(format!("{0} has no pin {pin}; `part {0}` lists them", part.reference)),
            };
        }
        if spec.parts.iter().any(|part| part.reference == wanted) {
            return Err(format!("{wanted} is a part: name one of its pins, like {wanted}.1"));
        }
        let like = |net: &&String| net.to_lowercase().contains(&wanted.trim_start_matches('/').to_lowercase());
        let similar: Vec<&str> = spec.nets.iter().filter(like).take(6).map(String::as_str).collect();
        let hint = if similar.is_empty() { "`nets` lists them".to_owned() } else { format!("similar: {}", similar.join(", ")) };
        Err(format!("no net or pin {wanted}; {hint}"))
    }

    /// Some pin on a net, to look at its voltage with.
    pub fn pin_on(&mut self, net: &str) -> Option<PinId> {
        let parts = &self.loaded.spec.parts;
        let (part, pin) = parts
            .iter()
            .enumerate()
            .find_map(|(index, part)| Some((index, part.pins.iter().position(|pin| pin.net.as_deref() == Some(net))?)))?;
        let board = self.machine.board();
        let part = board.part(&parts[part].reference)?;
        board.pins(part).nth(pin).map(|(pin, _)| pin)
    }
    pub fn volts(&mut self, net: &str) -> Option<f64> {
        let pin = self.pin_on(net)?;
        self.machine.board().volts(pin)
    }

    /// What is wrong, worst first: what the running board reported, and what shows without running it.
    pub fn findings(&mut self) -> Vec<Finding> {
        let mut all = self.machine.board().findings().to_vec();
        for check in self.loaded.checks.iter().chain(&self.loaded.copper.findings) {
            let about = |own: &Finding| board::needs::is_about(own);
            let same = |known: &Finding| {
                (known.kind, &known.parts, &known.nets, about(known)) == (check.kind, &check.parts, &check.nets, about(check))
            };
            if !all.iter().any(same) {
                all.push(Finding { cause: None, ..check.clone() });
            }
        }
        if !self.had_supply && !self.has_supply() {
            blame_missing_supply(&mut all, &self.supplies());
        }
        // a chip that somebody holds in reset is silent, but nothing is wrong with it
        let by_hand = |at: Ns| self.presses.iter().any(|(_, from, to)| (*from..=*to).contains(&at));
        let runs = |part: &String| self.loaded.spec.processors.contains(part);
        for finding in &mut all {
            if finding.kind == Kind::Silent && by_hand(finding.first_ns) && finding.parts.iter().all(runs) {
                finding.severity = Severity::Info;
            }
        }
        blame_the_library(&mut all);
        let net_of = |pin: &str| {
            let (part, rest) = pin.split_once(" pin ")?;
            let number = rest.split(' ').next()?;
            let part = self.loaded.spec.parts.iter().find(|own| own.reference == part)?;
            part.pins.iter().find(|own| own.number == number)?.net.clone()
        };
        sorted(&crate::alike::together(&all, net_of))
    }
    pub fn has_supply(&mut self) -> bool {
        self.supplies().iter().any(|supply| self.machine.board().is_plugged(supply))
    }
    pub fn ports(&mut self) -> Vec<Terminal> {
        self.terminals.all()
    }
}

/// Trouble behind a part that the library does not have may be no trouble at all. That the part is missing is what to look at.
fn blame_the_library(all: &mut [Finding]) {
    let is_gap = |finding: &Finding| finding.kind == Kind::Library;
    let gaps: Vec<usize> = all.iter().filter_map(|finding| finding.cause).filter(|cause| is_gap(&all[*cause])).collect();
    for finding in all.iter_mut().filter(|finding| finding.cause.is_some_and(|cause| gaps.contains(&cause))) {
        finding.severity = Severity::Info;
    }
    for gap in gaps {
        all[gap].severity = all[gap].severity.max(Severity::Warning);
    }
}

/// On a board that never had a supply every chip is without one. That is one finding, and explains the others.
fn blame_missing_supply(all: &mut Vec<Finding>, plugs: &[String]) {
    let cause = all.len();
    let follows = |f: &&mut Finding| {
        f.cause.is_none()
            && !board::needs::is_about(f)
            && matches!(f.kind, Kind::Power | Kind::Silent | Kind::Level | Kind::Program)
    };
    all.iter_mut().filter(follows).for_each(|finding| finding.cause = Some(cause));
    let message = match plugs {
        [] => "nothing powers this board: plug something in that supplies it".to_owned(),
        plugs => format!("nothing powers this board: plug in {}", plugs.join(" or ")),
    };
    all.push(Finding::new(Severity::Error, Kind::Power, &[], &[], message));
}

/// What is so now, worst first, then what is over. What a finding is caused by is its place in the list, so that moves along.
fn sorted(all: &[Finding]) -> Vec<Finding> {
    let mut order: Vec<usize> = (0..all.len()).collect();
    order.sort_by_key(|at| (!all[*at].is_open(), std::cmp::Reverse(all[*at].severity)));
    let place = |old: usize| order.iter().position(|at| *at == old);
    order.iter().map(|at| Finding { cause: all[*at].cause.and_then(place), ..all[*at].clone() }).collect()
}

struct Built {
    loaded: Loaded,
    ways: Vec<board::Program>,
    machine: Machine,
    computer: Computer,
    displays: Vec<String>,
    lies: BTreeMap<String, u16>,
}

fn build(plan: &mut Plan, memories: &Memories, loads: bool) -> Result<Built, String> {
    let mut loaded = load_with(&plan.path, Source::Schematic, &plan.changes).map_err(|error| format!("{error:#}"))?;
    let ways = loaded.programs.clone();
    if plan.blank && loads {
        loaded.programs.clear();
    }
    memories.prepare(&mut loaded.spec, &mut loaded.programs, plan.blank);
    let mut machine = Machine::new(&loaded.spec, parts::model, &loaded.programs)?;
    crate::progress::begin();
    let tell = |percent| crate::progress::say(&format!("Working out the copper of the board, {percent} %"));
    if let Some(work) = circuit::lay_and_tell(&loaded, machine.board(), tell) {
        let is_done = work.wait(|| !plan.skips_copper && !crate::progress::is_skipped());
        crate::progress::end();
        if !is_done {
            plan.skips_copper = true;
            machine.board().lay(None);
        }
    }
    memories.fill(machine.board());
    if loads {
        usb::load_programs(&mut machine);
    }
    let computer = Computer::new(&mut machine, loaded.spec.parts.iter().map(|part| part.reference.as_str()));
    let mut displays: Vec<String> = loaded.spec.parts.iter().map(|part| part.reference.clone()).collect();
    displays.retain(|part| machine.board().screen(part).is_some());
    let mounts = machine.board().mounts();
    // the drawing is only read for boards with a display
    let drawing = (!mounts.is_empty()).then(|| kicad::draw(&loaded.pcb).ok()).flatten();
    let lies = drawing.map_or_default(|drawing| mounted::turned(&loaded.spec, &mounts, &loaded.sits_at, &drawing));
    Ok(Built { loaded, ways, machine, computer, displays, lies })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_board_without_supply_says_so_once() {
        let finding = |kind, part: &str| Finding::new(Severity::Warning, kind, &[part], &[], "x");
        let mut all = vec![finding(Kind::Power, "U1"), finding(Kind::Silent, "U2"), finding(Kind::Library, "U3")];
        blame_missing_supply(&mut all, &[]);
        let sorted = sorted(&all);
        assert!(sorted[0].message.contains("nothing powers this board"));
        assert_eq!(sorted.iter().map(|f| f.cause).collect::<Vec<_>>(), [None, Some(0), Some(0), None]);
    }

    /// A board with two buttons and nothing else.
    fn buttons(name: &str) -> World {
        let part = |name: &str| {
            format!(
                "(comp (ref \"{name}\") (value \"SW_Push\") (footprint \"Button_Switch_SMD:SW_SPST_B3U-1000P\") (libsource (lib \"Switch\") \
                 (part \"SW_Push\") (description \"\")))"
            )
        };
        let node = |part: &str, pin: u8| format!("(node (ref \"{part}\") (pin \"{pin}\") (pintype \"passive\"))");
        let net =
            |name: &str, pin: u8| format!("(net (code \"{pin}\") (name \"{name}\") {} {})", node("SW1", pin), node("SW2", pin));
        let file = std::env::temp_dir().join(format!("boardsim-{name}-{}.net", std::process::id()));
        let parts = [part("SW1"), part("SW2")].concat();
        std::fs::write(&file, format!("(export (version \"E\") (components {parts}) (nets {} {}))", net("/A", 1), net("GND", 2)))
            .unwrap();
        World::new(Plan { path: file, ..Plan::default() }).unwrap()
    }

    #[test]
    fn a_finger_is_on_a_button_from_its_first_touch_to_the_last() {
        let mut world = buttons("finger");
        world.touch("SW1", true, 0).unwrap();
        world.touch("SW1", true, 0).unwrap(); // again, as two programs may do it
        world.pass(1_000);
        world.touch("SW1", false, 0).unwrap();
        assert_eq!(world.presses, [("SW1".to_owned(), 0, 1_000)]);
        // one that stays while the board is built again is there from the start
        world.touch("SW2", true, 0).unwrap();
        world.rebuild(world.plan.clone()).unwrap();
        assert_eq!(world.presses, [("SW2".to_owned(), 0, Ns::MAX)]);
        std::fs::remove_file(&world.plan.path).unwrap();
    }

    #[test]
    fn settings_of_the_program_fill_in_what_nobody_has_chosen() {
        let mut world = buttons("usual");
        let bounces = |world: &mut World| ["SW1", "SW2"].map(|part| world.board().state(part)["bounce"] == true);
        assert_eq!((bounces(&mut world), world.speed), ([true, true], Some(1.0)));
        world.set("SW2", "bounce", json!(true)).unwrap(); // chosen for this board
        world.suppose(Usual { speed: None, bounces: false, connects: false });
        assert_eq!((bounces(&mut world), world.speed), ([false, true], None));
        assert!(!world.settings.contains_key(&("SW1".to_owned(), "bounce".to_owned())), "it is not kept with the board");
        // the board is built again, as with another program
        world.rebuild(world.plan.clone()).unwrap();
        assert_eq!(bounces(&mut world), [false, true]);
        (world.speed, world.speed_is_chosen) = (Some(0.5), true);
        world.suppose(Usual::default());
        assert_eq!((bounces(&mut world), world.speed), ([true, true], Some(0.5)));
        std::fs::remove_file(&world.plan.path).unwrap();
    }

    #[test]
    fn causes_stay_with_their_findings() {
        let finding = |severity, part: &str, cause| Finding { cause, ..Finding::new(severity, Kind::Power, &[part], &[], "x") };
        let all = vec![
            finding(Severity::Info, "U1", None),
            finding(Severity::Warning, "U2", Some(2)),
            finding(Severity::Error, "U3", None),
            finding(Severity::Warning, "U4", Some(1)),
        ];
        let sorted = sorted(&all);
        let seen: Vec<_> = sorted.iter().map(|f| (f.parts[0].as_str(), f.cause.map(|at| sorted[at].parts[0].as_str()))).collect();
        assert_eq!(seen, [("U3", None), ("U2", Some("U3")), ("U4", Some("U2")), ("U1", None)]);
    }
}
