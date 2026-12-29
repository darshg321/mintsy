//! The parts library, and what a board needs from it.
use crate::args::Args;
use crate::world::Plan;
use kicad::{Coverage, Entry, Head, Kind, Library, Loaded, Source, Status, load_with};
use serde_json::{Map, Value, json};

type Result<T = Value> = std::result::Result<T, String>;

pub fn open() -> Result<Library> {
    Library::open(&Library::users(None))
}

fn line(entry: &Head) -> Value {
    let mut line = json!({ "entry": entry.id, "name": entry.name, "status": entry.status, "description": entry.description });
    if let Some(problem) = &entry.problem {
        line["mistake"] = json!(problem.to_string());
    }
    line
}

pub fn list(args: &Args) -> Result {
    let library = open()?;
    let mut categories: Map<String, Value> = Map::new();
    for entry in library.heads().filter(|entry| args.text("category").is_none_or(|wanted| wanted == entry.category)) {
        let list = categories.entry(entry.category.clone()).or_insert_with(|| json!([]));
        if let Some(list) = list.as_array_mut() {
            list.push(line(entry));
        }
    }
    if categories.is_empty() {
        let mut known: Vec<&str> = library.heads().map(|entry| entry.category.as_str()).collect();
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

/// The entry of this name, or the only one that is like it.
pub fn meant<'a>(library: &'a Library, wanted: &str) -> Result<&'a Head> {
    let found = library.search(wanted);
    let only = if let [only] = found[..] { Some(only) } else { None };
    library.head(wanted).or(only).ok_or_else(|| match found.len() {
        0 => format!("the library has nothing like {wanted}"),
        _ => format!("{wanted} could be {}", found.iter().take(12).map(|entry| entry.id.as_str()).collect::<Vec<_>>().join(", ")),
    })
}

pub fn show(args: &Args) -> Result {
    let library = open()?;
    let head = meant(&library, args.must("entry"))?;
    let mistake = || head.problem.as_ref().map_or_else(|| format!("cannot read {}", head.file), ToString::to_string);
    library.entry(&head.id).map(|entry| brief(&library, entry)).ok_or_else(mistake)
}

pub fn brief(library: &Library, entry: &Entry) -> Value {
    let roots = library.head(&entry.id).map_or_default(super::sheets::roots);
    let place = |cite: &library::Cite| super::sheets::place(cite, &entry.datasheet, &roots);
    let figure = |(name, figure): (&String, &library::Figure)| {
        let mut shown = place(&figure.cite());
        shown["value"] = figure.value.clone();
        (name.clone(), shown)
    };
    let figures: Map<String, Value> = entry.rules.iter().map(figure).collect();
    let pinout = |package: &library::Package| {
        let mut shown = place(&package.cite());
        shown["footprint"] = json!(package.footprint);
        shown["pads"] = json!(package.pads);
        shown
    };
    let pinouts: Vec<Value> = entry.package.iter().map(pinout).collect();
    let sheet = |sheet: &library::Datasheet| {
        let path = sheet.path_in(&roots);
        let file = if host::fs::is_file(&path) { json!(path) } else { json!("not here: `parts fetch` gets it") };
        let mut shown = json!({ "title": sheet.title, "revision": sheet.revision, "url": sheet.link(), "file": file });
        if let Some(remark) = sheet.remark() {
            shown["gone"] = json!(remark);
        }
        shown
    };
    let sheets: Vec<Value> = entry.datasheet.iter().map(sheet).collect();
    json!({
        "compared_with_datasheet": if entry.checked.is_empty() { "by nobody but its author" } else { entry.checked.as_str() }, "pinouts": pinouts,
        "entry": entry.id, "name": entry.name, "description": entry.description, "status": entry.status, "file": library.head(&entry.id).map_or_else(|| entry.file.clone(), |head| head.path.display().to_string()),
        "library": library.head(&entry.id).map(|head| &head.root), "is_your_own": entry.user,
        "not_simulated": entry.leaves_out, "datasheets": sheets, "figures": figures,
    })
}

pub fn missing(args: &Args) -> Result {
    let plan = Plan { path: super::look::board_path(args.must("board")), ..Plan::default() };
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
    let generic = |part: &Coverage| loaded.library.head(&part.entry).is_some_and(|entry| entry.generic);
    let roughly = |part: &&Coverage| {
        part.status == Status::Assumed || part.status == Status::Modelled && part.kind == Kind::Chip && generic(part)
    };
    json!({ "missing": group(&|part| part.status == Status::Unmodelled), "roughly": group(&roughly) })
}
