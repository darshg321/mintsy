//! Figures of an entry that a model has a value of its own for.
use board::PartSpec;
use serde_json::Value;

/// A param like `supply = [3.0, 5.5]`, each half of it with something in its place.
pub fn pair(spec: &PartSpec, key: &str, otherwise: [f64; 2]) -> [f64; 2] {
    let at = |place: usize| spec.params.get(key).and_then(|list| list.get(place)).and_then(Value::as_f64);
    [0, 1].map(|place| at(place).unwrap_or(otherwise[place]))
}
