//! A tree of files in memory, with the functions of `std::fs` that this program uses. One tree for the whole program, as there
//! is one on a computer. It notes what was written, so that somebody can carry it to a place that lasts.
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

#[cfg(not(target_arch = "wasm32"))]
use std::time::SystemTime;
#[cfg(target_arch = "wasm32")]
use web_time::SystemTime;

type Bytes = Arc<Cow<'static, [u8]>>;

#[derive(Clone)]
enum Node {
    Folder,
    File(Bytes),
}
#[derive(Clone)]
struct Entry {
    node: Node,
    saved: SystemTime,
}

struct Tree {
    /// By absolute path. A path sorts right before everything that lies in it.
    entries: BTreeMap<PathBuf, Entry>,
    /// Written, moved or deleted since somebody asked.
    changed: BTreeSet<PathBuf>,
}

static TREE: Mutex<Tree> = Mutex::new(Tree { entries: BTreeMap::new(), changed: BTreeSet::new() });

fn tree() -> MutexGuard<'static, Tree> {
    TREE.lock().unwrap_or_else(PoisonError::into_inner)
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
    fn find(&self, path: &Path) -> Result<&Entry> {
        let found = self.entries.get(path);
        found.ok_or_else(|| match path.ancestors().skip(1).find_map(|above| self.entries.get(above)) {
            Some(Entry { node: Node::File(_), .. }) => Error::from(ErrorKind::NotADirectory),
            _ => Error::from(ErrorKind::NotFound),
        })
    }
    fn put(&mut self, path: PathBuf, node: Node) {
        self.changed.insert(path.clone());
        self.entries.insert(path, Entry { node, saved: SystemTime::now() });
    }
    fn folder(&mut self, path: &Path) -> Result<()> {
        let above: Vec<&Path> = path.ancestors().collect();
        for folder in above.into_iter().rev() {
            match self.entries.get(folder).map(|entry| &entry.node) {
                Some(Node::Folder) => {}
                Some(Node::File(_)) if folder == path => return Err(ErrorKind::AlreadyExists.into()),
                Some(Node::File(_)) => return Err(ErrorKind::NotADirectory.into()),
                None => self.put(folder.to_owned(), Node::Folder),
            }
        }
        Ok(())
    }
    fn write(&mut self, path: &Path, bytes: Bytes) -> Result<()> {
        if let Some(folder) = path.parent().filter(|folder| folder.parent().is_some()) {
            match self.find(folder)?.node {
                Node::Folder => {}
                Node::File(_) => return Err(ErrorKind::NotADirectory.into()),
            }
        }
        if path.parent().is_none() || matches!(self.entries.get(path), Some(Entry { node: Node::Folder, .. })) {
            return Err(ErrorKind::IsADirectory.into());
        }
        self.put(path.to_owned(), Node::File(bytes));
        Ok(())
    }
    /// This path and everything in it.
    fn below(&self, path: &Path) -> Vec<PathBuf> {
        let from_here = self.entries.range(path.to_owned()..);
        from_here.map(|(path, _)| path).take_while(|inside| inside.starts_with(path)).cloned().collect()
    }
    fn remove(&mut self, path: &Path) {
        for gone in self.below(path) {
            self.entries.remove(&gone);
            self.changed.insert(gone);
        }
    }
}

