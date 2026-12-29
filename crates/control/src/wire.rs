//! Running boards are found through sockets in a folder of the user, one per board. Over a socket goes one JSON object per
//! line: `{"command": "measure", "arguments": {"at": "+3V3"}}`, answered by `{"result": ...}` or `{"error": "..."}`. After
//! `{"command": "follow"}` the connection only carries the board as it changes: a `Parcel` after its length, again and again.
use crate::parcel::{Listener, Parcel, Teller};
use crate::session::{Live, Session, Watch, on_board};
use host::time::{Duration, Instant};
use project::Known;
pub use project::plain;
use serde_json::{Map, Value, json};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

/// Names a folder of one's own for sessions, apart from all others on this computer.
const SESSIONS: &str = "BOARDSIM_SESSIONS";

static APART: OnceLock<PathBuf> = OnceLock::new();

/// From now on this program neither sees nor shows a board outside of a folder of its own. Every test calls this first: a board
/// that somebody uses on this computer must not make it fail, and it must not touch that board.
pub fn keep_apart() {
    host::sweep_temp();
    APART.get_or_init(|| host::temp_dir().join(format!("boardsim-apart-{}", host::process_id())));
}

/// Only this user can enter it.
fn folder() -> Result<PathBuf, String> {
    let me = host::fs::metadata("/proc/self").map_err(|error| format!("/proc/self: {error}"))?.uid();
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from).filter(|folder| host::fs::is_dir(folder));
    let folder = if cfg!(test) {
        // tests must not depend on the boards that somebody runs on this computer, nor on each other
        host::sweep_temp();
        host::temp_dir().join(format!("boardsim-test-{}-{:?}", host::process_id(), std::thread::current().id()))
    } else if let Some(own) = APART.get().cloned().or_else(|| folder(SESSIONS)) {
        own
    } else {
        folder("XDG_RUNTIME_DIR")
            .map_or_else(|| host::temp_dir().join(format!("boardsim-{me}")), |folder| folder.join("boardsim"))
    };
    let failed = |error: std::io::Error| format!("{}: {error}", folder.display());
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder).map_err(failed)?;
    let own = host::fs::metadata(&folder).map_err(failed)?;
    if own.uid() != me || own.mode() & 0o077 != 0 {
        return Err(format!("{} belongs to somebody else or is open to others", folder.display()));
    }
    Ok(folder)
}

/// The projects of this computer. Tests have a list of their own, so that they never touch the user's.
pub fn known() -> Result<Known, String> {
    let is_apart = cfg!(test) || APART.get().is_some() || std::env::var_os(SESSIONS).is_some();
    if is_apart { Ok(Known::at(&folder()?.join("projects"))) } else { Known::usual() }
}

/// Names of the boards that answer. Sockets left behind by a program that died are removed.
pub fn running() -> Vec<String> {
    let Ok(folder) = folder() else { return Vec::new() };
    let mut names = Vec::new();
    for file in host::fs::read_dir(folder).into_iter().flatten().flatten() {
        let path = file.path();
        let Some(name) = path.file_name().and_then(|name| name.to_str()?.strip_suffix(".sock")).map(str::to_owned) else {
            continue;
        };
        match UnixStream::connect(&path) {
            Ok(_) => names.push(name),
            Err(error) if error.kind() == ErrorKind::ConnectionRefused => clear(&path),
            Err(_) => {}
        }
    }
    names.sort();
    names
}

/// Removes the socket of a program that died. Another board may have taken the name since somebody knocked there in vain: then it stays.
fn clear(path: &Path) {
    static NUMBER: AtomicU64 = AtomicU64::new(0);
    let aside = path.with_extension(format!("{}-{}.gone", host::process_id(), NUMBER.fetch_add(1, Ordering::Relaxed)));
    if std::fs::rename(path, &aside).is_err() {
        return; // somebody else was quicker
    }
    let is_dead = UnixStream::connect(&aside).is_err_and(|error| error.kind() == ErrorKind::ConnectionRefused);
    // a link and not a new name, so that it takes the place of nobody
    if !is_dead {
        let _ = std::fs::hard_link(&aside, path);
    }
    let _ = std::fs::remove_file(&aside);
}

