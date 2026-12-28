//! Models with code of their own live in `library/models/<name>/`, each a crate that is compiled to a file and loaded when a
//! board needs it. This crate knows where they are, which file belongs to which sources, and loads each at most once.
//!
//! The only place in `BoardSim` besides the interface to the kernel where `unsafe` is allowed.
#![allow(unsafe_code)]
mod build;
mod sources;
mod workshop;

pub use build::{BuildError, Built, Mistake, Progress, Tested, Watch, build, can_build, progress, test};
pub use sources::{Source, library_folder, program_folder, use_own_folder, user_folders};

use board::{Model, Module, NewPart, NewProcessor, Part, PartSpec};
#[cfg(not(target_arch = "wasm32"))]
use libloading::{Library, Symbol};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};

/// What makes a part of this model, or a chip that runs programs.
#[derive(Clone, Copy)]
pub enum Make {
    Part(NewPart),
    Processor(NewProcessor),
}

struct Loaded {
    module: &'static Module,
    /// `None` if it is linked into this program.
    file: Option<PathBuf>,
}

#[derive(Default)]
struct Registry {
    /// Folders with a crate per model, if somebody has named them; otherwise those of the library and of the user, as they are now.
    folders: Option<Vec<PathBuf>>,
    /// `library/models` beside the board that was loaded last.
    beside: Option<PathBuf>,
    sources: Option<Vec<Source>>,
    /// Never gets shorter: parts may live as long as the program.
    modules: Vec<Loaded>,
    /// The file that belongs to a crate as it is now, once somebody has asked.
    files: BTreeMap<PathBuf, PathBuf>,
    sums: sources::Sums,
    /// Crates that could not be loaded, and why.
    failed: BTreeMap<PathBuf, String>,
    unbuilt: Vec<Source>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Uses a module that is linked into this program, as tests do. It comes before any file.
pub fn register(module: &'static Module) {
    let mut registry = registry();
    if !registry.modules.iter().any(|known| std::ptr::eq(known.module, module)) {
        registry.modules.push(Loaded { module, file: None });
    }
}
/// Looks for models in these folders only.
pub fn set_folders(folders: Vec<PathBuf>) {
    let mut registry = registry();
    registry.folders = Some(folders);
    registry.forget();
}
/// Looks at the folders again, because models may have been added, changed or compiled since. Every board is loaded with the
/// newest there are; boards that run already keep theirs. `library`: that of the board, which may have models of its own.
pub fn refresh(library: Option<&Path>) {
    let mut registry = registry();
    registry.beside = library.map(|library| library.join("models")).filter(|folder| host::fs::is_dir(folder));
    registry.forget();
}
/// The same without another board: after something has been compiled.
pub fn look_again() {
    registry().forget();
}
/// The crates that were asked for since `refresh` and have not been compiled, or not since they were changed.
pub fn unbuilt() -> Vec<Source> {
    registry().unbuilt.clone()
}
/// Every crate with models, loaded or not.
pub fn all_sources() -> Vec<Source> {
    registry().sources().to_vec()
}

/// A model that is not part of the base. `Ok(None)`: nobody has it. `Err`: there is one, but it cannot be loaded.
pub fn find(name: &str) -> Result<Option<(&'static Model, Make)>, String> {
    let mut registry = registry();
    if let Some(found) = registry.modules.iter().filter(|loaded| loaded.file.is_none()).find_map(|loaded| loaded.has(name)) {
        return Ok(Some(found));
    }
    let Some(source) = registry.sources().iter().find(|source| source.models.iter().any(|model| model == name)).cloned() else {
        return Ok(None);
    };
    if let Some(why) = registry.failed.get(&source.folder) {
        return Err(why.clone());
    }
    let Registry { files, sums, .. } = &mut *registry;
    let file = files.entry(source.folder.clone()).or_insert_with(|| source.file_by(sums)).clone();
    if let Some(loaded) = registry.modules.iter().find(|loaded| loaded.file.as_ref() == Some(&file)) {
        return Ok(loaded.has(name));
    }
    let module = if host::fs::is_file(&file) {
        load(&file, &source)
    } else {
        registry.unbuilt.push(source.clone());
        Err(source.why_not_built(&file))
    };
    let module = module.map_err(|why| registry.fail(&source, why))?;
    let loaded = Loaded { module, file: Some(file) };
    let found = loaded.has(name);
    registry.modules.push(loaded);
    let broken = || format!("the crate {} promises the model {name} but does not have it", source.name);
    found.map(Some).ok_or_else(|| registry.fail(&source, broken()))
}

/// The row of a model whose module is in memory already. Loads nothing.
pub fn loaded(name: &str) -> Option<&'static Model> {
    // the newest one, if a model was changed and loaded again
    let registry = registry();
    let linked = registry.modules.iter().filter(|loaded| loaded.file.is_none());
    let files = registry.modules.iter().rev().filter(|loaded| loaded.file.is_some());
    linked.chain(files).find_map(|loaded| loaded.has(name)).map(|(model, _)| model)
}
/// Whether some crate says that it has this model. Loads nothing.
pub fn promised(name: &str) -> bool {
    registry().sources().iter().any(|source| source.models.iter().any(|model| model == name))
}

