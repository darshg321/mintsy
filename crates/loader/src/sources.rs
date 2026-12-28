//! The crates in `library/models` and the files that were built from them.
use crate::build::can_build;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};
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

/// The library that belongs to this program: `$BOARDSIM_HOME/library`, the one beside an installed program, or else the one in
/// the sources that it was compiled from. Nothing else is searched: a program built elsewhere must not take a library that
/// merely happens to lie above it. A packed program does not know where its sources were (see tools/package.sh).
///
/// In a browser the page puts it at a fixed place in memory.
pub fn library_folder() -> Option<PathBuf> {
    if host::IN_BROWSER {
        return Some(PathBuf::from("/library"));
    }
    let home = std::env::var_os("BOARDSIM_HOME").filter(|home| !home.is_empty()).map(|home| PathBuf::from(home).join("library"));
    let program = std::env::current_exe().ok().and_then(|program| host::fs::canonicalize(&program).ok());
    let folder = program.as_deref().and_then(Path::parent);
    let beside = folder.into_iter().flat_map(|folder| [folder.join("library"), folder.join("../share/boardsim/library")]);
    let sources = option_env!("BOARDSIM_SOURCES").map(|folder| Path::new(folder).join("library"));
    // somebody who names a folder means that one
    let found = if home.is_some() { home } else { beside.chain(sources).find(|folder| host::fs::is_dir(folder.join("models"))) };
    found.map(|folder| host::fs::canonicalize(&folder).unwrap_or(folder))
}

/// Where the sources of `BoardSim` are that a model needs to be compiled, its `crates/board` and its `Cargo.toml`: around the
/// library of the program.
pub fn program_folder() -> Option<PathBuf> {
    let folder = library_folder()?.parent()?.to_owned();
    (host::fs::is_file(folder.join("crates/board/Cargo.toml")) && host::fs::is_file(folder.join("Cargo.toml"))).then_some(folder)
}

/// The models of the program's own library and those of the user.
pub(crate) fn standard_folders() -> Vec<PathBuf> {
    // the last folder counts most, here as for entries
    let all: Vec<PathBuf> = library_folder().into_iter().chain(user_folders()).collect();
    all.into_iter().rev().map(|folder| folder.join("models")).filter(|folder| host::fs::is_dir(folder)).collect()
}

static OWN: RwLock<Option<PathBuf>> = RwLock::new(None);
/// The settings name another folder for the user's parts than the usual one, or not any more.
pub fn use_own_folder(folder: Option<PathBuf>) {
    *OWN.write().unwrap_or_else(PoisonError::into_inner) = folder;
}

/// Where a user keeps parts of his own, for all boards: `library` beside his settings, `~/.config/boardsim/library`, unless the settings say otherwise, then the folders in `$BOARDSIM_LIBRARY`,
/// separated like those in a PATH. They need not exist.
pub fn user_folders() -> Vec<PathBuf> {
    let chosen = OWN.read().unwrap_or_else(PoisonError::into_inner).clone();
    let own = chosen.or_else(|| Some(host::config_dir()?.join("library")));
    let named = std::env::var_os("BOARDSIM_LIBRARY").filter(|named| !named.is_empty());
    // a browser has no such lists, not even a way to take them apart
    let named: Vec<PathBuf> = named.map_or_else(Vec::new, |named| std::env::split_paths(&named).collect());
    own.into_iter().chain(named.into_iter().filter(|folder| !folder.as_os_str().is_empty())).collect()
}

pub(crate) fn find<'a>(folders: impl Iterator<Item = &'a PathBuf>) -> Vec<Source> {
    let mut found: Vec<Source> = Vec::new();
    for folder in folders {
        let items = host::fs::read_dir(folder).into_iter().flatten().flatten();
        let mut crates: Vec<PathBuf> =
            items.map(|item| item.path()).filter(|path| host::fs::is_file(path.join("Cargo.toml"))).collect();
        crates.sort();
        found.extend(crates.into_iter().filter_map(|folder| read(&folder)));
    }
    found
}

