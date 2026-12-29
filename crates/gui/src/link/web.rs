//! The line between the window and the boards when both are in a browser. The simulation runs in a worker of the page, and
//! everything between the two is a message (`control::parcel`, `crates/online/src/far.rs`). It takes the place of `link.rs`: the
//! window sees the same functions, and as there it never waits.
use crate::live::{Board, Now, Watcher};
use crate::picture::Picture;
use crate::plan;
use crate::schematic;
use control::Live;
use control::parcel::{Listener, Parcel};
use eframe::egui::ColorImage;
use kicad::{Drawing, Schematic};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

pub type Answer = Result<Value, String>;
/// Has the window drawn again.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// An answer that is on its way.
#[derive(Debug)]
struct Coming<T>(Arc<Mutex<Option<T>>>);

impl<T> Default for Coming<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}
impl<T> Clone for Coming<T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}
impl<T> Coming<T> {
    fn take(&self) -> Option<T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).take()
    }
    fn put(&self, value: T) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(value);
    }
}

/// A command on its way.
#[derive(Debug, Clone, Default)]
pub struct Asked(Coming<Answer>);
impl Asked {
    /// The answer, once.
    pub fn take(&self) -> Option<Answer> {
        self.0.take()
    }
    pub fn is_there(&self) -> bool {
        self.0.0.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }
}
/// A small picture that is being made.
#[derive(Debug, Clone, Default)]
pub struct Drawn(Coming<ColorImage>);
impl Drawn {
    /// The picture, once.
    pub fn take(&self) -> Option<ColorImage> {
        self.0.take()
    }
}

/// What was seen of the board last.
#[derive(Debug, Default, Clone)]
pub struct Seen {
    pub board: Option<Arc<Board>>,
    pub now: Arc<Now>,
    /// Why the board cannot be shown.
    pub trouble: Option<String>,
}

/// What the scripts of the page do for the window.
pub trait Page {
    /// Gives the simulation a message.
    fn send(&self, message: Vec<u8>);
    /// Lets the visitor choose a file of his, or with `folder` a whole one. The answer comes by `picked`.
    fn pick(&self, number: u64, folder: bool, endings: &[&str]);
    /// Fetches an example and opens it. The answer comes by `brought`.
    fn open_example(&self, name: &str);
}

/// A board that comes with the page.
#[derive(Debug, Clone)]
pub struct Example {
    pub name: String,
    pub title: String,
    pub about: String,
    /// What to try first.
    pub hint: String,
}

type Make = Box<dyn FnOnce(&Picture) -> ColorImage>;

#[derive(Default)]
struct State {
    page: Option<Box<dyn Page>>,
    wake: Option<Wake>,
    /// Of the last order.
    number: u64,
    asked: BTreeMap<u64, Asked>,
    drawn: BTreeMap<u64, (Make, Drawn)>,
    seen: Seen,
    listener: Listener,
    live: Option<Arc<Live>>,
    watcher: Watcher,
    /// The part that is shown with all its numbers.
    open: Option<String>,
    watched: Vec<PathBuf>,
    changed: bool,
    examples: Vec<Example>,
    brought: Option<Result<PathBuf, String>>,
    note: Option<String>,
    /// What takes long, while it does.
    work: String,
    hint: Option<String>,
    /// The simulation has ended for good, and why.
    crashed: Option<String>,
}

thread_local! {
    /// One page has one simulation.
    static STATE: Rc<RefCell<State>> = Rc::default();
}
fn state<R>(does: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|state| does(&mut state.borrow_mut()))
}

