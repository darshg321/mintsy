//! Pieces of what the commands answer. What is not there counts as nothing.
use serde_json::Value;

pub fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}
pub fn number(value: &Value) -> f64 {
    value.as_f64().unwrap_or(0.0)
}
pub fn list(value: &Value) -> std::slice::Iter<'_, Value> {
    value.as_array().map_or(&[][..], Vec::as_slice).iter()
}
pub fn texts(value: &Value) -> Vec<String> {
    list(value).filter_map(Value::as_str).map(str::to_owned).collect()
}
