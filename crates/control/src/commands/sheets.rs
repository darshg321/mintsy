//! Commands about datasheets: get them, compare the library with them, and say where a figure stands.
use super::entry::{brief, chosen, open};
use crate::args::Args;
use crate::progress::say;
use library::{Cite, Datasheet, Head, State, Verdict, Verified, Verifier};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

type Result<T = Value> = std::result::Result<T, String>;

/// Where the documents of an entry may be: with it, or in the library of the program.
pub(super) fn roots(head: &Head) -> Vec<PathBuf> {
    let mut roots = vec![head.root.clone()];
    roots.extend(loader::library_folder().filter(|own| *own != head.root));
    roots
}

pub fn fetch(args: &Args) -> Result {
    let library = open(args)?;
    let saved = args.text("file").map(Path::new);
    let names = args.texts("what");
    if saved.is_some() && names.len() != 1 {
        return Err("`file` is the datasheet of one entry: name that entry".to_owned());
    }
    let heads = chosen(&library, &names, true)?;
    let (mut there, mut fetched, mut failed) = (0, Vec::new(), Vec::new());
    let mut seen: Vec<PathBuf> = Vec::new();
    let of = heads.len();
    for (at, head) in heads.into_iter().enumerate() {
        let draft = match head.draft() {
            Ok(draft) => draft,
            Err(problem) => {
                failed.push(json!({ "entry": head.id, "why": problem.to_string() }));
                continue;
            }
        };
        for (number, sheet) in draft.entry.datasheet.iter().enumerate() {
            // the number of a document stands in it, so nobody knows it yet; the name in the link will do
            let named = (sheet.title == "?").then(|| Datasheet { title: sheet.name_in_link(), ..sheet.clone() });
            let sheet = named.as_ref().unwrap_or(sheet);
            let path = sheet.path_in(&roots(head));
            // several entries can come from one document
            if seen.contains(&path) {
                continue;
            }
            seen.push(path.clone());
            if sheet.state(&path) == State::Right {
                there += 1;
                continue;
            }
            say(&format!("[{}/{of}] {} for {}", at + 1, sheet.title, head.id));
            let got = if sheet.url == "?" {
                Err(format!("the `url` of its [[datasheet]] is still to be filled in, in {}", head.path.display()))
            } else {
                saved.map_or_else(|| sheet.fetch(&path), |file| sheet.accept(file, &path))
            };
            let noted =
                got.and_then(|hash| if sheet.sha256.is_empty() { draft.note(head, number, &sheet.title, &hash) } else { Ok(()) });
            match noted {
                Ok(()) => fetched.push(json!({ "entry": head.id, "title": sheet.title, "file": path })),
                Err(why) => failed.push(json!({ "entry": head.id, "title": sheet.title, "why": why })),
            }
        }
    }
    Ok(json!({ "good": failed.is_empty(), "there_already": there, "fetched": fetched, "failed": failed }))
}

/// The facts of one kind, each with the page to look at.
pub(super) fn facts(verified: &Verified, verdict: Verdict) -> Vec<Value> {
    let found = verified.facts.iter().filter(|fact| fact.verdict == verdict);
    found.map(|fact| json!({ "field": fact.what, "message": fact.why, "page": fact.page })).collect()
}

pub fn verify(args: &Args) -> Result {
    const KINDS: [(&str, Verdict); 4] = [
        ("agree", Verdict::Agrees),
        ("to_be_checked_by_eye", Verdict::ByEye),
        ("not_cited", Verdict::NotCited),
        ("wrong", Verdict::Wrong),
    ];
    let library = open(args)?;
    let names = args.texts("what");
    let whole = args.flag("full") || names.len() == 1;
    let mut verifier = Verifier::default();
    let (mut lines, mut good, mut done, mut without) = (Vec::new(), true, 0, Vec::new());
    let mut sums: Map<String, Value> = KINDS.iter().map(|(name, _)| ((*name).to_owned(), 0.into())).collect();
    for head in chosen(&library, &names, true)? {
        let entry = match head.draft() {
            Ok(draft) => draft.entry,
            Err(problem) => {
                good = false;
                lines.push(json!({ "entry": head.id, "wrong": [brief(&problem)] }));
                continue;
            }
        };
        if entry.generic {
            continue; // stands for parts that nobody has looked at
        }
        if entry.datasheet.is_empty() {
            without.push(head.id.as_str());
            continue;
        }
        let verified = verifier.verify(&entry, &roots(head));
        let checked = if entry.checked.is_empty() { "by nobody but its author" } else { entry.checked.as_str() };
        let mut line = json!({ "entry": head.id, "checked": checked });
        for (name, verdict) in KINDS {
            let count = verified.count(verdict);
            sums[name] = (sums[name].as_u64().unwrap_or(0) + count as u64).into();
            let listed = count > 0 && (verdict == Verdict::Wrong || whole && verdict != Verdict::Agrees);
            line[name] = if listed { json!(facts(&verified, verdict)) } else { json!(count) };
        }
        if !verified.documents.is_empty() {
            line["documents"] = json!(verified.documents);
        }
        good &= verified.passed();
        done += u32::from(verified.passed());
        // of those that are done, only how many there are
        if whole || !verified.passed() {
            lines.push(line);
        }
    }
    if names.len() == 1 {
        let mut line = lines.pop().ok_or_else(|| format!("{} has no datasheet: its figures are assumed", names[0]))?;
        line["good"] = json!(good);
        return Ok(line);
    }
    Ok(json!({ "good": good, "figures_and_pinouts": sums, "entries_done": done, "entries": lines, "without_datasheet": without }))
}

/// Where a figure or pinout stands, with links that open the document at its page.
pub(super) fn place(cite: &Cite, sheets: &[Datasheet], roots: &[PathBuf]) -> Value {
    let mut place = json!({ "source": cite.source });
    let sheet = sheets.iter().find(|sheet| sheet.title == cite.datasheet).or(sheets.first());
    if let (Some(page), Some(sheet)) = (cite.page.filter(|page| *page > 0), sheet) {
        place["page"] = json!(page);
        place["quote"] = json!(cite.quote.join(" | "));
        place["link"] = json!(format!("{}#page={page}", sheet.link()));
        let path = sheet.path_in(roots);
        if host::fs::is_file(&path) {
            place["open"] = json!(format!("file://{}#page={page}", path.display()));
        }
    }
    if !cite.derived.is_empty() {
        place["derived"] = json!(cite.derived);
    }
    place
}