/// The file of a socket. Whoever finds one that nobody listens to any more takes its place. So it has to go while somebody still
/// listens, and only once: afterwards the file of that name may be that of the next board, which nobody could reach without it.
struct Door {
    path: PathBuf,
    is_open: Mutex<bool>,
}
impl Door {
    fn open(path: PathBuf) -> std::io::Result<(Self, UnixListener)> {
        // Its file is there a moment before anybody listens, and whoever knocks in that moment takes it for the socket of a dead program. So it
        // gets its name when somebody does. A file that a dead program has left goes with that.
        let draft = path.with_extension(format!("{}.opening", host::process_id()));
        let _ = std::fs::remove_file(&draft);
        let listener = UnixListener::bind(&draft)?;
        std::fs::rename(&draft, &path)?;
        Ok((Self { path, is_open: Mutex::new(true) }, listener))
    }
    fn is_open(&self) -> bool {
        *self.is_open.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Before the listener goes. Wakes it, if it waits for somebody.
    fn close(&self) {
        let mut is_open = self.is_open.lock().unwrap_or_else(PoisonError::into_inner);
        let aside = self.path.with_extension(format!("{}.closing", host::process_id()));
        if std::mem::take(&mut *is_open) && std::fs::rename(&self.path, &aside).is_ok() {
            let _ = UnixStream::connect(&aside);
            let _ = std::fs::remove_file(&aside);
        }
    }
}

/// A board of this program that others can reach. The socket goes when this is dropped or the session ends.
pub struct Served {
    door: Arc<Door>,
    /// Seconds since `started` at the last command.
    used: Arc<AtomicU64>,
    started: Instant,
}

impl Served {
    /// `page` is the address of its page, for those who ask.
    pub fn new(name: &str, session: &Session, page: Option<String>) -> Result<Self, String> {
        let path = folder()?.join(format!("{name}.sock"));
        if UnixStream::connect(&path).is_ok() {
            return Err(format!("a board called {name} is running already"));
        }
        let (door, listener) = Door::open(path.clone()).map_err(|error| format!("{}: {error}", path.display()))?;
        let door = Arc::new(door);
        let (used, started) = (Arc::new(AtomicU64::new(0)), Instant::now());
        let (own_session, own_used, own_door) = (session.clone(), used.clone(), door.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                if own_session.live().ended || !own_door.is_open() {
                    own_door.close();
                    return;
                }
                let (session, used, page) = (own_session.clone(), own_used.clone(), page.clone());
                std::thread::spawn(move || {
                    let _ = answer(stream, &session, page.as_deref(), &used, started); // the client went away
                });
            }
        });
        Ok(Self { door, used, started })
    }
    /// How long nobody has asked anything through the socket.
    pub fn idle(&self) -> Duration {
        self.started.elapsed().saturating_sub(Duration::from_secs(self.used.load(Ordering::Relaxed)))
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        self.door.close();
    }
}

fn answer(stream: UnixStream, session: &Session, page: Option<&str>, used: &AtomicU64, started: Instant) -> std::io::Result<()> {
    let mut output = stream.try_clone()?;
    for line in BufReader::new(stream).lines() {
        let line = line?;
        used.store(started.elapsed().as_secs(), Ordering::Relaxed);
        let request = serde_json::from_str::<Value>(&line);
        if request.as_ref().is_ok_and(|request| request["command"] == "follow") {
            return tell(output, &session.watch(), used, started);
        }
        let result = request.map_err(|error| format!("not JSON: {error}")).and_then(|request| {
            let name = request["command"].as_str().ok_or("no command")?;
            let given = request["arguments"].as_object().cloned().unwrap_or_default();
            if name == "sessions" {
                return Ok(json!({ "board": session.live().spec.name, "page": page, "process": host::process_id() }));
            }
            on_board(session, name, given)
        });
        let reply = match result {
            Ok(result) => json!({ "result": result }),
            Err(error) => json!({ "error": error }),
        };
        writeln!(output, "{reply}")?;
        used.store(started.elapsed().as_secs(), Ordering::Relaxed);
    }
    Ok(())
}

/// Nobody waits longer for a sign of life. It also shows whether there is still somebody who looks.
const SIGN: Duration = Duration::from_secs(1);

/// Tells how the board is until it ends, or until nobody listens any more. Nothing new is an empty message.
fn tell(mut output: UnixStream, watch: &Watch, used: &AtomicU64, started: Instant) -> std::io::Result<()> {
    let mut teller = Teller::default();
    let mut news = Some(watch.live());
    let mut last = 0;
    loop {
        let bytes = news.as_ref().map_or_default(|live| teller.tell(live).pack());
        output.write_all(&(bytes.len() as u32).to_le_bytes())?;
        output.write_all(&bytes)?;
        used.store(started.elapsed().as_secs(), Ordering::Relaxed);
        if let Some(live) = news {
            last = live.sequence;
            if live.ended {
                return Ok(());
            }
        }
        news = watch.next(last, SIGN);
    }
}

