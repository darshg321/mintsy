//! A tree of files in memory, with the functions of `std::fs` that this program uses. One tree for the whole program, as there
//! is one on a computer. It notes what was written, so that somebody can carry it to a place that lasts.
use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{Error, ErrorKind, Read, Result, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use std::time::SystemTime;
#[cfg(target_arch = "wasm32")]
use web_time::SystemTime;

/// Files are kept in pieces: the image of a memory card has gigabytes of nothing, and when a program writes one sector of a
/// flash chip only that piece has to be saved again.
pub const PIECE: usize = 1 << 16;

type Bytes = Cow<'static, [u8]>;

/// What a file holds. An open file has it too, also when its name goes to another one.
struct Contents {
    length: u64,
    /// By number. What is missing, or missing at the end of one, is zero.
    pieces: BTreeMap<u32, Bytes>,
    saved: SystemTime,
    /// Held by an open file.
    locked: bool,
}
type Shared = Arc<Mutex<Contents>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Contents {
    fn new(bytes: Bytes, saved: SystemTime) -> Self {
        let length = bytes.len() as u64;
        let pieces = match bytes {
            Cow::Borrowed(bytes) => bytes.chunks(PIECE).map(Cow::Borrowed).collect::<Vec<Bytes>>(),
            Cow::Owned(bytes) if bytes.len() <= PIECE => vec![Cow::Owned(bytes)],
            Cow::Owned(bytes) => bytes.chunks(PIECE).map(|piece| Cow::Owned(piece.to_vec())).collect(),
        };
        Self { length, pieces: (0..).zip(pieces).collect(), saved, locked: false }
    }
    /// Up to the end of the file; the number of bytes that were there.
    fn read(&self, at: u64, into: &mut [u8]) -> usize {
        let count = self.length.saturating_sub(at).min(into.len() as u64) as usize;
        let mut done = 0;
        while done < count {
            let here = at + done as u64;
            let (number, inside) = ((here / PIECE as u64) as u32, (here % PIECE as u64) as usize);
            let part = &mut into[done..count.min(done + PIECE - inside)];
            part.fill(0);
            if let Some(there) = self.pieces.get(&number).and_then(|piece| piece.get(inside..)) {
                let common = there.len().min(part.len());
                part[..common].copy_from_slice(&there[..common]);
            }
            done += part.len();
        }
        count
    }
    /// Which pieces are others now.
    fn write(&mut self, at: u64, bytes: &[u8]) -> std::ops::Range<u32> {
        let mut done = 0;
        while done < bytes.len() {
            let here = at + done as u64;
            let (number, inside) = ((here / PIECE as u64) as u32, (here % PIECE as u64) as usize);
            let part = &bytes[done..bytes.len().min(done + PIECE - inside)];
            let piece = self.pieces.entry(number).or_default().to_mut();
            if piece.len() < inside + part.len() {
                piece.resize(inside + part.len(), 0);
            }
            piece[inside..inside + part.len()].copy_from_slice(part);
            done += part.len();
        }
        self.length = self.length.max(at + bytes.len() as u64);
        self.saved = SystemTime::now();
        (at / PIECE as u64) as u32..(at + bytes.len() as u64).div_ceil(PIECE as u64) as u32
    }
    fn set_length(&mut self, length: u64) {
        let (last, rest) = ((length / PIECE as u64) as u32, (length % PIECE as u64) as usize);
        self.pieces.retain(|number, _| *number < last || (*number == last && rest > 0));
        if let Some(piece) = self.pieces.get_mut(&last).filter(|piece| piece.len() > rest) {
            piece.to_mut().truncate(rest);
        }
        (self.length, self.saved) = (length, SystemTime::now());
    }
}

#[derive(Clone)]
enum Node {
    Folder(SystemTime),
    File(Shared),
}

/// Which parts of a file are others than the storage has.
#[derive(Default)]
struct News {
    all: bool,
    pieces: BTreeSet<u32>,
}

struct Tree {
    /// By absolute path. A path sorts right before everything that lies in it.
    entries: BTreeMap<PathBuf, Node>,
    /// Written, moved or deleted since somebody asked.
    changed: BTreeMap<PathBuf, News>,
}

static TREE: Mutex<Tree> = Mutex::new(Tree { entries: BTreeMap::new(), changed: BTreeMap::new() });

fn tree() -> MutexGuard<'static, Tree> {
    lock(&TREE)
}

/// Without `.` and `..`, from the root: there is no current folder in a browser.
fn plain(path: &Path) -> PathBuf {
    let mut plain = PathBuf::from("/");
    for part in path.components() {
        match part {
            Component::Normal(name) => plain.push(name),
            Component::ParentDir => _ = plain.pop(),
            _ => {}
        }
    }
    plain
}

