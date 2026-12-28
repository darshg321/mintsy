//! Settings from outside.
use serde_json::Value;

/// A count that may come as `3` or as `3.0`.
pub fn whole(value: &Value, most: usize) -> Option<usize> {
    value.as_f64().filter(|n| n.fract() == 0.0 && (0.0..=most as f64).contains(n)).map(|n| n as usize)
}
