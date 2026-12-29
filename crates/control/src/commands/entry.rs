//! Commands for whoever adds parts to the library: make an entry or a model, and see what is wrong or missing.
use super::sheets::{facts, roots};
use crate::args::Args;
use crate::progress::say;
use kicad::Library;
use library::{Draft, Head, Problem, Unknown, Verdict, Verified, Verifier, models};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

type Result<T = Value> = std::result::Result<T, String>;

/// Names in a message.
const SHORT: usize = 12;

// ---- making -------------------------------------------------------------------------------------------------------------------

pub fn new(args: &Args) -> Result {
    let (part, model) = (args.text("part"), args.text("model"));
    let into = match args.text("into") {
        Some(folder) => PathBuf::from(folder),
        None => loader::user_folders().into_iter().next().ok_or("there is no home folder: name a library folder with `into`")?,
    };
    host::fs::create_dir_all(&into).map_err(|error| format!("cannot make {}: {error}", into.display()))?;
    let into = host::fs::canonicalize(&into).map_err(|error| format!("{}: {error}", into.display()))?;
    loader::refresh(Some(&into));
    let part = match (part, args.text("board")) {
        (Some(part), Some(board)) => Some(from_board(part, &super::look::board_path(board))?),
        (Some(part), None) => return Err(format!("which board is {part} on? `parts new {part} BOARD`")),
        (None, _) => None,
    };
    if part.is_none() && model.is_none() {
        return Err("name a part and its board, for an entry, or a `model`, for a crate that simulates something new".to_owned());
    }
    // a model that is there is only named in the entry; any other gets a crate
    let known = |name: &str| models::all().any(|model| model.name == name) || loader::promised(name);
    let roles = part.as_ref().map_or_default(library::roles);
    let example = library::Example::choose(args.text("example"), &roles);
    let new_crate = match model.filter(|name| !known(name)) {
        Some(name) => Some(library::new_crate(name, example, &roles, &into)?),
        None if part.is_none() => {
            return Err(format!("there is a model {} already: `parts models` shows it", model.unwrap_or_default()));
        }
        None => None,
    };
    let (mut result, mut next) = (json!({}), Vec::new());
    if let Some(folder) = &new_crate {
        result["model"] = json!({ "crate": folder, "source": folder.join("src/lib.rs"), "test": folder.join("tests/chip.rs") });
    }
    if let Some(part) = &part {
        loader::refresh(Some(&into));
        let row = if new_crate.is_some() { None } else { model.map(models::need).transpose()? };
        // the example says which figures it needs, but nobody has compiled it yet
        let needs = row.map_or_else(|| example.needs(), |row| row.needs.to_vec());
        let file = library::entry_file(part, model, &into)?;
        if host::fs::exists(&file) {
            result["is_there_already"] = json!(true);
        } else {
            library::new_entry(part, model.map(|name| (name, row, &needs[..])), &into)?;
        }
        let id = file.parent().and_then(Path::file_name).unwrap_or_default().to_string_lossy().into_owned();
        let head =
            Library::open(&with(&into))?.head(&id).cloned().ok_or_else(|| format!("{} was not found again", file.display()))?;
        let problems = head.draft().map_or_else(|problem| vec![problem], |draft| draft.problems);
        result["entry"] = json!(id);
        result["file"] = json!(file);
        result["still_to_fill_in"] = problems.iter().map(brief).collect();
        next.push(format!("fill in {} from the datasheet, with page and quote", file.display()));
        next.push(format!("`parts fetch {id}` gets the datasheet once its `url` is there"));
        next.push(format!("`parts check {id}` says what is wrong or missing"));
    }
    if let (Some(folder), Some(name)) = (&new_crate, model) {
        next.push(format!(
            "change the example in {} into the {name}; `parts check` compiles it and runs its tests",
            folder.display()
        ));
    }
    if new_crate.is_some() {
        next.push("`parts guide` with `entry`, `model` or `test` is a short reference for each of them".to_owned());
    }
    next.push("`reset` a running board, or `load` it: it sees new entries and models by itself".to_owned());
    if !Library::users(None).iter().any(|shelf| host::fs::canonicalize(&shelf.folder).is_ok_and(|folder| folder == into)) {
        let why =
            "is not searched for every board: name it with `into`, put it beside a board as `library`, or into BOARDSIM_LIBRARY";
        next.push(format!("{} {why}", into.display()));
    }
    result["next"] = json!(next);
    Ok(result)
}