impl Tree {
    fn find(&self, path: &Path) -> Result<&Node> {
        let found = self.entries.get(path);
        found.ok_or_else(|| match path.ancestors().skip(1).find_map(|above| self.entries.get(above)) {
            Some(Node::File(_)) => Error::from(ErrorKind::NotADirectory),
            _ => Error::from(ErrorKind::NotFound),
        })
    }
    fn file(&self, path: &Path) -> Result<&Shared> {
        match self.find(path)? {
            Node::File(contents) => Ok(contents),
            Node::Folder(_) => Err(ErrorKind::IsADirectory.into()),
        }
    }
    fn put(&mut self, path: PathBuf, node: Node) {
        self.changed.entry(path.clone()).or_default().all = true;
        self.entries.insert(path, node);
    }
    fn folder(&mut self, path: &Path) -> Result<()> {
        let above: Vec<&Path> = path.ancestors().filter(|folder| folder.parent().is_some()).collect();
        for folder in above.into_iter().rev() {
            match self.entries.get(folder) {
                Some(Node::Folder(_)) => {}
                Some(Node::File(_)) if folder == path => return Err(ErrorKind::AlreadyExists.into()),
                Some(Node::File(_)) => return Err(ErrorKind::NotADirectory.into()),
                None => self.put(folder.to_owned(), Node::Folder(SystemTime::now())),
            }
        }
        Ok(())
    }
    /// Whether a file can be made here.
    fn has_place(&self, path: &Path) -> Result<()> {
        let folder = path.parent().ok_or(ErrorKind::IsADirectory)?;
        if folder.parent().is_some() && matches!(self.find(folder)?, Node::File(_)) {
            return Err(ErrorKind::NotADirectory.into());
        }
        Ok(())
    }
    /// The file at this path, empty, a new one if there is none.
    fn create(&mut self, path: &Path) -> Result<Shared> {
        self.has_place(path)?;
        let contents = match self.entries.get(path) {
            Some(Node::Folder(_)) => return Err(ErrorKind::IsADirectory.into()),
            Some(Node::File(contents)) => {
                lock(contents).set_length(0);
                contents.clone()
            }
            None => Arc::new(Mutex::new(Contents::new(Bytes::default(), SystemTime::now()))),
        };
        self.put(path.to_owned(), Node::File(contents.clone()));
        Ok(contents)
    }
    /// This path and everything in it.
    fn below(&self, path: &Path) -> Vec<PathBuf> {
        let from_here = self.entries.range(path.to_owned()..);
        from_here.map(|(path, _)| path).take_while(|inside| inside.starts_with(path)).cloned().collect()
    }
    fn remove(&mut self, path: &Path) {
        for gone in self.below(path) {
            self.entries.remove(&gone);
            self.changed.entry(gone).or_default().all = true;
        }
    }
}

