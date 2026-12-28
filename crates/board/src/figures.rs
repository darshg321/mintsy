//! How a model reads the figures of its part.
use serde_json::{Map, Value};

/// The figures of the part's library entry, with whatever the board or the user has changed.
#[derive(Debug, Clone, Copy)]
pub struct Figures<'a>(&'a Map<String, Value>);

impl<'a> Figures<'a> {
    pub fn new(params: &'a Map<String, Value>) -> Self {
        Self(params)
    }
    pub fn value(&self, key: &str) -> Option<&'a Value> {
        self.0.get(key)
    }
    /// 0 when nobody knows; the model says which figures an entry must have, so that does not happen.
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
