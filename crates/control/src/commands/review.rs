//! The review of the layout, and the makers it knows.
use super::Answer;
use crate::args::Args;
use crate::world::World;
use board::Ns;
use kicad::layout::Layout;
use kicad::{Changes, Loaded, Source};
use review::{Area, Board, Maker, Review, Run, Verdict, Wish};
use serde_json::{Map, Value, json};
use std::path::PathBuf;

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

fn maker(args: &Args, chosen: Option<&str>) -> Result<Maker> {
    let name = args.text("maker").or(chosen).unwrap_or(USUAL);
    review::maker::find(name, &folders()).map_err(|error| format!("{error:#}"))
}

/// The maker that the user has chosen for this project.
fn chosen(world: &World) -> Option<String> {
    Some(world.keeper.as_ref()?.project.view().get("maker")?.as_str()?.to_owned())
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
    // switched on for a moment, with its programs: then the currents are measured and not guessed
    let ran = World::new(super::look::plan(args)).ok().map(|mut world| {
        let end = world.now() + WARM_UP;
        while world.now() < end {
            world.advance(end - world.now());
        }
        world
    });
    if let Some(mut world) = ran {
        let run = readings(&mut world);
        return answer(&world.loaded, Some(run), chosen(&world).as_deref(), args);
    }
    // a board that cannot be switched on can still be looked at
    let given = super::look::plan(args).path;
    let loaded = kicad::load_with(&given, Source::Schematic, &Changes::default()).map_err(|error| format!("{error:#}"))?;
    answer(&loaded, None, None, args)
}

/// Time for supplies to come up and programs to start their work.
const WARM_UP: Ns = 500_000_000;

/// Voltages and currents of the board as it is now.
fn readings(world: &mut World) -> Run {
    let mut run = Run {
        seconds: crate::session::seconds(world.now()),
        with_programs: !world.plan.blank && !world.loaded.programs.is_empty(),
        ..Run::default()
    };
    let parts = world.loaded.spec.parts.clone();
    let meter = world.board().meter();
    for part in parts.iter().filter(|part| !part.external) {
        let Some(reading) = meter.read(&part.reference) else { continue };
        for pin in &reading.pins {
            if let Some((net, volts)) = pin.net.as_ref().zip(pin.volts) {
                run.volts.insert(net.clone(), volts);
            }
        }
        run.amps.insert(part.reference.clone(), reading.pins.into_iter().map(|pin| (pin.number, pin.amps)).collect());
    }
    run
}

pub fn on_board(world: &mut World, args: &Args) -> Result<Answer> {
    let run = readings(world);
    answer(&world.loaded, Some(run), chosen(world).as_deref(), args).map(Answer::Now)
}

fn answer(loaded: &Loaded, run: Option<Run>, chosen: Option<&str>, args: &Args) -> Result {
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
    let maker = maker(args, chosen)?;
    let layout = Layout::load(pcb).map_err(|error| format!("{error:#}"))?;
    let name = pcb.file_stem().and_then(|name| name.to_str()).unwrap_or("board");
    let mut board = Board::with(name, layout, loaded);
    if let Some(run) = run {
        board = board.after(run);
    }
    let review = review::review(&board, &maker, &wish);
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

/// Verdicts that read well by themselves.
fn word(verdict: Verdict) -> &'static str {
    match verdict {
        Verdict::Serious => "serious",
        Verdict::Worth => "worth_changing",
        Verdict::Minor => "minor",
        Verdict::NotHere => "often_advised,_does_not_matter_here",
        Verdict::Fine => "fine",
    }
}

/// What matters, in few words; what is fine by its title only.
fn short(review: &Review) -> Value {
    let brief = |remark: &review::Remark| {
        let mut own =
            json!({ "verdict": word(remark.verdict), "title": remark.title, "area": remark.area, "reason": remark.reason });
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
    let matters: Vec<Value> = review.remarks.iter().filter(|remark| remark.verdict != Verdict::Fine).map(brief).collect();
    result.insert("remarks".into(), json!(matters));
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