/// No board is larger than this. A program that does not know `follow` answers with words, which read as a length are more.
const LARGEST: usize = 1 << 29;

/// The next message about a board. `None` when nothing is new.
fn hear(input: &mut UnixStream, listener: &mut Listener) -> Result<Option<Arc<Live>>, String> {
    const GONE: &str = "the running board has gone";
    let mut length = [0; 4];
    input.read_exact(&mut length).map_err(|_| GONE.to_owned())?;
    let length = u32::from_le_bytes(length) as usize;
    if length > LARGEST {
        return Err("the program that runs this board is of another version: start it again".into());
    }
    let mut bytes = vec![0; length];
    input.read_exact(&mut bytes).map_err(|_| GONE.to_owned())?;
    if bytes.is_empty() { Ok(None) } else { listener.hear(Parcel::unpack(&bytes)?).map(Some) }
}

/// Looks at a board that another program runs. What becomes of it arrives by itself, until it ends there or nobody has the
/// `Watch` any more.
pub fn follow(name: &str) -> Result<Arc<Watch>, String> {
    let remote = Remote::connect(name)?;
    let lost = |error: std::io::Error| format!("{name}: {error}");
    let connection = remote.connection.lock().unwrap_or_else(PoisonError::into_inner);
    let mut input = connection.get_ref().try_clone().map_err(lost)?;
    drop(connection);
    input.set_read_timeout(Some(DOUBT)).map_err(lost)?;
    writeln!(input, "{}", json!({ "command": "follow" })).map_err(lost)?;
    let mut listener = Listener::default();
    let watch = Arc::new(Watch::default());
    let mut last = hear(&mut input, &mut listener)?.unwrap_or_default();
    watch.publish(last.clone());
    let told = Arc::downgrade(&watch);
    let listens = std::thread::Builder::new().name("follow".into()).spawn(move || {
        while !last.ended {
            let news = hear(&mut input, &mut listener);
            let Some(watch) = told.upgrade() else { return };
            match news {
                Ok(None) => {}
                Ok(Some(live)) => {
                    last = live;
                    watch.publish(last.clone());
                }
                // its program has died, or hangs
                Err(_) => {
                    let gone = Live { ended: true, running: false, sequence: last.sequence + 1, ..Live::clone(&last) };
                    return watch.publish(Arc::new(gone));
                }
            }
        }
    });
    listens.map_err(lost)?;
    Ok(watch)
}

/// A board that another program runs.
#[derive(Clone)]
pub struct Remote {
    name: String,
    connection: Arc<Mutex<BufReader<UnixStream>>>,
}

/// A program that is well says at once which board it has.
const PATIENCE: Duration = Duration::from_secs(1);
/// Somebody who waits for a result asks this often whether the other program still lives.
const DOUBT: Duration = Duration::from_secs(5);

