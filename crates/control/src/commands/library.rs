//! The parts library, and what a board needs from it.
use crate::args::Args;
use crate::world::Plan;
use kicad::{Coverage, Entry, Kind, Library, Loaded, Source, Status, load_with};
use serde_json::{Map, Value, json};

type Result<T = Value> = std::result::Result<T, String>;

fn open() -> Result<Library> {
    Library::open(&Library::user_folders())
}

fn line(entry: &Entry) -> Value {
    json!({ "entry": entry.id, "name": entry.name, "status": entry.status, "description": entry.description })
}

pub fn list(args: &Args) -> Result {
    let library = open()?;
    let mut categories: Map<String, Value> = Map::new();
    for entry in library.entries().iter().filter(|entry| args.text("category").is_none_or(|wanted| wanted == entry.category)) {
        let list = categories.entry(entry.category.clone()).or_insert_with(|| json!([]));
        if let Some(list) = list.as_array_mut() {
            list.push(line(entry));
        }
    }
    if categories.is_empty() {
        let mut known: Vec<&str> = library.entries().iter().map(|entry| entry.category.as_str()).collect();
        known.dedup();
        return Err(format!("no such category; there are {}", known.join(", ")));
    }
    Ok(json!({ "library": categories }))
}

pub fn search(args: &Args) -> Result {
    let library = open()?;
    let found: Vec<Value> = library.search(args.must("text")).into_iter().map(line).collect();
    Ok(json!({ "found": found }))
}

pub fn show(args: &Args) -> Result {
    let library = open()?;
    let wanted = args.must("entry");
    let found = library.search(wanted);
    let only = if let [only] = found[..] { Some(only) } else { None };
    library.entry(wanted).or(only).map(brief).ok_or_else(|| match found.len() {
        0 => format!("the library has nothing like {wanted}"),
        _ => format!("{wanted} could be {}", found.iter().take(12).map(|entry| entry.id.as_str()).collect::<Vec<_>>().join(", ")),
    })
}

pub fn brief(entry: &Entry) -> Value {
    let figure =
        |(name, figure): (&String, &library::Figure)| (name.clone(), json!({ "value": figure.value, "source": figure.source }));
    let figures: Map<String, Value> = entry.rules.iter().map(figure).collect();
    let sheets: Vec<Value> = entry.datasheet.iter().map(|sheet| json!({ "title": sheet.title, "url": sheet.url })).collect();
    json!({
        "entry": entry.id, "name": entry.name, "description": entry.description, "status": entry.status, "file": entry.file,
        "not_simulated": entry.leaves_out, "datasheets": sheets, "figures": figures,
    })
}

pub fn missing(args: &Args) -> Result {
    let plan = Plan { path: args.must("board").into(), ..Plan::default() };
    let loaded = load_with(&plan.path, Source::Schematic, &plan.changes).map_err(|error| format!("{error:#}"))?;
    Ok(json!({ "board": loaded.spec.name, "library_lacks": missing_in(&loaded) }))
}

/// What the library does not have, and what it has only roughly. Parts of the same kind share a line.
pub fn missing_in(loaded: &Loaded) -> Value {
    let group = |wanted: &dyn Fn(&&Coverage) -> bool| -> Vec<Value> {
        let mut lines: Vec<(&str, &str, Vec<&str>)> = Vec::new();
        for part in loaded.coverage.iter().filter(wanted) {
            match lines.iter_mut().find(|(value, why, _)| *value == part.value && *why == part.why) {
                Some((.., parts)) => parts.push(&part.reference),
                None => lines.push((&part.value, &part.why, vec![&part.reference])),
            }
        }
        lines.iter().map(|(value, why, parts)| json!({ "parts": parts, "value": value, "why": why })).collect()
    };
    let generic = |part: &Coverage| loaded.library.entry(&part.entry).is_some_and(|entry| entry.generic);
    let roughly = |part: &&Coverage| {
        part.status == Status::Assumed || part.status == Status::Modelled && part.kind == Kind::Chip && generic(part)
    };
    json!({ "missing": group(&|part| part.status == Status::Unmodelled), "roughly": group(&roughly) })
}
