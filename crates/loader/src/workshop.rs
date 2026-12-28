//! Where cargo works. The library's own crates are members of the workspace of `BoardSim`. A crate in a folder of a user lies in
//! none, so a workspace is made for it that is the same but for its members: its `Cargo.toml` can say `board.workspace = true`
//! like those of the library, and it gets the very versions of `board` and `serde_json` that this program was made with.
use crate::sources::Source;
use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use toml::{Table, Value};

#[cfg(unix)]
use std::os::unix::fs::symlink;
#[cfg(not(unix))]
fn symlink(_: &Path, _: &Path) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Crates whose types cross the border between program and module.
const SHARED: &[&str] = &["serde_json", "serde", "serde_core"];

type Result<T> = std::result::Result<T, String>;

/// Where cargo works. Only one may do so at a time: two libraries can have a crate of the same name.
pub(crate) struct Workshop {
    /// The folder to start it in.
    pub place: PathBuf,
    /// Where it keeps what it has compiled.
    pub target: PathBuf,
    pub alone: Option<File>,
}

/// For these crates, which lie in the same `models` folder. `program`: the sources of `BoardSim`. What the compiler leaves behind is large and can be made
/// again, so it lies in the user's cache, once for all his libraries.
pub(crate) fn prepare(sources: &[&Source], program: &Path) -> Result<Workshop> {
    let models = sources[0].folder.parent().unwrap_or(Path::new("."));
    let store = sources[0].store();
    if models == program.join("library/models") {
        return Ok(Workshop { place: program.to_owned(), target: store.join("target"), alone: None });
    }
    // where earlier versions had it
    for old in ["target", "workspace"].map(|name| store.join(name)).iter().filter(|old| old.is_dir()) {
        let _ = std::fs::remove_dir_all(old);
    }
    let all = host::cache_dir().map_or_else(|| store.clone(), |cache| cache.join("compiler"));
    let own = all.join(board::FINGERPRINT);
    let failed = |error: std::io::Error| format!("{}: {error}", own.display());
    std::fs::create_dir_all(&own).map_err(failed)?;
    let alone = File::create(own.join(".used")).map_err(failed)?;
    alone.lock().map_err(failed)?;
    forget_old_versions(&all, &own);
    let mut hasher = DefaultHasher::new();
    models.hash(&mut hasher);
    let place = own.join(format!("workspace-{:016x}", hasher.finish()));
    std::fs::create_dir_all(&place).map_err(|error| format!("{}: {error}", place.display()))?;
    // all of them are there, because one may use another by its path; members are those wanted, so that a broken one does no harm
    let folders = std::fs::read_dir(models).into_iter().flatten().flatten().map(|item| item.path()).filter(|path| path.is_dir());
    for folder in folders {
        let link = place.join(folder.file_name().unwrap_or_default());
        if std::fs::read_link(&link).ok().as_ref() != Some(&folder) {
            let _ = std::fs::remove_file(&link);
            symlink(&folder, &link).map_err(|error| format!("{}: {error}", link.display()))?;
        }
    }
    let read = |name: &str| std::fs::read_to_string(program.join(name)).map_err(|error| format!("{name} of BoardSim: {error}"));
    let mut cargo: Table = read("Cargo.toml")?.parse().map_err(|error| format!("Cargo.toml of BoardSim: {error}"))?;
    let workspace = cargo.get_mut("workspace").and_then(Value::as_table_mut).ok_or("Cargo.toml of BoardSim has no workspace")?;
    let name = |source: &&Source| Value::from(source.folder.file_name().unwrap_or_default().to_string_lossy().into_owned());
    workspace.insert("members".to_owned(), Value::Array(sources.iter().map(name).collect()));
    for wish in workspace.get_mut("dependencies").and_then(Value::as_table_mut).into_iter().flat_map(|wishes| wishes.iter_mut()) {
        if let Some(path) = wish.1.get_mut("path") {
            *path = Value::from(program.join(path.as_str().unwrap_or_default()).to_string_lossy().into_owned());
        }
    }
    let text = toml::to_string(&cargo).map_err(|error| error.to_string())?;
    write(&place.join("Cargo.toml"), &text)?;
    // cargo adds to the lock file what the crate needs besides; it starts from that of BoardSim whenever that has changed
    let lock = read("Cargo.lock")?;
    let base = place.join("Cargo.lock.of-boardsim");
    if std::fs::read_to_string(&base).ok().as_ref() != Some(&lock) || !place.join("Cargo.lock").is_file() {
        write(&place.join("Cargo.lock"), &lock)?;
        write(&base, &lock)?;
    }
    Ok(Workshop { place, target: own.join("target"), alone: Some(alone) })
}

/// Each version of `BoardSim` compiles anew. The last one before this may still be in use.
fn forget_old_versions(all: &Path, own: &Path) {
    let items = std::fs::read_dir(all).into_iter().flatten().flatten().map(|item| item.path());
    let is_version = |path: &PathBuf| path.join(".used").is_file() && path != own;
    let mut others: Vec<PathBuf> = items.filter(is_version).collect();
    others.sort_by_key(|path| std::cmp::Reverse(std::fs::metadata(path.join(".used")).and_then(|meta| meta.modified()).ok()));
    for old in others.into_iter().skip(1) {
        let _ = std::fs::remove_dir_all(old);
    }
}

fn write(file: &Path, text: &str) -> Result<()> {
    if std::fs::read_to_string(file).is_ok_and(|there| there == text) {
        return Ok(());
    }
    std::fs::write(file, text).map_err(|error| format!("{}: {error}", file.display()))
}

/// A wish for a newer version of a shared crate would make a module whose types are others than those of the program.
pub(crate) fn same_versions(place: &Path, program: &Path) -> Result<()> {
    let shared = |folder: &Path| -> Vec<String> {
        let lock = std::fs::read_to_string(folder.join("Cargo.lock")).unwrap_or_default();
        let is_shared = |block: &&str| SHARED.iter().any(|name| block.contains(&format!("name = \"{name}\"\n")));
        lock.split("[[package]]").filter(is_shared).map(|block| block.trim().to_owned()).collect()
    };
    if place == program || shared(place) == shared(program) {
        return Ok(());
    }
    Err(format!(
        "it asks for another version of one of {} than BoardSim has: write `serde_json.workspace = true`",
        SHARED.join(", ")
    ))
}

/// The file of the user that the compiler has found through the link in `place`.
pub(crate) fn original(file: &Path, place: &Path, source: &Source) -> PathBuf {
    let below = source.folder.file_name().and_then(|name| file.strip_prefix(name).ok());
    below.map_or_else(|| place.join(file), |below| source.folder.join(below))
}
