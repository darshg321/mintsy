//! The crates in `library/models` and the files that were built from them.
use crate::build::can_build;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use toml::{Table, Value};

/// A crate with models.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// Name of the crate and of its folder.
    pub name: String,
    pub folder: PathBuf,
    /// The models it promises, from `[package.metadata.boardsim]` of its Cargo.toml: so that nobody has to load it to know.
    pub models: Vec<String>,
    /// "fat" or "thin": link-time optimisation, for a model where that is worth the time it takes to compile.
    pub lto: Option<String>,
}

/// The library that belongs to this program: `$BOARDSIM_HOME/library`, one next to the program or above it (that is where it
/// is while developing), or the one in `share/boardsim`.
pub fn library_folder() -> Option<PathBuf> {
    let home = std::env::var_os("BOARDSIM_HOME").map(|home| PathBuf::from(home).join("library"));
    let program = std::env::current_exe().ok();
    let above = program.iter().flat_map(|program| program.ancestors().skip(1));
    let near = above.flat_map(|folder| [folder.join("library"), folder.join("share/boardsim/library")]);
    let here = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../library");
    let found = home.into_iter().chain(near).chain([here]).find(|folder| folder.join("models").is_dir());
    found.map(|folder| folder.canonicalize().unwrap_or(folder))
}

/// Where the sources of `BoardSim` are that a model needs to be compiled, its `crates/board` and its `Cargo.toml`: around the
/// library of the program.
pub fn program_folder() -> Option<PathBuf> {
    let folder = library_folder()?.parent()?.to_owned();
    (folder.join("crates/board/Cargo.toml").is_file() && folder.join("Cargo.toml").is_file()).then_some(folder)
}

/// The models of the program's own library and those of the user.
pub(crate) fn standard_folders() -> Vec<PathBuf> {
    // the last folder counts most, here as for entries
    let all: Vec<PathBuf> = library_folder().into_iter().chain(user_folders()).collect();
    all.into_iter().rev().map(|folder| folder.join("models")).filter(|folder| folder.is_dir()).collect()
}

/// Where a user keeps parts of his own, for all boards: `~/.config/boardsim/library`, then the folders in `$BOARDSIM_LIBRARY`,
/// separated like those in a PATH. They need not exist.
pub fn user_folders() -> Vec<PathBuf> {
    let own = std::env::home_dir().map(|home| home.join(".config/boardsim/library"));
    let named = std::env::var_os("BOARDSIM_LIBRARY").unwrap_or_default();
    own.into_iter().chain(std::env::split_paths(&named).filter(|folder| !folder.as_os_str().is_empty())).collect()
}

pub(crate) fn find<'a>(folders: impl Iterator<Item = &'a PathBuf>) -> Vec<Source> {
    let mut found: Vec<Source> = Vec::new();
    for folder in folders {
        let items = std::fs::read_dir(folder).into_iter().flatten().flatten();
        let mut crates: Vec<PathBuf> = items.map(|item| item.path()).filter(|path| path.join("Cargo.toml").is_file()).collect();
        crates.sort();
        found.extend(crates.into_iter().filter_map(|folder| read(&folder)));
    }
    found
}

fn table(file: &Path) -> Option<Table> {
    std::fs::read_to_string(file).ok()?.parse().ok()
}

fn read(folder: &Path) -> Option<Source> {
    let cargo = table(&folder.join("Cargo.toml"))?;
    let package = cargo.get("package")?.as_table()?;
    let own = package.get("metadata")?.get("boardsim")?;
    let models = own.get("models")?.as_array()?;
    Some(Source {
        name: package.get("name")?.as_str()?.to_owned(),
        folder: folder.to_owned(),
        models: models.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
        lto: own.get("lto").and_then(Value::as_str).map(str::to_owned),
    })
}

