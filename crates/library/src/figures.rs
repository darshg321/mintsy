//! How a model reads the figures of its entry.
use crate::Library;
use serde_json::{Map, Value};

/// The params of a part, and for everything they leave out the built-in entry of its model.
///
/// Parts that come from a schematic carry all figures of their entry as params, so a `board.toml` or an entry in a
/// user's folder can change any of them. Plug-in modules and tests name just the model.
#[derive(Debug, Clone, Copy)]
pub struct Figures<'a> {
    params: &'a Map<String, Value>,
    entry: Option<&'static crate::Entry>,
}

impl<'a> Figures<'a> {
    pub fn of(model: &str, params: &'a Map<String, Value>) -> Self {
        let library = Library::built_in().ok();
        let entry = library.and_then(|library| library.entries().iter().find(|entry| entry.model == model && !entry.generic));
        Self { params, entry }
    }

    pub fn value(&self, key: &str) -> Option<&'a Value> {
        let from_entry = || self.entry?.rules.get(key).map(|figure| &figure.value);
        self.params.get(key).or_else(from_entry)
    }
    /// 0 when nobody knows; the model table says which figures an entry must have, so that does not happen.
    pub fn number(&self, key: &str) -> f64 {
        self.value(key).and_then(Value::as_f64).unwrap_or(0.0)
    }
    /// A list of numbers.
    pub fn list(&self, key: &str) -> Vec<f64> {
        self.value(key).and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_f64).collect()
    }
    /// `[low, high]`
    pub fn range(&self, key: &str) -> [f64; 2] {
        <[f64; 2]>::try_from(self.list(key)).unwrap_or_default()
    }
    /// A time in microseconds, as nanoseconds.
    pub fn micros(&self, key: &str) -> u64 {
        (self.number(key) * 1e3).round() as u64
    }
}
