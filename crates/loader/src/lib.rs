//! Models with code of their own live in `library/models/<name>/`, each a crate that is compiled to a file and loaded when a
//! board needs it. This crate knows where they are, which file belongs to which sources, and loads each at most once.
//!
//! The only place in BoardSim besides the interface to the kernel where `unsafe` is allowed.
#![allow(unsafe_code)]
mod build;
mod sources;

pub use build::build;
pub use sources::{Source, library_folder};

use board::{Model, Module, NewPart, NewProcessor, Part, PartSpec};
use libloading::{Library, Symbol};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// What makes a part of this model, or a chip that runs programs.
#[derive(Clone, Copy)]
pub enum Make {
    Part(NewPart),
    Processor(NewProcessor),
}

#[derive(Default)]
struct Registry {
    /// Folders with a crate per model. `None` until somebody asks: then those of the library and of the user.
    folders: Option<Vec<PathBuf>>,
    sources: Option<Vec<Source>>,
    modules: Vec<&'static Module>,
    /// Crates that could not be loaded, and why.
    failed: Vec<(String, String)>,
    building: bool,
}

static REGISTRY: Mutex<Registry> =
    Mutex::new(Registry { folders: None, sources: None, modules: Vec::new(), failed: Vec::new(), building: false });

/// What is being compiled right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
    /// The crate that the compiler is at.
    pub now: String,
}

/// Has a lock of its own, because `find` holds the registry for as long as the compiler takes.
static PROGRESS: Mutex<Option<Progress>> = Mutex::new(None);

/// How far compiling is, for whoever waits for it on another thread. `None`: nothing is being compiled.
pub fn progress() -> Option<Progress> {
    PROGRESS.lock().unwrap_or_else(PoisonError::into_inner).clone()
}
fn tell(progress: Option<Progress>) {
    *PROGRESS.lock().unwrap_or_else(PoisonError::into_inner) = progress;
}

/// Compiles what these models still need, so that it is known from the start how much that is. Names that nobody has, or that
/// are at hand already, do not matter, and without `allow_building` it does nothing. What does not compile is found out by
/// `find`, which then says why.
pub fn prepare<'a>(models: impl IntoIterator<Item = &'a str>) {
    let mut missing: Vec<Source> = Vec::new();
    {
        let mut registry = registry();
        if !registry.building {
            return;
        }
        for name in models {
            if registry.loaded(name).is_some() || missing.iter().any(|source| source.models.iter().any(|model| model == name)) {
                continue;
            }
            let source = registry.sources().iter().find(|source| source.models.iter().any(|model| model == name)).cloned();
            let failed = |source: &Source| registry.failed.iter().any(|(failed, _)| *failed == source.name);
            missing.extend(source.filter(|source| !source.file().is_file() && !failed(source)));
        }
    }
    let total = missing.len();
    for (done, source) in missing.iter().enumerate() {
        tell(Some(Progress { done, total, now: source.name.clone() }));
        if let Err(error) = build(source) {
            registry().fail(source, error.to_string());
        }
    }
    tell(None);
}

fn registry() -> MutexGuard<'static, Registry> {
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Uses a module that is linked into this program, as tests do. It comes before any file.
pub fn register(module: &'static Module) {
    let mut registry = registry();
    if !registry.modules.iter().any(|known| std::ptr::eq(*known, module)) {
        registry.modules.push(module);
    }
}
/// Whether a missing or outdated module may be compiled when a board needs it. Off by default: tests must not start a
/// compiler behind anybody's back.
pub fn allow_building(yes: bool) {
    registry().building = yes;
}
/// Looks for models in these folders only.
pub fn set_folders(folders: Vec<PathBuf>) {
    let mut registry = registry();
    (registry.folders, registry.sources) = (Some(folders), None);
    registry.failed.clear();
}
/// Every crate with models, loaded or not.
pub fn all_sources() -> Vec<Source> {
    registry().sources().to_vec()
}

/// A model that is not part of the base. `Ok(None)`: nobody has it. `Err`: there is one, but it cannot be loaded.
pub fn find(name: &str) -> Result<Option<(&'static Model, Make)>, String> {
    let mut registry = registry();
    if let Some(found) = registry.loaded(name) {
        return Ok(Some(found));
    }
    let Some(source) = registry.sources().iter().find(|source| source.models.iter().any(|model| model == name)).cloned() else {
        return Ok(None);
    };
    if let Some((_, why)) = registry.failed.iter().find(|(failed, _)| *failed == source.name) {
        return Err(why.clone());
    }
    let file = source.file();
    let file = if file.is_file() || !registry.building {
        file
    } else {
        tell(Some(Progress { done: 0, total: 1, now: source.name.clone() }));
        let built = build(&source);
        tell(None);
        built.map_err(|e| registry.fail(&source, e.to_string()))?
    };
    let module = load(&file, &source).map_err(|why| registry.fail(&source, why))?;
    registry.modules.push(module);
    let found = registry.loaded(name);
    found
        .map(Some)
        .ok_or_else(|| registry.fail(&source, format!("{} promises the model {name} but does not have it", source.name)))
}

/// The row of a model whose module is in memory already. Loads nothing.
pub fn loaded(name: &str) -> Option<&'static Model> {
    registry().loaded(name).map(|(model, _)| model)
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

impl Registry {
    fn loaded(&self, name: &str) -> Option<(&'static Model, Make)> {
        self.modules.iter().find_map(|module| {
            let part = module.parts().iter().find(|(model, _)| model.name == name).map(|(model, new)| (*model, Make::Part(*new)));
            let chip = || module.processors().iter().find(|(model, _)| model.name == name);
            part.or_else(|| chip().map(|(model, new)| (*model, Make::Processor(*new))))
        })
    }
    fn sources(&mut self) -> &[Source] {
        let folders = self.folders.get_or_insert_with(sources::standard_folders);
        self.sources.get_or_insert_with(|| sources::find(folders))
    }
    fn fail(&mut self, source: &Source, why: String) -> String {
        self.failed.push((source.name.clone(), why.clone()));
        why
    }
}

/// Loads the file of a module. It stays loaded until the program ends, because parts made by it may live as long.
fn load(file: &Path, source: &Source) -> Result<&'static Module, String> {
    let name = &source.name;
    if !file.is_file() {
        return Err(source.why_not_built());
    }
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