/// Before the app starts.
pub fn plug(page: Box<dyn Page>, examples: Vec<Example>) {
    state(|state| (state.page, state.examples) = (Some(page), examples));
}
/// Files were dropped on the page, or an example has arrived: what to open, or why it cannot be, and one line about it.
pub fn brought(what: Result<PathBuf, String>, hint: &str) {
    state(|state| {
        state.brought = Some(what);
        state.hint = Some(hint.to_owned()).filter(|hint| !hint.is_empty());
        state.wake();
    });
}
/// A message from the simulation.
pub fn hear(message: &[u8]) {
    let Ok(parcel) = Parcel::unpack(message) else { return };
    state(|state| state.hear(parcel));
}
/// What the visitor has chosen: its path, or nothing.
pub fn picked(number: u64, path: Option<String>) {
    state(|state| state.answer(number, Ok(json!(path))));
}
/// Something that the visitor should know.
pub fn note(text: String) {
    state(|state| {
        state.note = Some(text);
        state.wake();
    });
}
/// The name of the board that is shown.
pub fn board() -> Option<String> {
    state(|state| state.seen.board.as_ref().map(|board| board.name.clone()))
}
/// What the simulation says while something takes long, like "Working out the copper of the board, 40 %".
pub fn told(text: &str) {
    state(|state| {
        text.clone_into(&mut state.work);
        state.wake();
    });
}
/// The words, and how much of it is done if they say so.
pub fn work() -> Option<(String, Option<f32>)> {
    let says = state(|state| state.work.clone());
    let done = says.strip_suffix('%').and_then(|says| says.trim_end().rsplit(' ').next()?.parse::<f32>().ok());
    (!says.is_empty()).then_some((says, done.map(|percent| percent / 100.0)))
}
/// The worker hears nothing before it is done.
pub fn skip_work() {}
/// Something new begins.
pub fn forget_work() {
    state(|state| state.work.clear());
}

/// The simulation has ended by a mistake in the program: nothing will be answered any more.
pub fn crashed(why: &str) {
    state(|state| {
        let why = format!("The simulation has stopped because of a mistake in BoardSim: {why}. Load this page again to go on.");
        std::mem::take(&mut state.asked).into_values().for_each(|asked| asked.0.put(Err(why.clone())));
        state.seen = Seen { trouble: Some(why.clone()), ..Seen::default() };
        state.crashed = Some(why);
        state.wake();
    });
}

/// The board as it is, for the page around the window: name, seconds, speed, states of its parts, number of problems.
pub fn about() -> Value {
    state(|state| {
        let live = state.live.as_deref();
        json!({
            "board": state.seen.board.as_ref().map(|board| &board.name),
            "project": state.seen.board.as_ref().and_then(|board| board.project.as_ref()),
            "seconds": live.map(|live| live.now as f64 / 1e9),
            "running": live.map(|live| live.running),
            "ratio": live.map(|live| live.ratio),
            "parts": live.map(|live| &live.describe["parts"]),
            "problems": state.seen.now.problems.iter().filter(|problem| !problem.ignored).count(),
            "trouble": state.seen.trouble,
        })
    })
}

impl State {
    fn wake(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }
    fn send(&self, parcel: &Parcel) {
        if let Some(page) = &self.page {
            page.send(parcel.pack());
        }
    }
    fn answer(&mut self, number: u64, answer: Answer) {
        if let Some(asked) = self.asked.remove(&number) {
            asked.0.put(answer);
            self.wake();
        }
    }
    fn expect(&mut self) -> (u64, Asked) {
        self.number += 1;
        let asked = Asked::default();
        match &self.crashed {
            Some(why) => asked.0.put(Err(why.clone())),
            None => _ = self.asked.insert(self.number, asked.clone()),
        }
        (self.number, asked)
    }