pub fn read(path: impl AsRef<Path>) -> Result<Vec<u8>> {
    match &tree().find(&plain(path.as_ref()))?.node {
        Node::File(bytes) => Ok(bytes.to_vec()),
        Node::Folder => Err(ErrorKind::IsADirectory.into()),
    }
}
pub fn read_to_string(path: impl AsRef<Path>) -> Result<String> {
    String::from_utf8(read(path)?).map_err(|_| Error::new(ErrorKind::InvalidData, "stream did not contain valid UTF-8"))
}
pub fn write(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> Result<()> {
    tree().write(&plain(path.as_ref()), Arc::new(Cow::Owned(contents.as_ref().to_vec())))
}
pub fn create_dir_all(path: impl AsRef<Path>) -> Result<()> {
    tree().folder(&plain(path.as_ref()))
}
pub fn copy(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<u64> {
    let bytes = read(from)?;
    write(to, &bytes)?;
    Ok(bytes.len() as u64)
}
pub fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> Result<()> {
    let (from, to) = (plain(from.as_ref()), plain(to.as_ref()));
    let mut tree = tree();
    let is_folder = matches!(tree.find(&from)?.node, Node::Folder);
    if from == to {
        return Ok(());
    }
    if to.starts_with(&from) {
        return Err(ErrorKind::InvalidInput.into());
    }
    if let Some(folder) = to.parent().filter(|folder| folder.parent().is_some()) {
        tree.find(folder)?;
    }
    match tree.entries.get(&to).map(|entry| &entry.node) {
        Some(Node::Folder) if !is_folder => return Err(ErrorKind::IsADirectory.into()),
        Some(Node::Folder) if tree.below(&to).len() > 1 => return Err(ErrorKind::DirectoryNotEmpty.into()),
        Some(Node::File(_)) if is_folder => return Err(ErrorKind::NotADirectory.into()),
        _ => {}
    }
    for path in tree.below(&from) {
        let Some(entry) = tree.entries.remove(&path) else { continue };
        let inside = path.strip_prefix(&from).unwrap_or(Path::new("")).to_owned();
        let new = if inside.as_os_str().is_empty() { to.clone() } else { to.join(inside) };
        tree.changed.extend([path, new.clone()]);
        tree.entries.insert(new, entry);
    }
    Ok(())
}
pub fn remove_file(path: impl AsRef<Path>) -> Result<()> {
    let path = plain(path.as_ref());
    let mut tree = tree();
    match tree.find(&path)?.node {
        Node::File(_) => tree.remove(&path),
        Node::Folder => return Err(ErrorKind::IsADirectory.into()),
    }
    Ok(())
}
pub fn remove_dir_all(path: impl AsRef<Path>) -> Result<()> {
    let path = plain(path.as_ref());
    let mut tree = tree();
    match tree.find(&path)?.node {
        Node::Folder => tree.remove(&path),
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
    size: Option<usize>,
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
        self.size.unwrap_or(0) as u64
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

pub fn metadata(path: impl AsRef<Path>) -> Result<Metadata> {
    let path = plain(path.as_ref());
    if path.parent().is_none() {
        return Ok(Metadata { size: None, saved: SystemTime::UNIX_EPOCH });
    }
    let tree = tree();
    let entry = tree.find(&path)?;
    let size = if let Node::File(bytes) = &entry.node { Some(bytes.len()) } else { None };
    Ok(Metadata { size, saved: entry.saved })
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
    if folder.parent().is_some() && matches!(tree.find(&folder)?.node, Node::File(_)) {
        return Err(ErrorKind::NotADirectory.into());
    }
    let mut inside = Vec::new();
    for (path, entry) in tree.entries.range(folder.clone()..).take_while(|(path, _)| path.starts_with(&folder)) {
        if path.parent() == Some(&folder) {
            inside.push(Ok(DirEntry { path: path.clone(), is_folder: matches!(entry.node, Node::Folder) }));
        }
    }
    Ok(inside.into_iter())
}

/// A file that is written piece by piece, or read. What was written is there for others after `flush`, or at the end.
#[derive(Debug)]
pub struct File {
    path: PathBuf,
    bytes: Vec<u8>,
    at: usize,
    dirty: bool,
}
impl File {
    pub fn create(path: impl AsRef<Path>) -> Result<Self> {
        let path = plain(path.as_ref());
        write(&path, [])?;
        Ok(Self { path, bytes: Vec::new(), at: 0, dirty: false })
    }
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = plain(path.as_ref());
        Ok(Self { bytes: read(&path)?, path, at: 0, dirty: false })
    }
    pub fn metadata(&self) -> Result<Metadata> {
        Ok(Metadata { size: Some(self.bytes.len()), saved: metadata(&self.path)?.saved })
    }
}
impl Write for File {
    fn write(&mut self, bytes: &[u8]) -> Result<usize> {
        self.bytes.truncate(self.at);
        self.bytes.extend_from_slice(bytes);
        (self.at, self.dirty) = (self.bytes.len(), true);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> Result<()> {
        if std::mem::take(&mut self.dirty) { write(&self.path, &self.bytes) } else { Ok(()) }
    }
}
impl Read for File {
    fn read(&mut self, into: &mut [u8]) -> Result<usize> {
        let rest = self.bytes.get(self.at..).unwrap_or_default();
        let count = rest.len().min(into.len());
        into[..count].copy_from_slice(&rest[..count]);
        self.at += count;
        Ok(count)
    }
}
impl Drop for File {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

/// Puts a file there that comes from the storage or from the program itself, with the folders above it. It is not a change.
pub fn place(path: impl AsRef<Path>, bytes: impl Into<Cow<'static, [u8]>>, saved: Option<Duration>) {
    let path = plain(path.as_ref());
    let saved = saved.map_or(SystemTime::UNIX_EPOCH, |after| SystemTime::UNIX_EPOCH + after);
    let mut tree = tree();
    for folder in path.ancestors().skip(1).filter(|folder| folder.parent().is_some()) {
        tree.entries.entry(folder.to_owned()).or_insert(Entry { node: Node::Folder, saved });
    }
    tree.entries.insert(path, Entry { node: Node::File(Arc::new(bytes.into())), saved });
}

/// What happened to a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    Folder,
    File { bytes: Vec<u8>, saved: Duration },
    Gone,
}

/// Everything that is another than when this was asked last, below these folders. Changes elsewhere are forgotten.
pub fn changes(folders: &[&Path]) -> Vec<(PathBuf, Change)> {
    let mut tree = tree();
    let changed = std::mem::take(&mut tree.changed);
    let kept = changed.into_iter().filter(|path| folders.iter().any(|folder| path.starts_with(folder)));
    let now = |path: PathBuf| {
        let change = match tree.entries.get(&path) {
            None => Change::Gone,
            Some(Entry { node: Node::Folder, .. }) => Change::Folder,
            Some(Entry { node: Node::File(bytes), saved }) => {
                Change::File { bytes: bytes.to_vec(), saved: saved.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default() }
            }
        };
        (path, change)
    };
    kept.map(now).collect()
}

#[cfg(test)]
mod tests;
