//! The line between the window and the boards. The window never waits: a board is followed on a thread of its own, and every
//! command is carried out on another one. Nothing else in the app starts threads.
use crate::clock::Instant;
use crate::live::{Board, Now, Watcher};
use crate::picture::Picture;
use crate::plan;
use crate::schematic;
use control::{Desk, Keep, Live, Watch};
use eframe::egui::ColorImage;
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

pub type Answer = Result<Value, String>;
/// Has the window drawn again. Works from any thread.
pub type Wake = Arc<dyn Fn() + Send + Sync>;

/// Between two looks for a board while there is none.
const LOOK: Duration = Duration::from_millis(100);
/// The longest wait for news from a paused board.
const PATIENCE: Duration = Duration::from_millis(250);

/// A command on its way.
#[derive(Debug, Clone, Default)]
pub struct Asked(Arc<Mutex<Option<Answer>>>);

impl Asked {
    /// The answer, once.
    pub fn take(&self) -> Option<Answer> {
        lock(&self.0).take()
    }
    pub fn is_there(&self) -> bool {
        lock(&self.0).is_some()
    }
}

/// A small picture that is being made.
#[derive(Debug, Clone, Default)]
pub struct Drawn(Arc<Mutex<Option<ColorImage>>>);

impl Drawn {
    /// The picture, once.
    pub fn take(&self) -> Option<ColorImage> {
        lock(&self.0).take()
    }
}
type Job = Box<dyn FnOnce() + Send>;

struct Errand {
    command: &'static str,
    given: Map<String, Value>,
    asked: Asked,
}

/// What the thread that follows the board has seen last.
#[derive(Debug, Default, Clone)]
pub struct Seen {
    pub board: Option<Arc<Board>>,
    pub now: Arc<Now>,
    /// Why the board cannot be shown.
    pub trouble: Option<String>,
}

pub struct Link {
    desk: Arc<Desk>,
    seen: Arc<Mutex<Seen>>,
    /// The part that is shown with all its numbers.
    open: Arc<Mutex<Option<String>>>,
    hands: Sender<Errand>,
    /// Small pictures, one after the other.
    pictures: Sender<Job>,
    wake: Wake,
    end: Arc<AtomicBool>,
    /// A watched file is another one than before.
    changed: Arc<AtomicBool>,
    boards: Arc<Boards>,
    ignored: Arc<Mutex<Option<Vec<Value>>>>,
}

/// Which boards run on this computer, whoever started them. Only looked for while somebody wants to know.
#[derive(Debug, Default)]
struct Boards {
    is_wanted: AtomicBool,
    /// Others than before.
    changed: AtomicBool,
}

/// What `control` says while something takes long, like "Working out the copper of the board, 40 %".
static WORK: Mutex<String> = Mutex::new(String::new());
/// The words, and how much of it is done if they say so.
pub fn work() -> Option<(String, Option<f32>)> {
    let says = lock(&WORK).clone();
    let done = says.strip_suffix('%').and_then(|says| says.trim_end().rsplit(' ').next()?.parse::<f32>().ok());
    (!says.is_empty()).then_some((says, done.map(|percent| percent / 100.0)))
}
/// Nobody wants to wait for it: the board goes on without.
pub fn skip_work() {
    control::progress::skip();
}
/// Something new begins.
pub fn forget_work() {
    lock(&WORK).clear();
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}
fn table(given: Value) -> Map<String, Value> {
    if let Value::Object(table) = given { table } else { Map::new() }
}

impl Link {
    /// `watched`: files and folders that the window reads again when somebody changes them.
    pub fn new(wake: Wake, watched: Vec<PathBuf>) -> Self {
        control::progress::listen(|text| text.clone_into(&mut lock(&WORK)));
        let desk = Desk::new(Keep::Here, None);
        desk.compile_models(); // the start page shows how far it is
        let (hands, errands) = mpsc::channel::<Errand>();
        let (pictures, jobs) = mpsc::channel::<Job>();
        spawn("pictures", move || jobs.into_iter().for_each(|job| job()));
        let link = Self {
            desk: desk.clone(),
            seen: Arc::default(),
            open: Arc::default(),
            hands,
            pictures,
            wake: wake.clone(),
            end: Arc::default(),
            changed: Arc::default(),
            boards: Arc::default(),
            ignored: Arc::default(),
        };
        // one after the other: a button is never let go before it was pressed
        spawn("hands", {
            let (desk, wake) = (desk.clone(), wake.clone());
            move || {
                for errand in errands {
                    *lock(&errand.asked.0) = Some(desk.call(errand.command, errand.given));
                    wake();
                }
            }
        });
        let files = Files { stamps: stamps(&watched), watched, looked: Instant::now(), changed: link.changed.clone() };
        let runs = Runs { boards: link.boards.clone(), names: Vec::new(), looked: Instant::now() };
        let (seen, open, end) = (link.seen.clone(), link.open.clone(), link.end.clone());
        let ignored = link.ignored.clone();
        let mut follower = Follower { desk, seen, open, wake, end, drawn: None, sheets: None, files, runs, ignored };
        spawn("follower", move || follower.run());
        link
    }

