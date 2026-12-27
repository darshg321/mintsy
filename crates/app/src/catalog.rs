//! `boardsim parts`: what the parts library knows, and how far it can be trusted.
use kicad::{Entry, Library, Loaded};
use serde_json::{Map, Value, json};
use std::process::ExitCode;

/// A word like "gyro" can fit many entries: then a list helps more than pages of rules.
const MOST_IN_FULL: usize = 3;

fn open() -> Result<Library, String> {
    Library::open(&Library::user_folders())
}

pub fn list() -> Result<ExitCode, String> {
    let library = open()?;
    print!("{}", table(library.entries()));
    println!("\nverified  tested against its datasheet and with a real driver talking to it");
    println!("tested    tested against its datasheet");
    println!("assumed   typical figures, not from the part's own datasheet");
    println!("\nMore about one part: boardsim parts show NAME");
    Ok(ExitCode::SUCCESS)
}

pub fn show(text: &str) -> Result<ExitCode, String> {
    let library = open()?;
    let found = library.search(text);
    if found.is_empty() {
        println!("The library has nothing like \"{text}\". Everything it has: boardsim parts");
        return Ok(ExitCode::from(1));
    }
    if found.len() > MOST_IN_FULL {
        let found: Vec<Entry> = found.into_iter().cloned().collect();
        print!("{}", table(&found));
    } else {
        print!("{}", found.into_iter().map(describe).collect::<Vec<_>>().join("\n"));
    }
    Ok(ExitCode::SUCCESS)
}

/// Models behind an entry. Each way to recognise the part may name its own.
fn models(entry: &Entry) -> Vec<&str> {
    let mut models: Vec<&str> =
        std::iter::once(&entry.model).chain(entry.matches.iter().map(|m| &m.model)).map(String::as_str).collect();
    models.retain(|m| !m.is_empty());
    models.sort_unstable();
    models.dedup();
    models
}

/// One line about where the figures come from.
fn source(entry: &Entry) -> String {
    let first = entry.datasheet.first().map(|d| d.title.as_str());
    match (first, entry.datasheet.len()) {
        (Some(title), 1) => title.to_owned(),
        (Some(title), count) => format!("{title} and {} more", count - 1),
        (None, _) if entry.generic => "any part without an entry of its own".to_owned(),
        (None, _) => "no datasheet".to_owned(),
    }
}

fn table(entries: &[Entry]) -> String {
    let width = |of: &dyn Fn(&Entry) -> usize| entries.iter().map(of).max().unwrap_or(0);
    let id = width(&|e| e.id.chars().count());
    let name = width(&|e| e.name.chars().count());
    let model = width(&|e| models(e).join(", ").chars().count());
    let mut out = String::new();
    let mut category = "";
    for entry in entries {
        if entry.category != category {
            out += &format!("{}{}\n", if category.is_empty() { "" } else { "\n" }, entry.category);
            category = &entry.category;
        }
        let own = if entry.user { "  (your own)" } else { "" };
        out += &format!(
            "  {:<id$}  {:<name$}  {:<8}  {:<model$}  {}{own}\n",
            entry.id,
            entry.name,
            entry.status.to_string(),
            models(entry).join(", "),
            source(entry)
        );
    }
    out
}

fn describe(entry: &Entry) -> String {
    let mut lines = vec![
        ("status", entry.status.to_string()),
        ("maker", entry.manufacturer.clone()),
        ("part numbers", entry.parts.join(", ")),
        ("LCSC", entry.lcsc.join(", ")),
        ("logic family", entry.family.clone()),
        ("model", models(entry).join(", ")),
        ("not simulated", entry.leaves_out.clone()),
    ];
    for sheet in &entry.datasheet {
        let revision = if sheet.revision.is_empty() { String::new() } else { format!(", revision {}", sheet.revision) };
        lines.extend([("datasheet", format!("{}{revision}", sheet.title)), ("", sheet.url.clone())]);
    }
    lines.push(("file", entry.file.clone()));
    let mut out = format!("{}\n{}\n\n", entry.name, entry.description);
    for (label, text) in lines.iter().filter(|(_, text)| !text.is_empty()) {
        out += &format!("  {label:<14}{text}\n");
    }
    if !entry.rules.is_empty() {
        let width = entry.rules.keys().map(String::len).max().unwrap_or(0);
        out += "\n  Rules, and where the datasheet says so\n";
        for (rule, figure) in &entry.rules {
            out += &format!("  {rule:<width$}  {}  {}\n", figure.value, figure.source);
        }
    }
    out
}

/// Library entries by reference, for the page. `null` for a chip the library does not know.
pub fn for_page(loaded: &Loaded) -> Value {
    let library = &loaded.library;
    let mut parts = Map::new();
    for part in &loaded.coverage {
        match library.entry(&part.entry) {
            Some(entry) => _ = parts.insert(part.reference.clone(), brief(entry)),
            None if part.kind == kicad::Kind::Chip => _ = parts.insert(part.reference.clone(), Value::Null),
            None => {}
        }
    }
    // Plug-in modules are not in the schematic; the harness names their model.
    for plug in loaded.spec.parts.iter().filter(|p| p.external) {
        let entry = library.entries().iter().find(|e| e.category == "modules" && models(e).contains(&plug.model.as_str()));
        if let Some(entry) = entry {
            parts.insert(plug.reference.clone(), brief(entry));
        }
    }
    parts.into()
}

fn brief(entry: &Entry) -> Value {
    json!({
        "name": entry.name, "description": entry.description, "manufacturer": entry.manufacturer, "status": entry.status,
        "generic": entry.generic, "leaves_out": entry.leaves_out, "datasheet": entry.datasheet, "rules": entry.rules,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> &'static Library {
        Library::built_in().unwrap()
    }

    #[test]
    fn the_table_groups_and_aligns() {
        let gyro = library().entry("icm42688p").unwrap().clone();
        let flash = library().entries().iter().find(|e| e.category == "memory").unwrap().clone();
        let text = table(&[flash, gyro]);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!((lines[0], lines[2], lines[3]), ("memory", "", "sensors"), "{text}");
        let status = |line: &str| ["verified", "tested", "assumed"].iter().find_map(|s| line.find(s)).unwrap();
        assert_eq!(status(lines[1]), status(lines[4]), "{text}");
    }

    #[test]
    fn a_part_shows_its_rules_with_their_source() {
        let text = describe(library().entry("icm42688p").unwrap());
        for wanted in
            ["ICM-42688-P\n", "status        verified", "DS-000347, revision 1.2", "https://", "spi_max_hz", "24000000  table 6"]
        {
            assert!(text.contains(wanted), "{wanted} is missing in\n{text}");
        }
        assert!(!text.contains("logic family"), "empty fields are left out");
    }
}
