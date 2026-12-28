//! Every model of the library linked into one program, for tests. The program itself loads them from files.
use board::{Module, Part, PartSpec};

const MODULES: &[&Module] = &[&bmp280::MODULE];

/// From here on models come from this program and not from files. Call it before a board is loaded.
pub fn register() {
    MODULES.iter().for_each(|module| loader::register(module));
}

/// The behaviour of any part, for `Fabric::new`. A test that writes its parts down by hand gets the figures it leaves out from
/// the entry of the model, as the parts of a real board have them.
pub fn model(spec: &PartSpec) -> Option<Box<dyn Part>> {
    register();
    if loader::loaded(&spec.model).is_none() {
        return parts::model(spec);
    }
    let library = library::Library::built_in().unwrap_or_else(|why| panic!("{why}"));
    let mut spec = spec.clone();
    let entry = library.entries().iter().find(|entry| entry.model == spec.model);
    for (name, value) in entry.map(library::Entry::defaults).into_iter().flatten() {
        spec.params.entry(name).or_insert(value);
    }
    parts::model(&spec)
}