/// The folders of the user, and this one.
fn with(folder: &Path) -> Vec<library::Shelf> {
    let mut shelves = Library::users(None);
    if !shelves.iter().any(|shelf| host::fs::canonicalize(&shelf.folder).is_ok_and(|own| own == folder)) {
        shelves.push(library::Shelf { folder: folder.to_owned(), user: true, index: false });
    }
    shelves
}

fn from_board(wanted: &str, board: &Path) -> Result<Unknown> {
    let components = kicad::components(board).map_err(|error| format!("{error:#}"))?;
    let is = |part: &&kicad::Component| part.reference == wanted || part.symbol == wanted || part.value == wanted;
    let part = components.iter().find(is).ok_or_else(|| {
        let all: Vec<&str> = components.iter().map(|part| part.reference.as_str()).collect();
        format!("the board has no part or symbol {wanted}; it has {}", all.join(", "))
    })?;
    let pad = |pin: &kicad::Pin| library::Pad { number: pin.number.clone(), name: pin.function.clone(), kind: pin.kind.clone() };
    Ok(Unknown {
        reference: part.reference.clone(),
        value: part.value.clone(),
        symbol: part.symbol.clone(),
        footprint: part.footprint.clone(),
        description: part.description.clone(),
        fields: part.fields.iter().map(|(name, value)| (name.clone(), value.clone())).collect(),
        pads: part.pins.iter().map(pad).collect(),
        drawn: kicad::shape::drawn(part),
    })
}

pub fn guide(args: &Args) -> Result {
    let text = match args.must("about") {
        "entry" => include_str!("../../guide/entry.txt"),
        "model" => include_str!("../../guide/model.txt"),
        _ => include_str!("../../guide/test.txt"),
    };
    Ok(json!({ "guide": text }))
}

pub fn list_models(args: &Args) -> Result {
    if let Some(part) = args.text("part") {
        let board =
            args.text("board").ok_or_else(|| format!("which board is {part} on? `parts models --part {part} --board BOARD`"))?;
        return models_for(&from_board(part, &super::look::board_path(board))?);
    }
    let like = args.text("like").unwrap_or_default().to_ascii_lowercase();
    let fits = |name: &str| name.to_ascii_lowercase().contains(&like);
    let whole = |model: &models::Model| json!({ "model": model.name, "pins": model.roles, "figures_it_needs": model.needs });
    loader::refresh(None);
    let with_code = loader::all_sources().into_iter().flat_map(|source| source.models).filter(|name| fits(name));
    let base = models::all().filter(|model| fits(model.name));
    let result = if like.is_empty() {
        // loading every model would take longer than anybody wants to wait for a list
        json!({ "models": base.map(|model| model.name).collect::<Vec<_>>(), "with_code": with_code.collect::<Vec<_>>() })
    } else {
        let one = |name: String| models::need(&name).map_or_else(|why| json!({ "model": name, "why_not_shown": why }), whole);
        json!({ "models": base.map(whole).chain(with_code.map(one)).collect::<Vec<_>>() })
    };
    if result["models"].as_array().is_none_or(Vec::is_empty) {
        return Err(format!("no model is called like {like}; without `like` there is a list of all"));
    }
    Ok(result)
}