impl Source {
    /// Where the module built from the present sources lies, whether it has been built or not.
    pub fn file(&self) -> PathBuf {
        let name = format!("{}-{:016x}.so", self.name, self.hash());
        self.store().join(board::FINGERPRINT).join(name)
    }
    /// The folder for everything that is built: beside `models`, not in it, because every folder in there is a crate of the
    /// workspace, and cargo refuses to work when one is not.
    pub(crate) fn store(&self) -> PathBuf {
        self.folder.ancestors().nth(2).unwrap_or(&self.folder).join(".built")
    }
    /// Changes with every file of the crate and of the crates next to it that it uses, and with the way it is compiled.
    /// `board` is covered by the fingerprint.
    fn hash(&self) -> u64 {
        let program = program_folder().and_then(|folder| Workspace::read(&folder));
        let mut crates = BTreeSet::new();
        uses(&self.folder, program.as_ref(), &mut crates);
        let mut hash = 0xCBF2_9CE4_8422_2325_u64;
        let mut add = |bytes: &[u8]| {
            for byte in bytes.iter().chain(&[0xFF]) {
                hash = (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01B3);
            }
        };
        add(program.map(|program| program.profile).unwrap_or_default().as_bytes());
        for folder in crates {
            let mut files = Vec::new();
            files_in(&folder, &mut files);
            files.sort();
            for file in files {
                add(file.strip_prefix(&folder).unwrap_or(&file).to_string_lossy().as_bytes());
                add(&std::fs::read(&file).unwrap_or_default());
            }
        }
        hash
    }
    /// One sentence for somebody who has a board with this part in front of him.
    pub(crate) fn why_not_built(&self, file: &Path) -> String {
        let others = file.parent().map(std::fs::read_dir).into_iter().flatten().flatten().flatten();
        let older = others.into_iter().any(|item| item.file_name().to_string_lossy().starts_with(&format!("{}-", self.name)));
        let state =
            if older { "has been changed since it was compiled" } else { "has not been compiled for this version of BoardSim" };
        let help = match can_build() {
            Ok(()) => format!("`boardsim parts build {}` does that", self.name),
            Err(why) => why,
        };
        format!("its model {} {state}: {help}", self.name)
    }
}

/// The crates that a crate uses and that lie on this computer, itself among them.
fn uses(folder: &Path, program: Option<&Workspace>, crates: &mut BTreeSet<PathBuf>) {
    let folder = folder.canonicalize().unwrap_or(folder.to_owned());
    let Some(cargo) = table(&folder.join("Cargo.toml")) else { return };
    if !crates.insert(folder.clone()) {
        return;
    }
    for (name, wish) in cargo.get("dependencies").and_then(Value::as_table).into_iter().flatten() {
        // a crate of a user is compiled as if it were a member of BoardSim's workspace
        let (base, wish) = match program {
            Some(program) if wish.get("workspace").is_some() => (program.folder.as_path(), program.wishes.get(name)),
            _ => (folder.as_path(), Some(wish)),
        };
        let path = wish.and_then(|wish| wish.get("path")).and_then(Value::as_str);
        if let Some(path) = path.filter(|_| name != "board") {
            uses(&base.join(path), program, crates);
        }
    }
}

/// What the `Cargo.toml` of `BoardSim` says for all crates in it.
struct Workspace {
    folder: PathBuf,
    wishes: Table,
    profile: String,
}
impl Workspace {
    fn read(folder: &Path) -> Option<Self> {
        let cargo = table(&folder.join("Cargo.toml"))?;
        let wishes = cargo.get("workspace")?.get("dependencies")?.as_table()?.clone();
        let profile = cargo.get("profile").and_then(|profiles| profiles.get("module")).map(Value::to_string);
        Some(Self { folder: folder.to_owned(), wishes, profile: profile.unwrap_or_default() })
    }
}

/// Sources and data of a crate; not its tests, which do not change what is built.
fn files_in(folder: &Path, found: &mut Vec<PathBuf>) {
    for item in std::fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (item.path(), item.file_name());
        let skipped =
            ["target", "tests", "examples"].iter().any(|skipped| name == *skipped) || name.to_string_lossy().starts_with('.');
        match path.is_dir() {
            true if !skipped => files_in(&path, found),
            false if !skipped => found.push(path),
            _ => {}
        }
    }
}
