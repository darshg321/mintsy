//! Everything that projects ask of the operating system, by way of `host`, so that it is the same in a browser.
use host::fs::{self, File, TryLockError};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

pub type Result<T = ()> = std::result::Result<T, String>;

/// An error of the system with the file it is about.
pub fn at(path: &Path) -> impl FnOnce(std::io::Error) -> String {
    move |error| format!("{}: {error}", path.display())
}

/// A whole file or none: written beside its place, and only then moved there. What was there before stays until then.
pub fn write(path: &Path, contents: &[u8]) -> Result {
    let folder = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder).map_err(at(folder))?;
    let new = beside(path);
    let written = File::create(&new).and_then(|mut file| {
        file.write_all(contents)?;
        file.sync_all()
    });
    written.and_then(|()| fs::rename(&new, path)).map_err(|error| {
        let _ = fs::remove_file(&new);
        at(path)(error)
    })
}
/// `.name.PROCESS.new`: other programs may write the same file at the same time, and the last one counts.
fn beside(path: &Path) -> PathBuf {
    path.with_file_name(format!(".{}.{}.new", path.file_name().unwrap_or_default().to_string_lossy(), host::process_id()))
}

pub fn read(path: &Path) -> Option<Vec<u8>> {
    fs::read(path).ok()
}
pub fn read_text(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}
pub fn append(path: &Path, contents: &[u8]) -> Result {
    let folder = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder).map_err(at(folder))?;
    let written = File::options().create(true).append(true).open(path).and_then(|mut file| file.write_all(contents));
    written.map_err(at(path))
}
pub fn remove(path: &Path) -> Result {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => Err(at(path)(error)),
        _ => Ok(()),
    }
}
/// Files and folders of a folder, by name.
pub fn list(folder: &Path) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
    found.sort_unstable();
    found
}
/// What a file or a folder with all in it takes on the disk. Holes of card images do not count.
pub fn bytes(path: &Path) -> u64 {
    let Ok(about) = fs::symlink_metadata(path) else { return 0 };
    if host::fs::is_dir(&about) { list(path).iter().map(|entry| bytes(entry)).sum() } else { fs::space(&about) }
}

/// Copies a folder with all in it. Files with holes keep them.
pub fn copy_folder(from: &Path, to: &Path) -> Result {
    fs::create_dir_all(to).map_err(at(to))?;
    for entry in list(from) {
        let new = to.join(entry.file_name().unwrap_or_default());
        if fs::is_dir(&entry) {
            copy_folder(&entry, &new)?;
        } else {
            copy_file(&entry, &new)?;
        }
    }
    Ok(())
}
pub fn copy_file(from: &Path, to: &Path) -> Result {
    const PIECE: usize = 1 << 16;
    let folder = to.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder).map_err(at(folder))?;
    let mut old = File::open(from).map_err(at(from))?;
    let copied = File::create(beside(to)).and_then(|mut new| {
        let mut piece = vec![0; PIECE];
        let mut place = 0;
        loop {
            let count = old.read(&mut piece)?;
            if count == 0 {
                break;
            }
            if piece[..count].iter().any(|byte| *byte != 0) {
                new.seek(SeekFrom::Start(place))?;
                new.write_all(&piece[..count])?;
            }
            place += count as u64;
        }
        new.set_len(place)?;
        new.sync_all()
    });
    copied.and_then(|()| fs::rename(beside(to), to)).map_err(at(to))
}
/// Moves a folder, by copying it when the new place is on another disk.
pub fn move_folder(from: &Path, to: &Path) -> Result {
    if fs::exists(&to) {
        return Err(format!("{} is there already", to.display()));
    }
    let parent = to.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent).map_err(at(parent))?;
    match fs::rename(from, to) {
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {
            copy_folder(from, to)?;
            fs::remove_dir_all(from).map_err(at(from))
        }
        done => done.map_err(at(from)),
    }
}
/// Puts a folder into a trash of the desktop: "Trash specification" 1.0 of freedesktop.org. Returns where it lies.
pub fn trash(folder: &Path, trash: &Path) -> Result<PathBuf> {
    let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let (files, about) = (trash.join("files"), trash.join("info"));
    fs::create_dir_all(&about).map_err(at(&about))?;
    let free = |number: &u32| {
        let name = if *number == 1 { name.clone() } else { format!("{name}.{number}") };
        (!fs::exists(&files.join(&name)) && !fs::exists(&about.join(format!("{name}.trashinfo")))).then_some(name)
    };
    let name = (1..10_000).find_map(|number| free(&number)).ok_or("the trash is full of boards of this name")?;
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte);
    let path = folder.display().to_string();
    let path: String = path.bytes().map(|b| if is_plain(b) { char::from(b).to_string() } else { format!("%{b:02X}") }).collect();
    let info = format!("[Trash Info]\nPath={path}\nDeletionDate={}\n", now().replace(' ', "T"));
    let note = about.join(format!("{name}.trashinfo"));
    fs::write(&note, info).map_err(at(&note))?;
    move_folder(folder, &files.join(&name)).inspect_err(|_| _ = fs::remove_file(&note))?;
    Ok(files.join(name))
}