    fn hear(&mut self, mut parcel: Parcel) {
        let number = parcel.head["number"].as_u64().unwrap_or_default();
        match parcel.head["is"].as_str() {
            Some("answer") => {
                let answer = match parcel.head["error"].as_str() {
                    Some(error) => Err(error.to_owned()),
                    None => Ok(parcel.head["result"].take()),
                };
                self.answer(number, answer);
            }
            Some("drawn") => {
                let drawing = read::<Drawing>(&mut parcel, "drawing");
                if let Some(((make, drawn), drawing)) = self.drawn.remove(&number).zip(drawing) {
                    drawn.0.put(make(&Picture::new(&drawing)));
                    self.wake();
                }
            }
            Some("live") => match self.listener.hear(parcel) {
                Ok(live) => {
                    self.live = Some(live);
                    self.follow();
                }
                Err(why) => self.seen.trouble = Some(why),
            },
            Some("board") => self.meet(&mut parcel),
            Some("gone") => {
                self.seen = Seen::default();
                (self.live, self.listener) = (None, Listener::default());
                self.wake();
            }
            _ => {
                let Some(path) = parcel.head["file"].as_str().map(PathBuf::from) else { return };
                self.changed |= self.watched.iter().any(|watched| path.starts_with(watched));
                control::file::unpack(parcel).into_iter().for_each(|(path, change)| host::memory::apply(path, change));
                self.wake();
            }
        }
    }

    fn follow(&mut self) {
        let Some(live) = &self.live else { return };
        if self.seen.board.as_ref().is_none_or(|board| board.generation != live.generation) {
            return; // it was built again, and what stays the same comes right after this
        }
        let now = self.watcher.look(live);
        if !now.looks_like(&self.seen.now, self.open.as_deref()) {
            self.seen.now = Arc::new(now);
            self.wake();
        }
    }
    /// A board that is new or has been built again.
    fn meet(&mut self, parcel: &mut Parcel) {
        let Some(live) = self.live.clone() else { return };
        let picture = read::<Drawing>(parcel, "drawing").filter(|drawing| !drawing.parts.is_empty());
        let picture = picture.map_or_else(
            || Picture { is_sketch: true, ..Picture::new(&plan::sketch(&live.spec)) },
            |drawing| Picture::new(&drawing),
        );
        let sheets = read::<Schematic>(parcel, "schematic").map(|schematic| Arc::new(schematic::Drawn::new(&schematic)));
        let head = &parcel.head;
        let trouble = head["trouble"].as_str().map(str::to_owned);
        self.watcher = Watcher::new(std::mem::take(&mut self.watcher.ignored));
        let now = Arc::new(self.watcher.look(&live));
        let name = head["name"].as_str().unwrap_or_default();
        let board = trouble.is_none().then(|| {
            let drawn = (Arc::new(picture), sheets);
            Arc::new(Board::new(name, &live, drawn, &head["board"], &head["settings"], &head["controls"]))
        });
        self.seen = Seen { board, now, trouble };
        self.wake();
    }
}

fn read<T: serde::de::DeserializeOwned>(parcel: &mut Parcel, key: &str) -> Option<T> {
    let place = parcel.head[key].take();
    serde_json::from_slice(&parcel.take(&place)?).ok()
}

pub struct Link;

impl Link {
    /// `watched`: files and folders that the window reads again when somebody changes them.
    pub fn new(wake: Wake, watched: Vec<PathBuf>) -> Self {
        state(|state| (state.wake, state.watched) = (Some(wake), watched));
        Self
    }
    pub fn seen(&self) -> Seen {
        state(|state| state.seen.clone())
    }
    /// Which part is looked at closely, so that its counters are news as well.
    pub fn look_at(&self, part: Option<&str>) {
        state(|state| {
            if state.open.as_deref() != part {
                state.open = part.map(str::to_owned);
                state.follow();
            }
        });
    }

    /// Carries out a command. `given` is a table of its arguments.
    pub fn ask(&self, command: &'static str, given: Value) -> Asked {
        debug_assert!(control::commands::find(command).is_some(), "no command {command}");
        tell_files();
        state(|state| {
            let (number, asked) = state.expect();
            state.send(&Parcel::new(json!({ "ask": number, "command": command, "arguments": given })));
            asked
        })
    }
    /// Only for the end, when nobody can wait for an answer.
    pub fn call(&self, command: &'static str, given: Value) -> Answer {
        self.ask(command, given);
        Ok(Value::Null)
    }
    /// The same for what a hand does: in the order in which it happens, and without time passing on the board for the answer.
    pub fn touch(&self, command: &'static str, mut given: Value) -> Asked {
        given["react"] = json!(0);
        self.ask(command, given)
    }