/// The models without code of their own, those first that know the pins of the part. What none of them can do needs a new one.
fn models_for(part: &Unknown) -> Result {
    loader::refresh(None);
    let mut fitting: Vec<(library::Fit, &models::Model)> = models::all()
        .filter(|model| !model.external && !model.roles.is_empty())
        .map(|model| (library::fit(part, model), model))
        .collect();
    // stable: the table has the usual ones first
    fitting.sort_by_key(|(fit, _)| (fit.lacking, std::cmp::Reverse(fit.known)));
    let of = part.pads.len();
    let shown = |(fit, model): &(library::Fit, &models::Model)| {
        json!({
            "model": model.name, "about": models::about(model.name), "pins": model.roles, "figures_it_needs": model.needs, "knows_pins": fit.known, "of": of, "fits": fit.lacking == 0,
        })
    };
    let own: Vec<String> = loader::all_sources().into_iter().flat_map(|source| source.models).collect();

    // somebody has begun already
    let library = loader::user_folders().into_iter().next();
    let file = library.and_then(|library| library::entry_file(part, None, &library).ok()).filter(|file| host::fs::is_file(file));
    let entry = file.as_deref().and_then(Path::parent).and_then(Path::file_name).map(|id| id.to_string_lossy().into_owned());
    Ok(json!({
        "part": part.reference, "value": part.value, "models": fitting.iter().map(shown).collect::<Vec<_>>(), "with_code": own,
        "entry_there_already": entry,
    }))
}

// ---- writing ------------------------------------------------------------------------------------------------------------------

/// The text of an entry with what is wrong and what is missing in it. With `text` that is written first.
pub fn edit(args: &Args) -> Result {
    let wanted = [args.must("entry").to_owned()];
    let mut library = open(args)?;
    let head = chosen(&library, &wanted, false)?[0];
    let id = head.id.clone();
    // the copy that a project has follows the entry in the user's library, so that is the one to change
    let is_copy = head.path.parent().is_some_and(|folder| project::original(&head.root, folder).is_some());
    let open = || {
        loader::refresh(None);
        if is_copy { Library::open(&Library::users(None)) } else { open(args) }
    };
    if is_copy {
        library = open()?;
    }
    let gone = || format!("{id} was not found again");
    let mut written = None;
    if let Some(text) = args.text("text") {
        let head = library.head(&id).ok_or_else(gone)?;
        let file = if head.user { head.path.clone() } else { place_of_own(head)? };
        let text = if text.ends_with('\n') { text.to_owned() } else { format!("{text}\n") };
        project::disk::write(&file, text.as_bytes())?;
        written = Some(!head.user);
        library = open()?;
    }
    let head = library.head(&id).ok_or_else(gone)?;
    let text = host::fs::read_to_string(&head.path).map_err(|error| format!("{}: {error}", head.path.display()))?;
    let mut result = judged(head, &mut Verifier::default(), &[], Vec::new());
    result["file"] = json!(head.path);
    result["is_your_own"] = json!(head.user);
    if !head.user {
        result["note"] = json!("it belongs to the program: with `text` an entry of your own takes its place");
    } else if written == Some(true) {
        result["note"] = json!("this entry of your own takes the place of the one that came with the program");
    }
    if let Ok(draft) = head.draft() {
        result["datasheets"] = brief_sheets(head, &draft);
        if let Ok(row) = models::need(&draft.entry.model) {
            result["model"] = json!({ "name": row.name, "pins": row.roles, "figures_it_needs": row.needs });
        }
    }
    result["text"] = json!(text);
    Ok(result)
}

/// Where an entry of the user goes that takes the place of one of the program.
fn place_of_own(head: &Head) -> Result<PathBuf> {
    let own = loader::user_folders().into_iter().next().ok_or("there is no home folder for parts of your own")?;
    let inside = head.path.strip_prefix(&head.root).map_err(|_| format!("{} is in no library", head.path.display()))?;
    Ok(own.join(inside))
}

fn brief_sheets(head: &Head, draft: &Draft) -> Value {
    let roots = roots(head);
    let one = |sheet: &library::Datasheet| {
        let file = sheet.path_in(&roots);
        json!({ "title": sheet.title, "url": if sheet.url == "?" { sheet.url.clone() } else { sheet.link() }, "gone": sheet.remark(), "file": host::fs::is_file(&file).then_some(file) })
    };
    draft.entry.datasheet.iter().map(one).collect()
}

// ---- checking -----------------------------------------------------------------------------------------------------------------

pub(super) fn brief(problem: &Problem) -> Value {
    json!({ "line": problem.line, "field": problem.field, "message": problem.message })
}