/// The behaviour of a part whose model is not in the base.
pub fn make(spec: &PartSpec) -> Option<Box<dyn Part>> {
    match find(&spec.model) {
        Ok(Some((_, Make::Part(new)))) => new(spec),
        _ => None,
    }
}

impl Loaded {
    fn has(&self, name: &str) -> Option<(&'static Model, Make)> {
        let part =
            self.module.parts().iter().find(|(model, _)| model.name == name).map(|(model, new)| (*model, Make::Part(*new)));
        let chip = || self.module.processors().iter().find(|(model, _)| model.name == name);
        part.or_else(|| chip().map(|(model, new)| (*model, Make::Processor(*new))))
    }
}

impl Registry {
    fn sources(&mut self) -> &[Source] {
        self.sources.get_or_insert_with(|| {
            let folders = self.folders.clone().unwrap_or_else(sources::standard_folders);
            let own = |folder: &PathBuf| host::fs::canonicalize(folder).ok();
            let beside = self.beside.iter().filter(|beside| !folders.iter().any(|folder| own(folder) == own(beside)));
            sources::find(beside.chain(&folders))
        })
    }
    fn forget(&mut self) {
        self.sources = None;
        self.files.clear();
        self.sums = sources::Sums::default();
        self.failed.clear();
        self.unbuilt.clear();
    }
    fn fail(&mut self, source: &Source, why: String) -> String {
        self.failed.insert(source.folder.clone(), why.clone());
        why
    }
}

/// A browser has only the models that are linked into the program.
#[cfg(target_arch = "wasm32")]
fn load(_: &Path, source: &Source) -> Result<&'static Module, String> {
    Err(format!("the model {} is not in the online version", source.name))
}

/// Loads the file of a module. It stays loaded until the program ends, because parts made by it may live as long.
#[cfg(not(target_arch = "wasm32"))]
fn load(file: &Path, source: &Source) -> Result<&'static Module, String> {
    let name = source.name.replace('-', "_");
    // SAFETY: opening runs the initialisers of the file. A Rust `cdylib` has none beyond those of std, and the file lies in
    // the library folder of the program or of the user, who trusts it like the program itself.
    let library = unsafe { Library::new(file) }.map_err(|error| format!("the model {name} cannot be loaded: {error}"))?;
    let symbol = format!("boardsim_module_{name}\0");
    // SAFETY: the symbol is a static made by `board::module!`. `is_ours` reads only its head, which never changes.
    let module: Symbol<*const Module> = unsafe { library.get(symbol.as_bytes()) }
        .map_err(|_| format!("{} is no model of BoardSim: it does not contain {name}", file.display()))?;
    // SAFETY: a static in a file that is never closed again lives until the program ends.
    let module: &'static Module = unsafe { &**module };
    std::mem::forget(library);
    module.is_ours().map_err(|why| format!("the model {name} cannot be used: {why}"))?;
    Ok(module)
}