impl Remote {
    pub fn connect(name: &str) -> Result<Self, String> {
        let path = folder()?.join(format!("{}.sock", plain(name)));
        let stream = UnixStream::connect(&path).map_err(|_| {
            let others = running();
            let hint = if others.is_empty() { "none is; `load` one".into() } else { format!("there are {}", others.join(", ")) };
            format!("no board called {name} is running; {hint}")
        })?;
        Ok(Self { name: name.into(), connection: Arc::new(Mutex::new(BufReader::new(stream))) })
    }
    /// What the program says about its board, or `None` when it does not answer: it may hang, or be stopped.
    pub fn about(name: &str) -> Option<Value> {
        Self::connect(name).ok()?.ask("sessions", &Map::new(), PATIENCE, || false).ok()
    }
    /// Its program closes the connection when it ends.
    pub fn wait_for_the_end(&self) {
        let mut connection = self.connection.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = connection.get_ref().set_read_timeout(Some(Duration::from_secs(10)));
        let _ = connection.read_line(&mut String::new());
    }
    /// Carries out a command there. It may take long, but not longer than the other program lives.
    pub fn call(&self, name: &str, given: &Map<String, Value>) -> Result<Value, String> {
        self.ask(name, given, DOUBT, || Self::about(&self.name).is_some())
    }
    /// `goes_on` is asked whenever no answer has come for so long.
    fn ask(
        &self,
        name: &str,
        given: &Map<String, Value>,
        patience: Duration,
        goes_on: impl Fn() -> bool,
    ) -> Result<Value, String> {
        const LOST: &str = "the running board has gone";
        let mut connection = self.connection.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = connection.get_ref().set_read_timeout(Some(patience));
        let request = json!({ "command": name, "arguments": given });
        writeln!(connection.get_mut(), "{request}").map_err(|_| LOST.to_owned())?;
        let mut line = Vec::new();
        while !line.ends_with(b"\n") {
            match connection.read_until(b'\n', &mut line) {
                Ok(0) => return Err(LOST.into()),
                Ok(_) => {}
                Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) && goes_on() => {}
                Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Err(format!("the program that runs {} does not answer any more", self.name));
                }
                Err(_) => return Err(LOST.into()),
            }
        }
        let mut reply: Value = serde_json::from_slice(&line).map_err(|error| format!("not understood: {error}"))?;
        match reply["error"].as_str() {
            Some(error) => Err(error.to_owned()),
            None => Ok(reply["result"].take()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    /// "stop" and at once "load": the old program still clears up when the new one is there already.
    #[test]
    fn a_board_that_ends_leaves_the_socket_of_the_next_one() {
        let path = folder().unwrap().join("same.sock");
        let (old, listener) = Door::open(path.clone()).unwrap();
        assert_eq!(running(), ["same"]);
        old.close();
        assert!(running().is_empty() && !path.exists(), "it goes while somebody still listens");
        drop(listener);
        let (new, _listener) = Door::open(path.clone()).unwrap();
        old.close();
        assert_eq!(running(), ["same"], "the new one can be reached");
        new.close();
        assert!(std::fs::read_dir(folder().unwrap()).unwrap().next().is_none(), "nothing stays");
        std::fs::remove_dir_all(folder().unwrap()).unwrap();
    }

    /// Boards go on for hours, and the app may have been installed anew meanwhile.
    #[test]
    fn a_program_that_cannot_be_followed_says_so() {
        let listener = UnixListener::bind(folder().unwrap().join("old.sock")).unwrap();
        let answers = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(stream.try_clone().unwrap()).read_line(&mut line).unwrap();
            writeln!(stream, "{}", json!({ "error": "no command follow" })).unwrap();
            line
        });
        let error = follow("old").err().unwrap();
        assert!(error.contains("is of another version"), "{error}");
        assert!(answers.join().unwrap().contains("follow"));
        std::fs::remove_dir_all(folder().unwrap()).unwrap();
    }

    #[test]
    fn nobody_waits_for_a_program_that_hangs() {
        // the kernel takes connections for it, but it never looks at them
        let _hangs = UnixListener::bind(folder().unwrap().join("hangs.sock")).unwrap();
        let start = Instant::now();
        assert!(running().contains(&"hangs".to_owned()));
        assert_eq!(Remote::about("hangs"), None);
        let error = Remote::connect("hangs").unwrap().call("state", &Map::new()).unwrap_err();
        assert!(error.contains("hangs does not answer any more"), "{error}");
        assert!(start.elapsed() < Duration::from_secs(60), "it gives up in good time, also on a busy computer");
        std::fs::remove_dir_all(folder().unwrap()).unwrap();
    }

    /// Everybody who looks for running boards tidies up behind dead programs. That must not hit a board that is just starting, also where one of
    /// the same name has died.
    #[test]
    fn a_board_that_starts_is_not_taken_for_a_dead_one() {
        let folder = folder().unwrap().join("doors");
        std::fs::create_dir_all(&folder).unwrap();
        let done = AtomicBool::new(false);
        let lost = std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        for number in 0..4 {
                            let path = folder.join(format!("board-{number}.sock"));
                            if UnixStream::connect(&path).is_err_and(|error| error.kind() == ErrorKind::ConnectionRefused) {
                                clear(&path);
                            }
                        }
                    }
                });
            }
            let mut lost = 0;
            for number in 0..2000 {
                let path = folder.join(format!("board-{}.sock", number % 4));
                // the last one of this name has died: its file is there and nobody listens
                drop(UnixListener::bind(&path));
                let (_door, _listener) = Door::open(path.clone()).unwrap();
                std::thread::yield_now();
                let start = Instant::now();
                while UnixStream::connect(&path).is_err() {
                    if start.elapsed() > Duration::from_millis(200) {
                        lost += 1;
                        break;
                    }
                }
            }
            done.store(true, Ordering::Relaxed);
            lost
        });
        assert_eq!(lost, 0, "of 2000 cannot be reached");
        std::fs::remove_dir_all(folder).unwrap();
    }
}
