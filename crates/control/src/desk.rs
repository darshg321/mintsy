//! Where commands go: to a running board of this program, to one of another program, or to none at all.
use crate::args::{Args, place_files};
use crate::commands::{Command, Does, all, compile, find, plan};
use crate::config::{Usual, use_folders};
use crate::session::{Session, Watch, on_board};
use crate::wire::{Remote, Served, follow, known, plain, running as running_boards};
use crate::world::World;
use host::time::{Duration, Instant};
use project::Project;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{Command as Process, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Where a loaded board lives.
#[derive(Debug, Clone)]
pub enum Keep {
    /// In this program, for as long as it runs.
    Here,
    /// In a program of its own in the background: this one ends after a command. Started as `PROGRAM serve NAME ARGUMENTS`.
    Apart(PathBuf),
}

/// What `Desk::ask` returns.
pub enum Asked {
    Now(Result<Value, String>),
    Later(Receiver<Result<Value, String>>),
}

struct Own {
    session: Session,
    served: Option<Arc<Served>>,
}

#[derive(Default)]
struct Boards {
    own: BTreeMap<String, Own>,
    current: Option<String>,
    /// The chosen board, if another program runs it and somebody here looks at it.
    followed: Option<(String, Arc<Watch>)>,
    /// The chosen board has been switched off. No other one takes its place by itself: it may be somebody else's.
    gone: Option<String>,
}

/// Starts a page for a board and returns its address.
pub type Page = fn(&Arc<Desk>, &str) -> Option<String>;

/// Shared by all clients of a program. It is only locked to find a board, not while a command runs.
pub struct Desk {
    keep: Keep,
    boards: Mutex<Boards>,
    page: Option<Page>,
    compiles: AtomicBool,
}

/// A board in the middle of something gets this long to end.
const END_LIMIT: Duration = Duration::from_secs(20);
/// The time that a session of a project gets until it can be reached.
const PATIENCE: Duration = Duration::from_secs(20);
/// The time a background program gets to load its board.
const START_LIMIT: Duration = Duration::from_secs(120);

impl Desk {
    pub fn new(keep: Keep, page: Option<Page>) -> Arc<Self> {
        use_folders();
        Arc::new(Self { keep, boards: Mutex::default(), page, compiles: AtomicBool::new(false) })
    }
    /// Models that a board needs and that have not been compiled are compiled when it is loaded, which can take a minute. Only
    /// for programs that show `progress`; otherwise a finding says which command does it.
    pub fn compile_models(&self) {
        self.compiles.store(true, Ordering::Relaxed);
    }
    fn boards(&self) -> MutexGuard<'_, Boards> {
        self.boards.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The settings of the program have changed.
    pub fn suppose(&self) {
        use_folders();
        let usual = Usual::now();
        self.boards().own.values().for_each(|own| own.session.suppose(usual));
    }

    /// The board that commands are for from now on.
    pub fn choose(&self, name: &str) {
        let mut boards = self.boards();
        (boards.current, boards.gone) = (Some(plain(name)), None);
    }
    /// Switches all boards of this program off and waits until they are: their USB devices have left, their sockets are gone.
    pub fn end(&self) {
        let own = std::mem::take(&mut self.boards().own);
        own.values().for_each(|own| own.session.end());
        let start = Instant::now();
        while own.values().any(|own| !own.session.live().ended) && start.elapsed() < END_LIMIT {
            host::thread::sleep(Duration::from_millis(5));
        }
    }
    /// The chosen board, if this program runs it.
    pub fn session(&self) -> Option<(String, Session)> {
        let boards = self.boards();
        let name = boards.current.as_ref()?;
        Some((name.clone(), boards.own.get(name)?.session.clone()))
    }
    /// The chosen board to look at, whoever runs it. One of another program is followed from the first call on.
    pub fn watch(&self) -> Option<(String, Arc<Watch>)> {
        let name = {
            let mut boards = self.boards();
            let name = boards.current.clone()?;
            if let Some(own) = boards.own.get(&name) {
                let watch = own.session.watch();
                boards.followed = None;
                return Some((name, watch));
            }
            match &boards.followed {
                Some((known, watch)) if *known == name && !watch.live().ended => return boards.followed.clone(),
                _ => name,
            }
        };
        // not while the boards are locked: the other program may take a moment
        let found = follow(&name).ok().map(|watch| (name.clone(), watch));
        let mut boards = self.boards();
        if boards.current.as_ref() != Some(&name) || boards.own.contains_key(&name) {
            return None; // chosen meanwhile, so the next look finds it
        }
        if found.is_none() {
            boards.gone = boards.current.take();
        }
        boards.followed.clone_from(&found);
        found
    }
    /// Whether this program runs it.
    pub fn has(&self, name: &str) -> bool {
        self.boards().own.contains_key(name)
    }
    /// The boards of this program but this one.
    pub fn others(&self, name: &str) -> Vec<String> {
        self.boards().own.keys().filter(|own| *own != name).cloned().collect()
    }
    /// How long nobody has used the boards of this program from outside.
    pub fn idle(&self) -> Option<Duration> {
        self.boards().own.values().filter_map(|own| own.served.as_ref()).map(|served| served.idle()).min()
    }
    /// Boards that this program still runs.
    pub fn count(&self) -> usize {
        let mut boards = self.boards();
        let Boards { own, current, gone, .. } = &mut *boards;
        own.retain(|name, own| {
            let ended = own.session.live().ended;
            if ended && current.as_ref() == Some(name) {
                *gone = current.take();
            }
            !ended
        });
        boards.own.len()
    }

    /// As `call`, for whoever cannot wait while time passes on the board. Boards without a thread also need `turn` for that.
    pub fn ask(self: &Arc<Self>, name: &str, given: Map<String, Value>) -> Asked {
        let ask = || {
            let command = find(name)?;
            let mut given = given.clone();
            place_files(command.args, &mut given);
            let args = Args::new(command.name, command.args, given).ok()?;
            let is_for_a_board = match command.does {
                Does::Board(_) => true,
                Does::Either(..) => args.text("board").is_none(),
                _ => false,
            };
            let session = self.session().filter(|(_, session)| is_for_a_board && !session.live().ended);
            session.and_then(|(_, session)| session.ask(command, args).ok())
        };
        ask().map_or_else(|| Asked::Now(self.call(name, given.clone())), Asked::Later)
    }

    pub fn call(self: &Arc<Self>, name: &str, mut given: Map<String, Value>) -> Result<Value, String> {
        let command = find(name).ok_or_else(|| unknown(name))?;
        place_files(command.args, &mut given);
        let args = Args::new(command.name, command.args, given.clone())?;
        self.count(); // forgets boards that have ended
        match (command.does, command.name) {
            (Does::Alone(action), _) => action(&args),
            (Does::Either(action, _), _) if args.text("board").is_some() => action(&args),
            (Does::Board(_) | Does::Either(..), _) => self.on_current(command, &given),
            (Does::Desk, "load") => self.load(&args, given),
            (Does::Desk, "sessions") => Ok(self.sessions()),
            (Does::Desk, "use") => {
                let name = plain(args.must("name"));
                if !self.boards().own.contains_key(&name) {
                    Remote::connect(&name)?;
                }
                self.choose(&name);
                Ok(json!({ "current": name }))
            }
            (Does::Desk, _) => {
                let name = args.text("name").map_or_else(|| self.current(), |name| Ok(plain(name)))?;
                let own = self.boards().own.remove(&name);
                if let Some(own) = own {
                    own.session.end();
                    own.session.wait_for_the_end(END_LIMIT);
                } else {
                    let remote = Remote::connect(&name)?;
                    remote.call("stop", &Map::new())?;
                    remote.wait_for_the_end();
                }
                let mut boards = self.boards();
                if boards.current.as_ref() == Some(&name) {
                    boards.gone = boards.current.take();
                }
                Ok(json!({ "stopped": name }))
            }
        }
    }

    /// The chosen board, or the only one there is.
    fn current(&self) -> Result<String, String> {
        let boards = self.boards();
        if let Some(name) = &boards.current {
            return Ok(name.clone());
        }
        if let Some(gone) = &boards.gone {
            return Err(format!("{gone} has been switched off; `load` a board, or choose a running one with `use`"));
        }
        let mut names = running_boards();
        let more: Vec<String> = boards.own.keys().filter(|name| !names.contains(name)).cloned().collect();
        names.extend(more);
        match &names[..] {
            [] => Err("no board is running; `load` one first".into()),
            [only] => Ok(only.clone()),
            several => Err(format!("which board? {} are running; choose with `use`", several.join(", "))),
        }
    }

    fn on_current(&self, command: &'static Command, given: &Map<String, Value>) -> Result<Value, String> {
        let name = self.current()?;
        let own = self.boards().own.get(&name).map(|own| own.session.clone());
        match own {
            Some(session) => on_board(&session, command.name, given.clone()),
            None => Remote::connect(&name)?.call(command.name, given),
        }
    }

    fn sessions(&self) -> Value {
        let current = self.current().ok();
        let mut listed: Vec<Value> = Vec::new();
        for name in running_boards() {
            let is_current = current.as_ref() == Some(&name);
            listed.push(match Remote::about(&name) {
                Some(about) => json!({ "name": name, "current": is_current, "board": about["board"], "page": about["page"] }),
                None => json!({ "name": name, "current": is_current, "trouble": "its program does not answer" }),
            });
        }
        json!({ "sessions": listed })
    }

    fn load(self: &Arc<Self>, args: &Args, given: Map<String, Value>) -> Result<Value, String> {
        let mut target = target(args)?;
        let name = match (&target, &self.keep) {
            (Target::Running(name), _) => name.clone(),
            (_, Keep::Here) => self.start_here(args, &target)?,
            (_, Keep::Apart(program)) => match load_apart(program, given, &target) {
                Ok(name) => name,
                // somebody else may have been quicker by a moment: then ours has ended, because the project is taken
                Err(why) => {
                    let running = target_again(&target).ok_or(why)?;
                    target = Target::Running(running.clone());
                    running
                }
            },
        };
        self.choose(&name);
        let mut result = Map::new();
        result.insert("name".into(), json!(name));
        result.insert("page".into(), Remote::about(&name).unwrap_or_default()["page"].take());
        match target {
            Target::Running(_) => _ = result.insert("attached".into(), json!(true)),
            Target::Project { is_new, .. } => _ = result.insert("is_new_project".into(), json!(is_new)),
            Target::Temporary(_) => {}
        }
        let board = find("board").ok_or("no command board")?;
        if let Value::Object(board) = self.on_current(board, &Map::new())? {
            result.extend(board);
        }
        Ok(result.into())
    }

    /// Runs a board in this program. Returns its name.
    pub fn load_here(self: &Arc<Self>, args: &Args) -> Result<String, String> {
        match target(args)? {
            Target::Running(name) => Err(format!("it is running already as {name}: `stop` it first")),
            target => self.start_here(args, &target),
        }
    }

    fn start_here(self: &Arc<Self>, args: &Args, target: &Target) -> Result<String, String> {
        // the project says under which name its session is found, so that has to be the one it gets
        let named =
            target.called(|name| self.boards().own.contains_key(name) || running_boards().iter().any(|other| other == name));
        let target = named.as_ref().unwrap_or(target);
        let mut session = start(args, target)?;
        let unbuilt = loader::unbuilt();
        if self.compiles.load(Ordering::Relaxed) && !unbuilt.is_empty() && loader::can_build().is_ok() {
            session.end();
            session.wait_for_the_end(END_LIMIT);
            compile(&unbuilt);
            session = start(args, target)?;
        }
        session.suppose(Usual::now());
        let first = target.name().map_or_else(|| plain(&session.live().spec.name), str::to_owned);
        let name = {
            let mut boards = self.boards();
            let others = running_boards();
            let name = free(first, |name| boards.own.contains_key(name) || others.iter().any(|other| other == name));
            boards.own.insert(name.clone(), Own { session: session.clone(), served: None });
            boards.current = Some(name.clone());
            name
        };
        let page = self.page.and_then(|page| page(self, &name));
        // without a socket the board still runs, only nobody else can reach it
        let served = Served::new(&name, &session, page).ok().map(Arc::new);
        if let Some(own) = self.boards().own.get_mut(&name) {
            own.served = served;
        }
        Ok(name)
    }
}

/// This name, or the first free one with a number.
fn free(first: String, taken: impl Fn(&str) -> bool) -> String {
    if !taken(&first) {
        return first;
    }
    (2..10_000).map(|number| format!("{first}-{number}")).find(|name| !taken(name)).unwrap_or(first)
}

/// What `load` is asked for.
enum Target {
    /// Its project, and what to call the session.
    Project { project: Project, name: String, is_new: bool },
    /// Nothing is kept of it. With a name or without.
    Temporary(Option<String>),
    /// Somebody runs it already, under this name.
    Running(String),
}

impl Target {
    /// The same project with a name that nobody has.
    fn called(&self, taken: impl Fn(&str) -> bool) -> Option<Self> {
        let Self::Project { project, name, is_new } = self else { return None };
        Some(Self::Project { project: project.clone(), name: free(name.clone(), taken), is_new: *is_new })
    }
    fn name(&self) -> Option<&str> {
        match self {
            Self::Project { name, .. } | Self::Running(name) => Some(name),
            Self::Temporary(name) => name.as_deref(),
        }
    }
}

/// Switches the board on, on a thread of its own.
fn start(args: &Args, target: &Target) -> Result<Session, String> {
    let running = !args.flag("paused");
    let stays_out = args.flag("no_usb");
    let ready = move |world: Result<World, String>| {
        world.map(|mut world| {
            if stays_out {
                world.disconnect();
            }
            world
        })
    };
    if let Target::Project { project, name, .. } = target {
        let lock = project.lock(name).map_err(|who| format!("{} is running already as {who}", project.name()))?;
        let (project, faults, blank) = (project.clone(), args.texts("faults"), args.flag("blank"));
        return Session::start(move || ready(World::open(project, lock, faults, blank)), running);
    }
    let plan = plan(args);
    Session::start(move || ready(World::new(plan)), running)
}

/// Finds the project of a board, or makes one.
fn target(args: &Args) -> Result<Target, String> {
    let wanted = args.text("name").map(plain);
    if args.flag("temporary") {
        return Ok(Target::Temporary(wanted));
    }
    let (known, board) = (known()?, args.must("board"));
    let (project, is_new) = match (known.find(board)?, args.text("project")) {
        (Some(project), None) => (project, false),
        (_, Some(folder)) => {
            let (board, folder) = (crate::file::expand(board), crate::file::expand(folder));
            let place = known.plan(&board, &folder, wanted.as_deref())?;
            (known.make(&board, &folder, wanted.as_deref())?, place.is_new)
        }
        (None, None) => {
            return Err(format!(
                "no project yet for {board}. Where everything about this board is kept is for the user to say: `project` with a folder \
                 (--project DIR). `temporary` (--temporary) keeps nothing"
            ));
        }
    };
    // somebody who has just started it will answer in a moment
    let start = Instant::now();
    while let Some(session) = project.running() {
        if Remote::connect(&session).is_ok() {
            return Ok(Target::Running(session));
        }
        if start.elapsed() > PATIENCE {
            return Err(format!("{} is in use by a program that does not answer", project.folder().display()));
        }
        host::thread::sleep(Duration::from_millis(20));
    }
    // sessions have plain names, folders may have others
    let name = wanted.unwrap_or_else(|| plain(&project.name()));
    Ok(Target::Project { project, name, is_new })
}

/// The session that runs the project after all.
fn target_again(target: &Target) -> Option<String> {
    let Target::Project { project, .. } = target else { return None };
    project.running().filter(|session| Remote::connect(session).is_ok())
}

/// Starts a program that keeps the board, and waits until it answers.
fn load_apart(program: &PathBuf, mut given: Map<String, Value>, target: &Target) -> Result<String, String> {
    let board = match target {
        Target::Project { project, .. } => project.folder().to_owned(),
        _ => host::fs::absolute(crate::file::expand(given["board"].as_str().unwrap_or_default()))
            .map_err(|error| error.to_string())?,
    };
    let folder = if host::fs::is_dir(&board) { Some(board.as_path()) } else { board.parent() };
    let of_folder = || plain(&folder.and_then(|folder| folder.file_name()).unwrap_or_default().to_string_lossy());
    let first = target.name().map_or_else(of_folder, str::to_owned);
    let taken = running_boards();
    let name = free(first, |name| taken.iter().any(|other| other == name));
    given.insert("board".into(), json!(board));
    given.insert("name".into(), json!(name));
    given.remove("project"); // it is made
    let said = host::temp_dir().join(format!("boardsim-{}-{name}.txt", host::process_id()));
    let failed = |error: std::io::Error| format!("cannot start {}: {error}", program.display());
    let log = std::fs::OpenOptions::new().write(true).create(true).truncate(true).open(&said).map_err(failed)?;
    let mut process = Process::new(program);
    process.args(["serve", &name, &Value::Object(given).to_string()]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(log);
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut process, 0); // Ctrl-C here does not reach it
    let mut child = process.spawn().map_err(failed)?;
    let started = Instant::now();
    let result = loop {
        // by its process: another one may have taken the name a moment ago
        let is_ours = |name: &String| Remote::about(name).is_some_and(|about| about["process"] == child.id());
        if let Some(name) = [name.clone()].into_iter().chain(running_boards()).find(is_ours) {
            break Ok(name);
        }
        if child.try_wait().map_err(failed)?.is_some() {
            let said = host::fs::read_to_string(&said).unwrap_or_default();
            break Err(said.trim().trim_start_matches("boardsim: ").to_owned());
        }
        if started.elapsed() > START_LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            break Err(format!("the board did not start within {} s", START_LIMIT.as_secs()));
        }
        host::thread::sleep(Duration::from_millis(10));
    };
    let _ = host::fs::remove_file(said);
    result
}