pub fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    let contents = tree().file(&plain(path.as_ref()))?.clone();
    let contents = lock(&contents);
    let length = usize::try_from(contents.length).map_err(|_| ErrorKind::OutOfMemory)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(length).map_err(|_| ErrorKind::OutOfMemory)?;
    bytes.resize(length, 0);
    contents.read(0, &mut bytes);
    Ok(bytes)
}
pub fn read_to_string(path: impl AsRef<Path>) -> Result<String> {
    String::from_utf8(read(path)?).map_err(|_| Error::new(ErrorKind::InvalidData, "stream did not contain valid UTF-8"))
}
pub fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> Result<()> {
    let file = tree().create(&plain(path.as_ref()))?;
    lock(&file).write(0, contents.as_ref());
    Ok(())
}
pub fn create_dir_all(path: impl AsRef<Path>) -> Result<()> {
    tree().folder(&plain(path.as_ref()))
}
pub fn create_dir(path: impl AsRef<Path>) -> Result<()> {
    let path = plain(path.as_ref());
    let mut tree = tree();
    tree.has_place(&path)?;
    if tree.entries.contains_key(&path) {
        return Err(ErrorKind::AlreadyExists.into());
    }
    tree.folder(&path)
}
pub fn copy(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<u64> {
    let bytes = read(from)?;
    write(to, &bytes)?;
    Ok(bytes.len() as u64)
}
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<()> {
    let (from, to) = (plain(from.as_ref()), plain(to.as_ref()));
    let mut tree = tree();
    let is_folder = matches!(tree.find(&from)?, Node::Folder(_));
    if from == to {
        return Ok(());
    }
    if to.starts_with(&from) {
        return Err(ErrorKind::InvalidInput.into());
    }
    if let Some(folder) = to.parent().filter(|folder| folder.parent().is_some()) {
        tree.find(folder)?;
    }
    match tree.entries.get(&to) {
        Some(Node::Folder(_)) if !is_folder => return Err(ErrorKind::IsADirectory.into()),
        Some(Node::Folder(_)) if tree.below(&to).len() > 1 => return Err(ErrorKind::DirectoryNotEmpty.into()),
        Some(Node::File(_)) if is_folder => return Err(ErrorKind::NotADirectory.into()),
        _ => {}
    }
    for path in tree.below(&from) {
        let Some(entry) = tree.entries.remove(&path) else { continue };
        let inside = path.strip_prefix(&from).unwrap_or(Path::new("")).to_owned();
        let new = if inside.as_os_str().is_empty() { to.clone() } else { to.join(inside) };
        tree.changed.entry(path).or_default().all = true;
        tree.put(new, entry);
    }
    Ok(())
}
pub fn remove_file(path: impl AsRef<Path>) -> Result<()> {
    let path = plain(path.as_ref());
    let mut tree = tree();
    match tree.find(&path)? {
        Node::File(_) => tree.remove(&path),
        Node::Folder(_) => return Err(ErrorKind::IsADirectory.into()),
    }
    Ok(())
}
/// Only an empty one.
pub fn remove_dir(path: impl AsRef<Path>) -> Result<()> {
    if read_dir(&path)?.next().is_some() {
        return Err(ErrorKind::DirectoryNotEmpty.into());
    }
    remove_dir_all(path)
}
pub fn remove_dir_all(path: impl AsRef<Path>) -> Result<()> {
    let path = plain(path.as_ref());
    let mut tree = tree();
    match tree.find(&path)? {
        Node::Folder(_) => tree.remove(&path),
        Node::File(_) => return Err(ErrorKind::NotADirectory.into()),
    }
    Ok(())
}

pub fn exists(path: impl AsRef<Path>) -> bool {
    metadata(path).is_ok()
}
pub fn is_file(path: impl AsRef<Path>) -> bool {
    metadata(path).is_ok_and(|meta| meta.is_file())
}
pub fn is_dir(path: impl AsRef<Path>) -> bool {
    metadata(path).is_ok_and(|meta| meta.is_dir())
}
/// There are no links here.
pub fn symlink_metadata(path: impl AsRef<Path>) -> Result<Metadata> {
    metadata(path)
}
/// What it takes, without the holes.
pub fn space(about: &Metadata) -> u64 {
    about.space
}
/// There are no links here, so this is `absolute` for what exists.
pub fn canonicalize(path: impl AsRef<Path>) -> Result<PathBuf> {
    let path = plain(path.as_ref());
    metadata(&path).map(|_| path)
}
pub fn absolute(path: impl AsRef<Path>) -> Result<PathBuf> {
    match path.as_ref() {
        path if path.as_os_str().is_empty() => Err(ErrorKind::InvalidInput.into()),
        path => Ok(plain(path)),
    }
}

#[derive(Debug, Clone)]
pub struct Metadata {
    size: Option<u64>,
    space: u64,
    saved: SystemTime,
}
#[derive(Debug, Clone, Copy)]
pub struct FileType(bool);

impl FileType {
    pub fn is_dir(self) -> bool {
        self.0
    }
    pub fn is_file(self) -> bool {
        !self.0
    }
}
impl Metadata {
    pub fn len(&self) -> u64 {
        self.size.unwrap_or(0)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn is_file(&self) -> bool {
        self.size.is_some()
    }
    pub fn is_dir(&self) -> bool {
        self.size.is_none()
    }
    pub fn modified(&self) -> Result<SystemTime> {
        Ok(self.saved)
    }
}

fn about(contents: &Contents) -> Metadata {
    Metadata {
        size: Some(contents.length),
        space: contents.pieces.values().map(|piece| piece.len() as u64).sum(),
        saved: contents.saved,
    }
}

pub fn metadata(path: impl AsRef<Path>) -> Result<Metadata> {
    let path = plain(path.as_ref());
    if path.parent().is_none() {
        return Ok(Metadata { size: None, space: 0, saved: SystemTime::UNIX_EPOCH });
    }
    let tree = tree();
    Ok(match tree.find(&path)? {
        Node::File(contents) => about(&lock(contents)),
        Node::Folder(saved) => Metadata { size: None, space: 0, saved: *saved },
    })
}

#[derive(Debug)]
pub struct DirEntry {
    path: PathBuf,
    is_folder: bool,
}
pub type ReadDir = std::vec::IntoIter<Result<DirEntry>>;

impl DirEntry {
    pub fn path(&self) -> PathBuf {
        self.path.clone()
    }
    pub fn file_name(&self) -> OsString {
        self.path.file_name().unwrap_or_default().to_owned()
    }
    pub fn file_type(&self) -> Result<FileType> {
        Ok(FileType(self.is_folder))
    }
    pub fn metadata(&self) -> Result<Metadata> {
        metadata(&self.path)
    }
}

/// Sorted, unlike those of a computer.
pub fn read_dir(path: impl AsRef<Path>) -> Result<ReadDir> {
    let folder = plain(path.as_ref());
    let tree = tree();
    if folder.parent().is_some() && matches!(tree.find(&folder)?, Node::File(_)) {
        return Err(ErrorKind::NotADirectory.into());
    }
    let mut inside = Vec::new();
    for (path, node) in tree.entries.range(folder.clone()..).take_while(|(path, _)| path.starts_with(&folder)) {
        if path.parent() == Some(&folder) {
            inside.push(Ok(DirEntry { path: path.clone(), is_folder: matches!(node, Node::Folder(_)) }));
        }
    }
    Ok(inside.into_iter())
}

/// An open file.
pub struct File {
    path: PathBuf,
    contents: Shared,
    at: u64,
    appends: bool,
    /// Whether this one holds the lock.
    holds: Cell<bool>,
}
/// Why a file could not be locked.
#[derive(Debug)]
pub enum TryLockError {
    WouldBlock,
    Error(Error),
}
impl Drop for File {
    fn drop(&mut self) {
        if self.holds.get() {
            lock(&self.contents).locked = false;
        }
    }
}
impl File {
    fn new(path: PathBuf, contents: Shared) -> Self {
        Self { path, contents, at: 0, appends: false, holds: Cell::new(false) }
    }
    pub fn options() -> OpenOptions {
        OpenOptions::new()
    }
    pub fn try_lock(&self) -> std::result::Result<(), TryLockError> {
        let mut contents = lock(&self.contents);
        if contents.locked && !self.holds.get() {
            return Err(TryLockError::WouldBlock);
        }
        contents.locked = true;
        self.holds.set(true);
        Ok(())
    }
    /// Only the program itself has this file, so nobody who reads does so at the same time as another.
    pub fn try_lock_shared(&self) -> std::result::Result<(), TryLockError> {
        self.try_lock()
    }
    /// Nobody else could let go of it meanwhile, so there is nothing to wait for.
    pub fn lock(&self) -> Result<()> {
        self.try_lock().map_err(|_| ErrorKind::WouldBlock.into())
    }
    pub fn create(path: impl AsRef<Path>) -> Result<Self> {
        let path = plain(path.as_ref());
        let contents = tree().create(&path)?;
        Ok(Self::new(path, contents))
    }
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = plain(path.as_ref());
        let contents = tree().file(&path)?.clone();
        Ok(Self::new(path, contents))
    }
    pub fn metadata(&self) -> Result<Metadata> {
        Ok(about(&lock(&self.contents)))
    }
    pub fn set_len(&self, length: u64) -> Result<()> {
        lock(&self.contents).set_length(length);
        self.note(|news| news.all = true);
        Ok(())
    }
    /// It is in memory; whoever carries it to the storage does that by himself.
    pub fn sync_all(&self) -> Result<()> {
        Ok(())
    }
    fn note(&self, does: impl FnOnce(&mut News)) {
        let mut tree = tree();
        // it may have been deleted or replaced while it was open
        if matches!(tree.entries.get(&self.path), Some(Node::File(there)) if Arc::ptr_eq(there, &self.contents)) {
            does(tree.changed.entry(self.path.clone()).or_default());
        }
    }
}
impl std::fmt::Debug for File {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "File({}, at {})", self.path.display(), self.at)
    }
}
impl Write for File {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        if self.appends {
            self.at = lock(&self.contents).length;
        }
        let pieces = lock(&self.contents).write(self.at, bytes);
        self.at += bytes.len() as u64;
        self.note(|news| news.pieces.extend(pieces));
        Ok(bytes.len())
    }
    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}