/// The entries that are meant: those named, or the user's own, or with `everything` all there are.
pub(super) fn chosen<'a>(library: &'a Library, names: &[String], everything: bool) -> Result<Vec<&'a Head>> {
    if names.is_empty() {
        let all: Vec<&Head> = library.heads().filter(|head| everything || head.user).collect();
        if all.is_empty() {
            return Err(
                "there are no parts of your own in ~/.config/boardsim/library or BOARDSIM_LIBRARY: name an entry".to_owned()
            );
        }
        return Ok(all);
    }
    let one = |name: &String| {
        let found = library.search(name);
        let only = if let [only] = found[..] { Some(only) } else { None };
        library.head(name).or(only).ok_or_else(|| match found.len() {
            0 => format!("the library has nothing like {name}"),
            _ => format!(
                "{name} could be {}",
                found.iter().take(SHORT).map(|head| head.id.as_str()).collect::<Vec<_>>().join(", ")
            ),
        })
    };
    names.iter().map(one).collect()
}

/// The library, with the folder `into` if one is named.
pub(super) fn open(args: &Args) -> Result<Library> {
    let Some(folder) = args.text("into") else {
        loader::refresh(None);
        return Library::open(&Library::users(None));
    };
    let folder = host::fs::canonicalize(folder).map_err(|error| format!("{folder}: {error}"))?;
    loader::refresh(Some(&folder));
    Library::open(&with(&folder))
}

pub fn check(args: &Args) -> Result {
    let library = open(args)?;
    let mut verifier = Verifier::default();
    let heads = chosen(&library, &args.texts("what"), false)?;
    let mut entries: Vec<Value> = heads.into_iter().map(|head| check_one(head, &mut verifier)).collect();
    if entries.len() == 1 {
        return Ok(entries.remove(0));
    }
    Ok(json!({ "good": entries.iter().all(|entry| entry["good"] == true), "entries": entries }))
}

fn check_one(head: &Head, verifier: &mut Verifier) -> Value {
    let mut wrong: Vec<Value> = Vec::new();
    // its models first: the entry is held against them
    let models = head.draft().map_or_default(|draft| draft.models());
    let is_wanted = |source: &loader::Source| source.models.iter().any(|own| models.contains(own));
    let crates: Vec<Value> = loader::all_sources()
        .iter()
        .filter(|source| is_wanted(source))
        .map(|source| check_crate(head, source, &mut wrong))
        .collect();
    judged(head, verifier, &crates, wrong)
}

/// What is wrong in an entry besides `wrong`, and what is missing. `crates`: what is known about its models by now.
fn judged(head: &Head, verifier: &mut Verifier, crates: &[Value], mut wrong: Vec<Value>) -> Value {
    let mut result = json!({ "entry": head.id, "file": head.file, "good": false, "model": crates });
    let draft = match head.draft() {
        Ok(draft) => draft,
        Err(problem) => {
            result["wrong"] = json!([brief(&problem)]);
            return result;
        }
    };
    wrong.extend(draft.problems.iter().map(brief));
    if draft.problems.is_empty() {
        for own in &draft.entry.matches {
            match parts::trial(&draft.entry.resolve(own)) {
                Ok(Some(trial)) => {
                    wrong.extend(trial.problems().into_iter().map(|why| json!({ "field": "on a bench", "message": why })));
                    result["on_a_bench"] = json!(trial);
                }
                Ok(None) => {}
                Err(why) => wrong.push(json!({ "field": "model", "message": why })),
            }
        }
    }
    let verified = verifier.verify(&draft.entry, &roots(head));
    wrong.extend(facts(&verified, Verdict::Wrong));
    let wrong_count = wrong.len();
    result["good"] = json!(wrong_count == 0);
    result["wrong"] = json!(wrong);
    let missing = missing(&draft, &verified);
    let done = wrong_count == 0 && missing.is_empty();
    result["state"] = json!(match (wrong_count, done, draft.entry.checked.is_empty()) {
        (0, true, true) =>
            "done, as far as its author can take it; somebody else may compare it with the datasheet and write `checked`",
        (0, true, false) => "done",
        (0, ..) => "it works; what is missing keeps others from relying on it",
        _ => "not usable before the wrong things are repaired",
    });
    result["missing"] = json!(missing);
    result["datasheet"] = json!({
        "agree": verified.count(Verdict::Agrees), "to_be_checked_by_eye": verified.count(Verdict::ByEye),
        "not_cited": verified.count(Verdict::NotCited), "wrong": verified.count(Verdict::Wrong),
    });
    result
}