/// "no command mesure; did you mean measure?"
fn unknown(name: &str) -> String {
    let name = name.replace('_', " ");
    let near = |command: &&Command| {
        let (a, b) = (command.name, name.as_str());
        a.contains(b) || b.contains(a) || distance(a, b) <= 2
    };
    let near: Vec<&str> = all().iter().filter(near).map(|command| command.name).take(4).collect();
    if near.is_empty() { format!("no command {name}") } else { format!("no command {name}; did you mean {}?", near.join(" or ")) }
}

/// Letters to change, add or leave out to get from one word to the other.
fn distance(a: &str, b: &str) -> usize {
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, x) in a.bytes().enumerate() {
        let mut corner = std::mem::replace(&mut row[0], i + 1);
        for (j, y) in b.bytes().enumerate() {
            let changed = corner + usize::from(x != y);
            corner = row[j + 1];
            row[j + 1] = changed.min(corner + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mistyped_command_gets_a_hint() {
        assert_eq!((distance("measure", "mesure"), distance("run", "run"), distance("", "abc")), (1, 0, 3));
        assert!(unknown("mesure").contains("did you mean measure?"));
        assert!(unknown("serial_reed").contains("serial read"));
        assert_eq!(unknown("dance"), "no command dance");
    }

    #[test]
    fn a_second_board_of_the_same_name_gets_a_number() {
        assert_eq!(free("a".into(), |_| false), "a");
        assert_eq!(free("a".into(), |name| ["a", "a-2"].contains(&name)), "a-3");
    }

    /// Two projects of the same name at once: each is found again under the name that its session really has.
    #[test]
    fn a_project_knows_its_session() {
        let folder = std::env::temp_dir().join(format!("boardsim-desk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        let part = "(comp (ref \"R1\") (value \"1k\") (footprint \"Resistor_SMD:R_0402_1005Metric\") (libsource (lib \"Device\") (part \"R\") \
                    (description \"\")))";
        let net = |name: &str, pin: u8| {
            format!("(net (code \"{pin}\") (name \"{name}\") (node (ref \"R1\") (pin \"{pin}\") (pintype \"passive\")))")
        };
        let text = format!("(export (version \"E\") (components {part}) (nets {} {}))", net("A", 1), net("GND", 2));
        let desk = Desk::new(Keep::Here, None);
        let load = |given: Value| desk.call("load", given.as_object().unwrap().clone()).unwrap();
        let mut names = Vec::new();
        for place in ["one", "two"] {
            let board = folder.join(place).join("lamp.net");
            std::fs::create_dir_all(folder.join(place)).unwrap();
            std::fs::write(&board, &text).unwrap();
            names.push(load(json!({ "board": board, "project": folder.join(place).join("lamp") }))["name"].clone());
        }
        assert_eq!(names, ["lamp", "lamp-2"]);
        let start = Instant::now();
        let again = load(json!({ "board": folder.join("two/lamp.net") }));
        assert_eq!((&again["attached"], &again["name"]), (&json!(true), &json!("lamp-2")));
        assert!(start.elapsed() < PATIENCE, "it is found at once");
        desk.end();
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn without_a_board_it_says_what_to_do() {
        let desk = Desk::new(Keep::Here, None);
        let measure = || desk.call("measure", json!({ "at": "GND" }).as_object().unwrap().clone()).unwrap_err();
        assert!(measure().contains("`load` one first"), "{}", measure());
        desk.choose("no-such-board-anywhere");
        assert!(measure().contains("no board called no-such-board-anywhere is running"), "{}", measure());
        assert!(desk.call("measure", Map::new()).unwrap_err().contains("needs at"));
    }
}