impl Read for File {
    fn read(&mut self, into: &mut [u8]) -> Result<usize> {
        let count = lock(&self.contents).read(self.at, into);
        self.at += count as u64;
        Ok(count)
    }
}
impl Seek for File {
    fn seek(&mut self, to: SeekFrom) -> Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
            SeekFrom::End(by) => lock(&self.contents).length.checked_add_signed(by),
        };
        self.at = at.ok_or(ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

/// How to open a file, as far as this program needs it.
#[derive(Debug, Clone, Default)]
pub struct OpenOptions {
    create: bool,
    truncate: bool,
    append: bool,
}
impl OpenOptions {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn read(&mut self, _: bool) -> &mut Self {
        self
    }
    pub fn write(&mut self, _: bool) -> &mut Self {
        self
    }
    pub fn append(&mut self, append: bool) -> &mut Self {
        self.append = append;
        self
    }
    pub fn create(&mut self, create: bool) -> &mut Self {
        self.create = create;
        self
    }
    pub fn truncate(&mut self, truncate: bool) -> &mut Self {
        self.truncate = truncate;
        self
    }
    pub fn open(&self, path: impl AsRef<Path>) -> Result<File> {
        let opened = match File::open(&path) {
            Ok(file) if self.truncate => file.set_len(0).map(|()| file),
            Err(error) if self.create && error.kind() == ErrorKind::NotFound => File::create(path),
            opened => opened,
        };
        opened.map(|mut file| {
            file.appends = self.append;
            file
        })
    }
}

fn since_1970(time: SystemTime) -> Duration {
    time.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default()
}

/// Puts a file there that comes with the program, with the folders above it. It is not a change.
pub fn place(path: impl AsRef<Path>, bytes: impl Into<Bytes>) {
    let contents = Contents::new(bytes.into(), SystemTime::UNIX_EPOCH);
    put_back(path, Node::File(Arc::new(Mutex::new(contents))));
}
fn put_back(path: impl AsRef<Path>, node: Node) {
    let path = plain(path.as_ref());
    let mut tree = tree();
    for folder in path.ancestors().skip(1).filter(|folder| folder.parent().is_some()) {
        tree.entries.entry(folder.to_owned()).or_insert(Node::Folder(SystemTime::UNIX_EPOCH));
    }
    tree.entries.insert(path, node);
}

/// What happened to a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Folder,
    /// Pieces that are not named are as before, or zero if this is `new`. `saved`: since 1970.
    File {
        new: bool,
        length: u64,
        saved: Duration,
        pieces: Vec<(u32, Vec<u8>)>,
    },
    Gone,
}