    pub fn seen(&self) -> Seen {
        lock(&self.seen).clone()
    }
    /// Which part is looked at closely, so that its counters are news as well.
    pub fn look_at(&self, part: Option<&str>) {
        let mut open = lock(&self.open);
        if open.as_deref() != part {
            *open = part.map(str::to_owned);
        }
    }

    /// Carries out a command. `given` is a table of its arguments.
    pub fn ask(&self, command: &'static str, given: Value) -> Asked {
        debug_assert!(control::commands::find(command).is_some(), "no command {command}");
        let asked = Asked::default();
        let (desk, wake, answer) = (self.desk.clone(), self.wake.clone(), asked.clone());
        spawn("command", move || {
            *lock(&answer.0) = Some(desk.call(command, table(given)));
            wake();
        });
        asked
    }
    /// Carries out a command while the caller waits. Only for the end, when there is no window any more.
    pub fn call(&self, command: &'static str, given: Value) -> Answer {
        self.desk.call(command, table(given))
    }
    /// The same for what a hand does: in the order in which it happens, and without time passing on the board for the answer.
    pub fn touch(&self, command: &'static str, mut given: Value) -> Asked {
        given["react"] = json!(0);
        let asked = Asked::default();
        let _ = self.hands.send(Errand { command, given: table(given), asked: asked.clone() });
        asked
    }

    /// Problems that are not counted from now on.
    pub fn ignore(&self, problems: Vec<Value>) {
        *lock(&self.ignored) = Some(problems);
    }
    /// The settings may be others than before, also those for boards.
    pub fn suppose(&self) {
        self.desk.suppose();
    }
    /// Whether somebody has changed a watched file, once.
    pub fn files_changed(&self) -> bool {
        self.changed.swap(false, Ordering::Relaxed)
    }
    /// Somebody looks at a list of boards and wants to hear when another one runs. Returns whether that is so, once.
    pub fn boards_changed(&self, is_wanted: bool) -> bool {
        self.boards.is_wanted.store(is_wanted, Ordering::Relaxed);
        self.boards.changed.swap(false, Ordering::Relaxed)
    }
    /// Opens the folder of a file with the program that the system has for folders.
    pub fn show_in_files(&self, file: &Path) {
        let folder = if file.is_dir() { file } else { file.parent().unwrap_or(file) }.to_owned();
        spawn("files", move || {
            // without one there is nothing to show; the path is in the settings as well
            let _ = std::process::Command::new("xdg-open").arg(folder).status();
        });
    }

    /// Opens a file with the program that the system has for it.
    pub fn show_file(&self, file: &Path) {
        let file = file.to_owned();
        spawn("files", move || _ = std::process::Command::new("xdg-open").arg(file).status());
    }
    /// Makes something of the drawing of a board file.
    pub fn draw(&self, file: &Path, make: impl FnOnce(&Picture) -> ColorImage + Send + 'static) -> Drawn {
        let drawn = Drawn::default();
        let (file, wake, answer) = (file.to_owned(), self.wake.clone(), drawn.clone());
        let _ = self.pictures.send(Box::new(move || {
            // without one there is only its name in the list
            let Ok(drawing) = kicad::draw(&file) else { return };
            *lock(&answer.0) = Some(make(&Picture::new(&drawing)));
            wake();
        }));
        drawn
    }

