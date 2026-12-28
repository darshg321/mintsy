//! What parts say about themselves, to find numbers without a unit: `states BOARD...`
use control::{Desk, Keep};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

fn main() -> Result<(), String> {
    linked::register();
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for board in std::env::args().skip(1) {
        let desk = Desk::new(Keep::Here, None);
        let given = |value: Value| if let Value::Object(map) = value { map } else { Map::new() };
        desk.call("load", given(json!({ "board": board, "temporary": true })))?;
        desk.call("run", given(json!({ "seconds": 0.5 })))?;
        let live = desk.session().ok_or("no session")?.1.live();
        for part in &live.spec.parts {
            let state = &live.describe["parts"][&part.reference]["state"];
            walk(&part.model, "", state, &mut seen);
            walk(&part.model, "status", &live.status[&part.reference], &mut seen);
        }
        let plugs = desk.call("plugs", Map::new())?;
        println!("{plugs:#}");
        desk.end();
    }
    for (key, value) in &seen {
        println!("{key} = {value}");
    }
    Ok(())
}
fn walk(model: &str, key: &str, value: &Value, seen: &mut BTreeMap<String, String>) {
    match value {
        Value::Object(fields) => fields.iter().for_each(|(name, value)| walk(model, &format!("{key} {name}"), value, seen)),
        Value::Array(list) => {
            if let Some(first) = list.first() {
                walk(model, &format!("{key}[]"), first, seen);
            }
        }
        _ => _ = seen.insert(format!("{model}{key}"), value.to_string().chars().take(50).collect()),
    }
}