    /// Problems that are not counted from now on.
    pub fn ignore(&self, problems: Vec<Value>) {
        state(|state| {
            state.watcher.ignored = problems;
            state.follow();
        });
    }
    /// The settings may be others than before, also those for boards.
    pub fn suppose(&self) {
        tell_files();
    }
    /// Whether somebody has changed a watched file, once.
    pub fn files_changed(&self) -> bool {
        state(|state| std::mem::take(&mut state.changed))
    }
    /// Gives the visitor a file, or a folder as a zip file.
    pub fn show_in_files(&self, file: &Path) {
        state(|state| state.send(&Parcel::new(json!({ "give": file, "for": "save" }))));
    }
    /// Shows a file in a tab of its own.
    pub fn show_file(&self, file: &Path) {
        state(|state| state.send(&Parcel::new(json!({ "give": file, "for": "show" }))));
    }
    /// Plays a recording.
    pub fn play(&self, file: &Path) {
        state(|state| state.send(&Parcel::new(json!({ "give": file, "for": "play" }))));
    }
    /// Makes something of the drawing of a board file.
    pub fn draw(&self, file: &Path, make: impl FnOnce(&Picture) -> ColorImage + Send + 'static) -> Drawn {
        let drawn = Drawn::default();
        state(|state| {
            state.number += 1;
            state.drawn.insert(state.number, (Box::new(make), drawn.clone()));
            state.send(&Parcel::new(json!({ "draw": state.number, "file": file })));
        });
        drawn
    }

    /// Lets the visitor choose a folder on his computer. It is copied into the page, and the answer is its path there, or nothing.
    pub fn pick_folder(&self, _: PathBuf) -> Asked {
        self.pick_one(true, &[])
    }
    /// The same for a file.
    pub fn pick(&self, _: &'static str, endings: &'static [&'static str]) -> Asked {
        self.pick_one(false, endings)
    }
    /// They come as one folder.
    pub fn pick_several(&self, _: &'static str, endings: &'static [&'static str]) -> Asked {
        self.pick_one(false, endings)
    }
    fn pick_one(&self, folder: bool, endings: &[&str]) -> Asked {
        state(|state| {
            let (number, asked) = state.expect();
            if let Some(page) = &state.page {
                // a browser gives no file besides those that were chosen, and a project is several
                page.pick(number, folder || endings.contains(&"kicad_pro"), endings);
            }
            asked
        })
    }

    pub fn examples(&self) -> Vec<Example> {
        state(|state| state.examples.clone())
    }
    pub fn open_example(&self, name: &str) {
        state(|state| state.page.iter().for_each(|page| page.open_example(name)));
    }
    /// What the visitor has dropped on the page, once: its path, or why it cannot be opened.
    pub fn brought(&self) -> Option<Result<PathBuf, String>> {
        state(|state| state.brought.take())
    }

    pub fn hint(&self) -> Option<String> {
        state(|state| state.hint.clone())
    }
    pub fn forget_hint(&self) {
        state(|state| state.hint = None);
    }
    /// What the visitor should know, once.
    pub fn note(&self) -> Option<String> {
        state(|state| state.note.take())
    }

    pub fn count(&self) -> usize {
        state(|state| usize::from(state.seen.board.is_some()))
    }
    /// Only the simulation knows whether there are any.
    pub fn others(&self, _name: &str) -> Vec<String> {
        Vec::new()
    }
    /// There are no other programs.
    pub fn has(&self, _name: &str) -> bool {
        true
    }
    pub fn boards_changed(&self, _is_wanted: bool) -> bool {
        false
    }
    /// The page is being closed. The simulation keeps by itself what has to be kept.
    pub fn end(&self) {}
}

/// Files that the window has written, settings for example, are there for the simulation before it gets the next order.
fn tell_files() {
    for (path, change) in host::memory::changes(&[Path::new("/home")]) {
        state(|state| state.send(&control::file::pack(&path, change)));
    }
}