fn table(file: &Path) -> Option<Table> {
    host::fs::read_to_string(file).ok()?.parse().ok()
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
    /// The crate in this folder, if it has models.
    #[must_use]
    pub fn at(folder: &Path) -> Option<Self> {
        read(folder)
    }
    /// The folders of the crates that this one takes in, itself among them, without those of the program.
    pub fn with_what_it_uses(&self) -> Vec<PathBuf> {
        let mut sums = Sums::default();
        let program = program_folder();
        let mut all = sums.all(&self.folder);
        all.retain(|folder| program.as_ref().is_none_or(|program| !folder.starts_with(program)));
        all.into_iter().collect()
    }
    /// Takes over the module that was built from a copy of this crate, if it has the same sources: whoever has compiled it once need not do it again.
    pub fn take_from(&self, other: &Self) {
        let mut sums = Sums::default();
        let (own, there) = (self.file_by(&mut sums), other.file_by(&mut sums));
        if own.file_name() == there.file_name()
            && host::fs::is_file(&there)
            && !host::fs::is_file(&own)
            && crate::build::put(&there, &own).is_ok()
        {
            crate::build::tidy(self, &own);
        }
    }
    /// Where the module built from the present sources lies, whether it has been built or not.
    pub fn file(&self) -> PathBuf {
        self.file_by(&mut Sums::default())
    }
    /// The same for whoever asks for several.
    pub(crate) fn file_by(&self, sums: &mut Sums) -> PathBuf {
        let name = format!("{}-{:016x}.so", self.name, sums.with_what_it_uses(&self.folder));
        self.store().join(board::FINGERPRINT).join(name)
    }
    /// The folder for everything that is built: beside `models`, not in it, because every folder in there is a crate of the
    /// workspace, and cargo refuses to work when one is not.
    pub(crate) fn store(&self) -> PathBuf {
        self.folder.ancestors().nth(2).unwrap_or(&self.folder).join(".built")
    }
    /// One sentence for somebody who has a board with this part in front of him.
    pub(crate) fn why_not_built(&self, file: &Path) -> String {
        let others = file.parent().map(host::fs::read_dir).into_iter().flatten().flatten().flatten();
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

/// Numbers that change with every file of a crate. The modules of a board share most of what they use, so each crate is read
/// once. They are only compared with those of the same program: the standard library's way to make them may change.
#[derive(Default)]
pub(crate) struct Sums {
    program: Option<Option<Workspace>>,
    crates: BTreeMap<PathBuf, Summed>,
}
struct Summed {
    sum: u64,
    /// Folders of the crates that it names itself.
    uses: Vec<PathBuf>,
}

impl Sums {
    /// Changes with the crate, with those next to it that it uses, and with the way it is compiled. `board` is covered by the
    /// fingerprint.
    fn with_what_it_uses(&mut self, folder: &Path) -> u64 {
        let all = self.all(folder);
        let mut hasher = DefaultHasher::new();
        self.program().map_or("", |program| &program.profile).hash(&mut hasher);
        // those of the user first, wherever they are: a copy of his library has the same numbers
        let program = program_folder().unwrap_or_default();
        let mut all: Vec<PathBuf> = all.into_iter().collect();
        all.sort_by_key(|folder| folder.starts_with(&program));
        for folder in &all {
            self.of(folder).sum.hash(&mut hasher);
        }
        hasher.finish()
    }
    /// A crate and those that it uses.
    fn all(&mut self, folder: &Path) -> BTreeSet<PathBuf> {
        let mut waiting = vec![folder.to_owned()];
        let mut all = BTreeSet::new();
        while let Some(folder) = waiting.pop() {
            if all.insert(folder.clone()) {
                waiting.extend(self.of(&folder).uses.iter().cloned());
            }
        }
        all
    }
    fn program(&mut self) -> Option<&Workspace> {
        self.program.get_or_insert_with(|| program_folder().and_then(|folder| Workspace::read(&folder))).as_ref()
    }
    fn of(&mut self, folder: &Path) -> &Summed {
        if !self.crates.contains_key(folder) {
            let summed = Summed { sum: sum_of(folder), uses: used_by(folder, self.program()) };
            self.crates.insert(folder.to_owned(), summed);
        }
        &self.crates[folder]
    }
}

fn sum_of(folder: &Path) -> u64 {
    let mut files = Vec::new();
    files_in(folder, &mut files);
    files.sort();
    let mut hasher = DefaultHasher::new();
    for file in files {
        file.strip_prefix(folder).unwrap_or(&file).hash(&mut hasher);
        host::fs::read(&file).unwrap_or_default().hash(&mut hasher);
    }
    hasher.finish()
}

/// The crates that a crate uses and that lie on this computer.
fn used_by(folder: &Path, program: Option<&Workspace>) -> Vec<PathBuf> {
    let cargo = table(&folder.join("Cargo.toml")).unwrap_or_default();
    let wishes = cargo.get("dependencies").and_then(Value::as_table).into_iter().flatten().filter(|(name, _)| *name != "board");
    let place = |(name, wish): (&String, &Value)| {
        // a crate of a user is compiled as if it were a member of BoardSim's workspace
        let (base, path) = match program {
            Some(program) if wish.get("workspace").is_some() => {
                (program.folder.as_path(), program.wishes.get(name)?.get("path")?)
            }
            _ => (folder, wish.get("path")?),
        };
        let place = base.join(path.as_str()?);
        Some(host::fs::canonicalize(&place).unwrap_or(place))
    };
    wishes.filter_map(place).collect()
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
    for item in host::fs::read_dir(folder).into_iter().flatten().flatten() {
        let (path, name) = (item.path(), item.file_name());
        let skipped =
            ["target", "tests", "examples"].iter().any(|skipped| name == *skipped) || name.to_string_lossy().starts_with('.');
        match host::fs::is_dir(&path) {
            true if !skipped => files_in(&path, found),
            false if !skipped => found.push(path),
            _ => {}
        }
    }
}