/// "2026-12-28 01:15:30", as the clock on the wall shows it.
pub fn now() -> String {
    #[cfg(target_arch = "wasm32")]
    let now = host::time::local();
    #[cfg(not(target_arch = "wasm32"))]
    let now = linux::local_time();
    let [year, month, day, hour, minute, second] = now;
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}")
}

/// Held as long as a board runs. The system lets go of it when the program ends, however it ends.
#[derive(Debug)]
pub struct Lock(#[expect(dead_code, reason = "closing the file lets go")] File);

impl Lock {
    /// `who` is for those who come later. `Err` has what they left there.
    pub fn take(path: &Path, who: &str) -> std::result::Result<Self, Option<String>> {
        let _ = path.parent().map(fs::create_dir_all);
        let mut file = File::options().create(true).truncate(false).read(true).write(true).open(path).map_err(|_| None)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let mut who = String::new();
                let _ = file.read_to_string(&mut who);
                return Err(Some(who));
            }
            Err(TryLockError::Error(_)) => return Err(None),
        }
        let _ = file.set_len(0).and_then(|()| file.write_all(who.as_bytes()));
        Ok(Self(file))
    }
    /// Waits until nobody else has it: for something that is done in a moment.
    pub fn wait(path: &Path) -> Result<Self> {
        let folder = path.parent().unwrap_or(Path::new("."));
        fs::create_dir_all(folder).map_err(at(folder))?;
        let file = File::options().create(true).truncate(false).write(true).open(path).map_err(at(path))?;
        file.lock().map_err(at(path))?;
        Ok(Self(file))
    }
    /// Who holds it.
    pub fn holder(path: &Path) -> Option<String> {
        let mut file = File::open(path).ok()?;
        matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)).then(|| {
            let mut who = String::new();
            let _ = file.read_to_string(&mut who);
            who
        })
    }
}

/// Writes files on a thread of its own, because a disk may take its time and a board must not wait.
#[derive(Debug)]
pub struct Writer {
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
    trouble: Arc<Mutex<Option<String>>>,
}
enum Job {
    Write(PathBuf, Vec<u8>),
    Append(PathBuf, Vec<u8>),
    /// Tells when everything before it is on the disk.
    Tell(Sender<()>),
}

impl Writer {
    pub fn new() -> Self {
        let (jobs, inbox) = mpsc::channel();
        let trouble: Arc<Mutex<Option<String>>> = Arc::default();
        let own = trouble.clone();
        let thread = std::thread::Builder::new().name("disk".into()).spawn(move || work(&inbox, &own)).ok();
        Self { jobs: Some(jobs), thread, trouble }
    }
    fn order(&self, job: Job) {
        // without a thread it is done here
        let Some(Err(refused)) = self.jobs.as_ref().map(|jobs| jobs.send(job)) else { return };
        do_job(refused.0, &self.trouble);
    }
    pub fn write(&self, path: PathBuf, contents: Vec<u8>) {
        self.order(Job::Write(path, contents));
    }
    pub fn append(&self, path: PathBuf, contents: Vec<u8>) {
        self.order(Job::Append(path, contents));
    }
    /// Waits until everything is on the disk.
    pub fn flush(&self) {
        let (tell, done) = mpsc::channel();
        self.order(Job::Tell(tell));
        let _ = done.recv();
    }
    /// Why the last thing could not be written.
    pub fn trouble(&self) -> Option<String> {
        self.trouble.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}
impl Default for Writer {
    fn default() -> Self {
        Self::new()
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        drop(self.jobs.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn work(inbox: &Receiver<Job>, trouble: &Mutex<Option<String>>) {
    while let Ok(job) = inbox.recv() {
        do_job(job, trouble);
    }
}
fn do_job(job: Job, trouble: &Mutex<Option<String>>) {
    let result = match job {
        Job::Write(path, contents) => write(&path, &contents),
        Job::Append(path, contents) => append(&path, &contents),
        Job::Tell(who) => {
            let _ = who.send(());
            return;
        }
    };
    *trouble.lock().unwrap_or_else(PoisonError::into_inner) = result.err();
}