    /// Lets somebody choose a folder with the dialog of the system. The answer is its path, or nothing.
    pub fn pick_folder(&self, start: PathBuf) -> Asked {
        self.dialog(move || rfd::FileDialog::new().set_directory(start).pick_folder())
    }
    /// Lets somebody choose a file with the dialog of the system. The answer is its path, or nothing.
    pub fn pick(&self, what: &'static str, endings: &'static [&'static str]) -> Asked {
        self.dialog(move || rfd::FileDialog::new().add_filter(what, endings).pick_file())
    }
    /// The same for several files at once.
    pub fn pick_several(&self, what: &'static str, endings: &'static [&'static str]) -> Asked {
        self.dialog(move || rfd::FileDialog::new().add_filter(what, endings).pick_files())
    }
    fn dialog<T: serde::Serialize>(&self, ask: impl FnOnce() -> Option<T> + Send + 'static) -> Asked {
        let asked = Asked::default();
        let (wake, answer) = (self.wake.clone(), asked.clone());
        spawn("dialog", move || {
            let file = ask();
            *lock(&answer.0) = Some(Ok(json!(file)));
            wake();
        });
        asked
    }

    /// Waits on a thread of its own until somebody wants the program to end, as with Ctrl-C.
    pub fn watch(end: &'static AtomicBool, does: impl FnOnce() + Send + 'static) {
        spawn("end", move || {
            while !end.load(Ordering::Relaxed) {
                std::thread::sleep(PATIENCE);
            }
            does();
        });
    }

    /// Boards that run in this program.
    pub fn count(&self) -> usize {
        self.desk.count()
    }

    pub fn others(&self, name: &str) -> Vec<String> {
        self.desk.others(name)
    }
    /// Whether the board of this name runs in this program, and not in a terminal or an agent.
    pub fn has(&self, name: &str) -> bool {
        self.desk.has(name)
    }

    /// Switches the boards of this program off, and waits until their USB devices have left the computer.
    pub fn end(&self) {
        self.end.store(true, Ordering::Relaxed);
        self.desk.end();
    }
}

fn spawn(name: &str, does: impl FnOnce() + Send + 'static) {
    // a computer that has no thread left for this has worse problems than a command without an answer
    let _ = std::thread::Builder::new().name(name.into()).spawn(does);
}

/// File and variant of a schematic, when each of its files was saved, and its drawing.
type Sheets = ((PathBuf, Option<String>), Vec<(PathBuf, Option<SystemTime>)>, Arc<schematic::Drawn>);

/// What a drawing was made from: the file, when it was saved, and the parts of modules on it.
type Shown = (PathBuf, Option<SystemTime>, Vec<kicad::Placed>);

struct Follower {
    desk: Arc<Desk>,
    seen: Arc<Mutex<Seen>>,
    open: Arc<Mutex<Option<String>>>,
    wake: Wake,
    end: Arc<AtomicBool>,
    /// The last picture with the file it shows, and when that was saved.
    drawn: Option<(Shown, Arc<Picture>)>,
    /// The same for the schematic, which is several files.
    sheets: Option<Sheets>,
    files: Files,
    runs: Runs,
    /// A new list of problems that are not counted.
    ignored: Arc<Mutex<Option<Vec<Value>>>>,
}

/// Files that somebody may change with another program.
struct Files {
    watched: Vec<PathBuf>,
    stamps: Vec<Option<SystemTime>>,
    looked: Instant,
    changed: Arc<AtomicBool>,
}
/// Between two looks at the files.
const FILES_EVERY: Duration = Duration::from_secs(1);

/// When each was saved, and everything in it if it is a folder.
fn stamps(watched: &[PathBuf]) -> Vec<Option<SystemTime>> {
    let when = |file: &Path| std::fs::metadata(file).and_then(|meta| meta.modified()).ok();
    let inside = |folder: &PathBuf| {
        let mut files: Vec<PathBuf> =
            std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
        files.sort_unstable();
        files
    };
    watched.iter().flat_map(|file| std::iter::once(file.clone()).chain(inside(file))).map(|file| when(&file)).collect()
}
impl Files {
    fn look(&mut self, wake: &Wake) {
        if self.looked.elapsed() < FILES_EVERY {
            return;
        }
        self.looked = Instant::now();
        let stamps = stamps(&self.watched);
        if stamps != self.stamps {
            self.stamps = stamps;
            self.changed.store(true, Ordering::Relaxed);
            wake();
        }
    }
}

/// Looks which boards run.
struct Runs {
    boards: Arc<Boards>,
    names: Vec<String>,
    looked: Instant,
}
impl Runs {
    fn look(&mut self, wake: &Wake) {
        const EVERY: Duration = Duration::from_millis(500);
        if !self.boards.is_wanted.load(Ordering::Relaxed) || self.looked.elapsed() < EVERY {
            return;
        }
        self.looked = Instant::now();
        let names = control::running();
        if names != self.names {
            self.names = names;
            self.boards.changed.store(true, Ordering::Relaxed);
            wake();
        }
    }
}

impl Follower {
    fn run(&mut self) {
        let mut watcher = Watcher::default();
        let mut last = 0;
        let mut watched: Option<Arc<Watch>> = None;
        while !self.end.load(Ordering::Relaxed) {
            self.files.look(&self.wake);
            self.runs.look(&self.wake);
            let Some((name, watch)) = self.desk.watch().filter(|(_, watch)| !watch.live().ended) else {
                if std::mem::take(&mut *lock(&self.seen)).board.is_some() {
                    (self.wake)();
                }
                std::thread::sleep(LOOK);
                continue;
            };
            let live = watch.live();
            // another board can have the name of the last one
            let is_same = watched.replace(watch.clone()).is_some_and(|old| Arc::ptr_eq(&old, &watch));
            let shown = lock(&self.seen).board.clone();
            if shown.filter(|_| is_same).is_some_and(|board| board.name == name && board.generation == live.generation) {
                let news = lock(&self.ignored).take();
                let is_new = news.is_some();
                watcher.ignored = news.unwrap_or(std::mem::take(&mut watcher.ignored));
                if is_new {
                    self.follow(&mut watcher, &live);
                }
                let Some(live) = watch.next(last, PATIENCE) else { continue };
                last = live.sequence;
                self.follow(&mut watcher, &live);
                continue;
            }
            watcher = Watcher::new(std::mem::take(&mut watcher.ignored));
            last = live.sequence;
            let now = Arc::new(watcher.look(&live));
            let (board, trouble) = match self.meet(&name, &live) {
                Ok(board) => (Some(Arc::new(board)), None),
                Err(trouble) => (None, Some(trouble)),
            };
            let failed = board.is_none();
            *lock(&self.seen) = Seen { board, now, trouble };
            (self.wake)();
            if failed {
                std::thread::sleep(LOOK);
            }
        }
    }

    fn follow(&self, watcher: &mut Watcher, live: &Live) {
        let mut seen = lock(&self.seen);
        if seen.board.as_ref().is_none_or(|board| board.generation != live.generation) {
            return; // built again meanwhile, so its nets and parts may be others
        }
        let now = watcher.look(live);
        let open = lock(&self.open).clone();
        let is_news = !now.looks_like(&seen.now, open.as_deref());
        if is_news {
            seen.now = Arc::new(now);
            drop(seen);
            (self.wake)();
        }
    }

    /// Asks everything about a board that is new or has been built again.
    fn meet(&mut self, name: &str, live: &Live) -> Result<Board, String> {
        let ask = |command: &str| self.desk.call(command, Map::new());
        let (about, settings, controls) = (ask("board")?, ask("settings")?, ask("controls")?);
        let picture = self.picture(&live.drawn).unwrap_or_else(|| {
            let sketch = Picture::new(&plan::sketch(&live.spec));
            Arc::new(Picture { is_sketch: true, ..sketch })
        });
        let schematic = self.schematic(&live.drawn);
        let board = Board::new(name, live, (picture, schematic), &about, &settings, &controls);
        Ok(Board { is_elsewhere: !self.desk.has(name), ..board })
    }

    /// `None` when there is no schematic, or none that can be read.
    fn schematic(&mut self, files: &control::Drawn) -> Option<Arc<schematic::Drawn>> {
        let when = |file: &PathBuf| std::fs::metadata(file).and_then(|meta| meta.modified()).ok();
        let key = (files.schematic.clone(), files.variant.clone());
        if let Some((known, saved, drawn)) = &self.sheets
            && *known == key
            && saved.iter().all(|(file, saved)| when(file) == *saved)
        {
            return Some(drawn.clone());
        }
        let drawing = kicad::draw_schematic(&key.0, key.1.as_deref()).ok()?;
        let saved = drawing.files.iter().map(|file| (file.clone(), when(file))).collect();
        let drawn = Arc::new(schematic::Drawn::new(&drawing));
        self.sheets = Some((key, saved, drawn.clone()));
        Some(drawn)
    }

    /// `None` when there is no board file.
    fn picture(&mut self, files: &control::Drawn) -> Option<Arc<Picture>> {
        let saved = std::fs::metadata(&files.pcb).ok()?.modified().ok();
        let shown = (files.pcb.clone(), saved, files.inner.clone());
        if let Some((_, picture)) = self.drawn.as_ref().filter(|(old, _)| *old == shown) {
            return Some(picture.clone());
        }
        let mut drawing = kicad::draw(&files.pcb).ok()?;
        drawing.add_inner(&files.inner);
        if drawing.parts.is_empty() {
            return None;
        }
        let picture = Arc::new(Picture::new(&drawing));
        self.drawn = Some((shown, picture.clone()));
        Some(picture)
    }
}