/// Everything that is another than when this was asked last, below these folders. Changes elsewhere are forgotten.
pub fn changes(folders: &[&Path]) -> Vec<(PathBuf, Change)> {
    let mut tree = tree();
    let changed = std::mem::take(&mut tree.changed);
    let kept = changed.into_iter().filter(|(path, _)| folders.iter().any(|folder| path.starts_with(folder)));
    kept.map(|(path, news)| {
        let change = tree.entries.get(&path).map_or(Change::Gone, |node| tell(node, &news));
        (path, change)
    })
    .collect()
}
fn tell(node: &Node, news: &News) -> Change {
    let Node::File(contents) = node else { return Change::Folder };
    let contents = lock(contents);
    let wanted = contents.pieces.iter().filter(|(number, _)| news.all || news.pieces.contains(number));
    Change::File {
        new: news.all,
        length: contents.length,
        saved: since_1970(contents.saved),
        pieces: wanted.map(|(number, piece)| (*number, piece.to_vec())).collect(),
    }
}

/// Everything in these folders, as if it were new.
pub fn everything(folders: &[&Path]) -> Vec<(PathBuf, Change)> {
    let tree = tree();
    let entries = tree.entries.iter().filter(|(path, _)| folders.iter().any(|folder| path.starts_with(folder)));
    entries.map(|(path, node)| (path.clone(), tell(node, &News { all: true, ..News::default() }))).collect()
}

/// Does what `changes` of another program, or of this one before the page was opened again, has told. It is not a change.
pub fn apply(path: impl AsRef<Path>, change: Change) {
    let path = plain(path.as_ref());
    match change {
        Change::Folder => put_back(path, Node::Folder(SystemTime::now())),
        Change::Gone => {
            let mut tree = tree();
            for gone in tree.below(&path) {
                tree.entries.remove(&gone);
            }
        }
        Change::File { new, length, saved, pieces } => {
            let old = if new { None } else { tree().file(&path).ok().cloned() };
            let contents = old.unwrap_or_else(|| {
                let contents = Arc::new(Mutex::new(Contents::new(Bytes::default(), SystemTime::UNIX_EPOCH)));
                put_back(&path, Node::File(contents.clone()));
                contents
            });
            let mut contents = lock(&contents);
            contents.pieces.extend(pieces.into_iter().map(|(number, piece)| (number, Cow::Owned(piece))));
            contents.set_length(length);
            contents.saved = SystemTime::UNIX_EPOCH + saved;
        }
    }
}

#[cfg(test)]
mod tests;
