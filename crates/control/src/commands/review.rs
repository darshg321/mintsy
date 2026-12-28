//! The review of the layout, and the makers it knows.
use super::Answer;
use crate::args::Args;
use crate::world::World;
use kicad::layout::Layout;
use kicad::{Changes, Loaded, Source};
use review::{Area, Board, Maker, Review, Verdict, Wish};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

type Result<T = Value> = std::result::Result<T, String>;

/// The maker of whom most boards of this kind are ordered.
const USUAL: &str = "jlcpcb";
/// Places of a remark in the short form.
const PLACES: usize = 3;

/// The user's own come first and may replace ours.
fn folders() -> Vec<PathBuf> {
    let all = loader::user_folders().into_iter().chain(loader::library_folder());
    all.map(|folder| folder.join("makers")).collect()
}

fn maker(args: &Args) -> Result<Maker> {
    review::maker::find(args.text("maker").unwrap_or(USUAL), &folders()).map_err(|error| format!("{error:#}"))
}

pub fn makers(_: &Args) -> Result {
    let own = loader::user_folders();
    let known = review::maker::known(&folders());
    let list = known.iter().map(|(name, path)| {
        let is_own = own.iter().any(|folder| path.starts_with(folder));
        match Maker::load(path) {
            Ok(maker) => {
                let read = maker.pages.iter().map(|page| page.read.as_str()).min().unwrap_or_default();
                json!({ "name": name, "title": maker.name, "country": maker.country, "read": read, "is_own": is_own })
            }
            Err(error) => json!({ "name": name, "is_own": is_own, "problem": format!("{error:#}") }),
        }
    });
    Ok(json!({ "makers": list.collect::<Vec<_>>(), "usual": USUAL }))
}

pub fn alone(args: &Args) -> Result {
    let given = Path::new(args.must("board"));
    let loaded = kicad::load_with(given, Source::Schematic, &Changes::default()).map_err(|error| format!("{error:#}"))?;
    answer(&loaded, args)
}

pub fn on_board(world: &mut World, args: &Args) -> Result<Answer> {
    answer(&world.loaded, args).map(Answer::Now)
}

fn answer(loaded: &Loaded, args: &Args) -> Result {
    let pcb = &loaded.pcb;
    if !pcb.is_file() {
        return Err("this project has no board file (.kicad_pcb), so there is no layout to judge".into());
    }
    let areas = args.texts("area");
    let area = |word: &String| {
        let known = || Area::ALL.map(Area::word).join(", ");
        Area::from_word(word).ok_or_else(|| format!("there is no area '{word}'. There are: {}", known()))
    };
    let wish = Wish { areas: areas.iter().map(area).collect::<Result<_>>()? };
    let maker = maker(args)?;
    let layout = Layout::load(pcb).map_err(|error| format!("{error:#}"))?;
    let name = pcb.file_stem().and_then(|name| name.to_str()).unwrap_or("board");
    let review = review::review(&Board::with(name, layout, loaded), &maker, &wish);
    let mut result = if args.flag("full") { json!(review) } else { short(&review) };
    if let Some(file) = args.text("report") {
        let file = std::path::absolute(file).map_err(|error| error.to_string())?;
        let page = match file.extension().and_then(|end| end.to_str()) {
            Some("html" | "htm") => review::html(&review),
            Some("md") => review::markdown(&review),
            _ => return Err("a report is a .html or a .md file".into()),
        };
        std::fs::write(&file, page).map_err(|error| format!("cannot write {}: {error}", file.display()))?;
        result["file"] = json!(file);
    }
    Ok(result)
}

/// What matters, in few words; what is fine by its title only.
fn short(review: &Review) -> Value {
    let brief = |remark: &review::Remark| {
        let mut own = json!({ "title": remark.title, "area": remark.area, "reason": remark.reason });
        if let Some(improve) = &remark.improve {
            own["improve"] = json!(improve);
        }
        if remark.count > 0 {
            let places: Vec<String> = remark.places.iter().take(PLACES).map(ToString::to_string).collect();
            let more = remark.count.saturating_sub(places.len());
            own["where"] = json!(if more > 0 { format!("{}; {more} more", places.join("; ")) } else { places.join("; ") });
        }
        own
    };
    let mut result = Map::new();
    result.insert("board".into(), json!(review.board));
    result.insert("maker".into(), json!(review.maker));
    result.insert("decision".into(), json!(review.decision.title()));
    for (key, verdict) in [
        ("serious", Verdict::Serious),
        ("worth_changing", Verdict::Worth),
        ("minor", Verdict::Minor),
        ("does_not_matter_here", Verdict::NotHere),
    ] {
        let own: Vec<Value> = review.remarks.iter().filter(|remark| remark.verdict == verdict).map(brief).collect();
        if !own.is_empty() {
            result.insert(key.into(), json!(own));
        }
    }
    let fine: Vec<&str> =
        review.remarks.iter().filter(|remark| remark.verdict == Verdict::Fine).map(|remark| remark.title.as_str()).collect();
    result.insert("fine".into(), json!(fine));
    for (key, lines) in [("assumed", &review.assumed), ("not_judged", &review.not_judged)] {
        if !lines.is_empty() {
            result.insert(key.into(), json!(lines));
        }
    }
    Value::Object(result)
}