/// Compiles the crate if that is necessary, and runs its tests if it is one of the user's.
fn check_crate(head: &Head, source: &loader::Source, wrong: &mut Vec<Value>) -> Value {
    let mut about = json!({ "crate": source.folder, "compiles": true });
    if !host::fs::is_file(source.file()) {
        let mut compiled = super::compile(std::slice::from_ref(source));
        if compiled["good"] != true {
            wrong.push(compiled["failed"][0].take());
            about["compiles"] = json!(false);
            return about;
        }
    }
    if !head.user || !source.folder.starts_with(&head.root) {
        return about;
    }
    say(&format!("running the tests of {}", source.name));
    match loader::test(source, &head.root) {
        Ok(tested) => {
            about["tests_passed"] = json!(tested.passed);
            if !tested.failed.is_empty() {
                let told = |line: &&str| {
                    ["  left", " right"].iter().any(|start| line.starts_with(start)) || line.contains("panicked at")
                };
                let said: Vec<&str> = tested.output.lines().filter(told).collect();
                wrong.push(
                    json!({ "field": "tests", "message": format!("failed: {}", tested.failed.join(", ")), "output": said }),
                );
            }
        }
        Err(error) => wrong.push(json!({ "field": "tests", "message": error.message, "output": error.end() })),
    }
    about
}

/// What an entry works without, and nobody can rely on without it.
fn missing(draft: &Draft, verified: &Verified) -> Vec<String> {
    let entry = &draft.entry;
    let mut missing = Vec::new();
    if entry.generic {
        return missing;
    }
    if entry.datasheet.is_empty() {
        missing.push("a [[datasheet]]: without one nobody can check the figures, and the status stays \"assumed\"".to_owned());
    }
    missing.extend(verified.documents.iter().cloned());
    let uncited: Vec<&str> =
        verified.facts.iter().filter(|fact| fact.verdict == Verdict::NotCited).map(|fact| fact.what.as_str()).collect();
    if !uncited.is_empty() {
        missing.push(format!("page and quote of {}", uncited.join(", ")));
    }
    for (name, text) in [("manufacturer", &entry.manufacturer), ("leaves_out", &entry.leaves_out)] {
        if text.is_empty() {
            missing.push(format!("`{name}`"));
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    /// A reference that names what is not there is worse than none.
    #[test]
    fn the_guides_name_what_there_is() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let read = |file: &&str| std::fs::read_to_string(root.join(file)).unwrap_or_else(|why| panic!("{file}: {why}"));
        let sources: String = [
            "crates/kit/src/bus/shell.rs",
            "crates/kit/src/bus/mod.rs",
            "crates/board/src/part.rs",
            "crates/testbench/src/lib.rs",
            "crates/loader/src/lib.rs", // testbench::register
        ]
        .iter()
        .map(read)
        .collect();
        let shell = read(&"crates/kit/src/bus/shell.rs");
        let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let (mut calls, mut keys) = (0, 0);
        for text in [include_str!("../../guide/model.txt"), include_str!("../../guide/test.txt")] {
            for (at, _) in text.match_indices('(') {
                let name = text[..at].rsplit(|c| !is_word(c)).next().unwrap_or_default();
                if name.starts_with(|c: char| c.is_ascii_lowercase()) {
                    let there = ["(", "<"].iter().any(|end| sources.contains(&format!("fn {name}{end}")));
                    assert!(there, "there is no function {name}");
                    calls += 1;
                }
            }
            for name in text.split("const ").skip(1).filter_map(|rest| rest.split(|c| !is_word(c)).next()) {
                assert!(shell.contains(&format!("const {name}:")), "there is no {name}");
            }
        }
        let entry = include_str!("../../guide/entry.txt");
        let figures = entry.split("kit::bus::shell):").nth(1).unwrap();
        for word in figures.split(|c| !is_word(c)).filter(|word| word.contains('_') && !word.starts_with("supply_vdd")) {
            assert!(shell.contains(&format!("\"{word}\"")), "the shell reads no figure {word}");
            keys += 1;
        }
        assert!(calls > 40 && keys > 10, "{calls} calls, {keys} figures");
    }
}
