//! The review of the layout, and the makers it knows.
use super::Answer;
use crate::args::Args;
use crate::world::World;
use board::Ns;
use kicad::layout::Layout;
use kicad::{Changes, Loaded, Source};
use physics::radiate::{Standard, limit};
use review::{Area, Board, Maker, Review, Run, Verdict, Wish};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

type Result<T = Value> = std::result::Result<T, String>;

/// The maker of whom most boards of this kind are ordered.
const USUAL: &str = "jlcpcb";
/// Instead of a name: all of them side by side.
const ALL: &str = "all";
/// Places of a remark in the short form.
const PLACES: usize = 3;
/// Parts with an unknown current there, those with the least copper.
const MOST_OPEN: usize = 8;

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

/// "U2=4", "/5V=300mA": amperes by name, `None` for one to forget.
fn stated(args: &Args) -> Result<Vec<(String, Option<f64>)>> {
    let one = |text: &String| {
        // the name of a net may have an "=" in it, a number has not
        let (name, amps) = text.rsplit_once('=').ok_or_else(|| format!("'{text}' is no current: write it like U2=1.5"))?;
        let amps = amps.trim();
        if amps.is_empty() {
            return Ok((name.trim().to_owned(), None));
        }
        let bare = amps.trim_end_matches(['a', 'A']).trim_end();
        let (bare, scale) = bare.strip_suffix('m').map_or((bare, 1.0), |bare| (bare, 1e-3));
        match bare.trim_end().parse::<f64>() {
            Ok(value) if value.is_finite() && value >= 0.0 => Ok((name.trim().to_owned(), Some(value * scale))),
            _ => Err(format!("'{amps}' is no current: write it in amperes like 1.5, or like 300mA")),
        }
    };
    args.texts("amps").iter().map(one).collect()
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
        let run = known(&mut world);
        return Task::new(&world.loaded, Some(run), chosen(&world).as_deref(), &BTreeMap::new(), args)?.done();
    }
    // a board that cannot be switched on can still be looked at
    let given = super::look::plan(args).path;
    let loaded = kicad::load_with(&given, Source::Schematic, &Changes::default()).map_err(|error| format!("{error:#}"))?;
    Task::new(&loaded, None, None, &BTreeMap::new(), args)?.done()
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
    if let Some(copper) = world.board().copper_run() {
        see(world, &copper, &mut run);
    }
    run.has_supply = world.has_supply();
    run.faults = faults(world);
    run
}

/// The readings with what `check` would say. A board that has run for less time than that takes is looked over once more on its own.
fn known(world: &mut World) -> Run {
    let mut run = readings(world);
    if world.now() < super::look::LOOK_OVER
        && let Ok(mut other) = super::look::looked_over(world.plan.clone())
    {
        run.has_supply |= other.has_supply();
        for fault in faults(&mut other) {
            if !run.faults.iter().any(|own| (own.kind, &own.parts, &own.nets) == (fault.kind, &fault.parts, &fault.nets)) {
                run.faults.push(fault);
            }
        }
    }
    run
}

/// What the board fails by, whatever program it has. What is only not plugged in here, or not in the library, is no fault of it, and
/// about its copper the review has rules of its own.
fn faults(world: &mut World) -> Vec<review::Fault> {
    use board::{Finding, Kind, Severity};
    let about_copper: Vec<String> = world.loaded.copper.findings.iter().map(|own| own.message.clone()).collect();
    let every = world.findings();
    let all = super::look::of_the_board(world);
    // of two errors that belong together the first is said
    let follows = |own: &Finding| own.cause.and_then(|cause| every.get(cause)).is_some_and(|own| own.severity == Severity::Error);
    let counts = |own: &&Finding| {
        own.severity == Severity::Error
            && !follows(own)
            && !matches!(own.kind, Kind::Library | Kind::Program)
            && !(own.parts.is_empty() && own.nets.is_empty())
            && !about_copper.contains(&own.message)
    };
    let fault = |own: &Finding| review::Fault {
        says: own.message.clone(),
        shows: own.evidence.iter().map(|own| format!("{}: {}", own.what, own.shows)).collect(),
        kind: own.kind.name(),
        parts: own.parts.clone(),
        nets: own.nets.clone(),
    };
    all.iter().filter(counts).map(fault).collect()
}

/// What the wires did: disturbed inputs, sagging supplies, clocks, and the field against the limit.
fn see(world: &mut World, copper: &board::CopperRun, run: &mut Run) {
    let board = world.board();
    let net = |id| board.net_name(id).to_owned();
    let disturbed = copper.disturbed.iter().map(|own| review::Disturbed {
        pin: board.pin_label(own.pin),
        net: net(own.net),
        by: board.net_of(own.by).map_or_else(|| board.pin_label(own.by), net),
        coupled: own.coupled,
        volts: own.volts,
        crossed: own.crossed,
    });
    let sags = copper.sags.iter().map(|own| review::Sag { pin: board.pin_label(own.pin), net: net(own.net), volts: own.volts });
    let moved = copper.spectrum.wires.iter().map(|wire| net(wire.traffic.net)).collect();
    for wire in &copper.spectrum.wires {
        if let board::Rate::Clock { hertz, .. } = wire.traffic.rate {
            run.clocks.insert(net(wire.traffic.net), hertz);
        }
    }
    // where the whole board comes nearest to the limit, and the wire that gives most of it there
    let hertz = &copper.spectrum.hertz;
    let margins = hertz.iter().enumerate().filter_map(|(at, hertz)| Some((at, limit(Standard::FccB, *hertz)?)));
    let worst = margins.max_by(|a, b| (copper.spectrum.total[a.0][1] - a.1).total_cmp(&(copper.spectrum.total[b.0][1] - b.1)));
    let field = worst.and_then(|(at, limit)| {
        let from = copper.spectrum.wires.iter().max_by(|a, b| a.field[at][1].total_cmp(&b.field[at][1]))?;
        let [low, level, high] = copper.spectrum.total[at];
        Some(review::Field { hertz: hertz[at], low, level, high, limit, net: net(from.traffic.net) })
    });
    run.seen = Some(review::Seen { disturbed: disturbed.collect(), sags: sags.collect(), field, moved });
}

pub fn on_board(world: &mut World, args: &Args) -> Result<Answer> {
    let run = known(world);
    // what the running board has found itself stands among its findings
    let is_found = world.board().findings().iter().any(|own| {
        own.message.contains("pull-up")
            && own.nets.iter().any(|net| net.to_uppercase().contains("SDA") || net.to_uppercase().contains("SCL"))
    });
    let project = world.keeper.as_ref().map(|keeper| &keeper.project);
    let kept = project.map_or_else(BTreeMap::new, project::Project::currents);
    let mut task = Task::new(&world.loaded, Some(run), chosen(world).as_deref(), &kept, args)?;
    task.is_told = is_found && task.report.is_none();
    if let Some(project) = project.filter(|_| task.amps != kept) {
        project.write_currents(&task.amps)?;
    }
    Ok(Answer::Aside(Box::new(move || task.done())))
}

/// Everything a review needs, so that it can be made away from the board.
struct Task {
    board: Board,
    /// Amperes that somebody has stated, now or earlier.
    amps: BTreeMap<String, f64>,
    /// One, or all that are known, to be compared.
    makers: Vec<Maker>,
    wish: Wish,
    full: bool,
    report: Option<PathBuf>,
    /// The running board has said that a bus has no pull-up resistors.
    is_told: bool,
}

impl Task {
    fn new(loaded: &Loaded, run: Option<Run>, chosen: Option<&str>, kept: &BTreeMap<String, f64>, args: &Args) -> Result<Self> {
        let pcb = &loaded.pcb;
        if !host::fs::is_file(pcb) {
            return Err("this project has no board file (.kicad_pcb), so there is no layout to judge".into());
        }
        let areas = args.texts("area");
        let area = |word: &String| {
            let known = || Area::ALL.map(Area::word).join(", ");
            Area::from_word(word).ok_or_else(|| format!("there is no area '{word}'. There are: {}", known()))
        };
        let wish = Wish { areas: areas.iter().map(area).collect::<Result<_>>()? };
        let makers = if args.text("maker") == Some(ALL) {
            let known = review::maker::known(&folders());
            known
                .iter()
                .map(|(_, path)| Maker::load(path))
                .collect::<std::result::Result<_, _>>()
                .map_err(|error| format!("{error:#}"))?
        } else {
            vec![maker(args, chosen)?]
        };
        let report = args.text("report").map(host::fs::absolute).transpose().map_err(|error| error.to_string())?;
        if report
            .as_ref()
            .is_some_and(|file| !["html", "htm", "md"].iter().any(|end| file.extension().is_some_and(|own| own == *end)))
        {
            return Err("a report is a .html or a .md file".into());
        }
        let layout = Layout::load(pcb).map_err(|error| format!("{error:#}"))?;
        let name = pcb.file_stem().and_then(|name| name.to_str()).unwrap_or("board");
        let board = Board::with(name, layout, loaded);
        let board = if let Some(run) = run { board.after(run) } else { board };
        // a part that is gone since then must not stop the review
        let mut amps: BTreeMap<String, f64> = kept.clone();
        amps.retain(|name, _| board.has(name));
        for (name, own) in stated(args)? {
            match own {
                Some(own) => drop(amps.insert(name, own)),
                None => drop(amps.remove(&name)),
            }
        }
        let board = board.stating(amps.clone())?;
        Ok(Self { board, amps, makers, wish, full: args.flag("full"), report, is_told: false })
    }

    fn done(self) -> Result {
        let [maker] = &self.makers[..] else {
            return Ok(json!({ "board": self.board.name, "makers": review::offers(&self.board, &self.makers) }));
        };
        let mut review = review::review(&self.board, maker, &self.wish);
        if self.is_told {
            review.remarks.retain(|remark| remark.rule != review::PULL_UPS);
        }
        let mut result = if self.full { json!(review) } else { short(&review) };
        if let Some(file) = self.report {
            let page =
                if file.extension().is_some_and(|end| end == "md") { review::markdown(&review) } else { review::html(&review) };
            host::fs::write(&file, page).map_err(|error| format!("cannot write {}: {error}", file.display()))?;
            result["file"] = json!(file);
        }
        Ok(result)
    }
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
    result.insert("decision".into(), json!(review.headline));
    let matters: Vec<Value> = review.remarks.iter().filter(|remark| remark.verdict != Verdict::Fine).map(brief).collect();
    result.insert("remarks".into(), json!(matters));
    let fine: Vec<&str> =
        review.remarks.iter().filter(|remark| remark.verdict == Verdict::Fine).map(|remark| remark.title.as_str()).collect();
    result.insert("fine".into(), json!(fine));
    if !review.stated.is_empty() {
        result.insert("stated_amps".into(), json!(review.stated));
    }
    let chips = review.open.iter().filter(|own| !own.is_plug).filter_map(|own| {
        let amps = super::meter::rounded(own.carries?);
        Some(format!("{} at {}: copper for {amps} A, then {}", own.part, own.net, own.until))
    });
    let chips: Vec<String> = chips.take(MOST_OPEN).collect();
    if !chips.is_empty() {
        result.insert("unknown_currents".into(), json!(chips));
    }
    for (key, lines) in [("assumed", &review.assumed), ("not_judged", &review.not_judged)] {
        if !lines.is_empty() {
            result.insert(key.into(), json!(lines));
        }
    }
    Value::Object(result)
}

#[cfg(test)]
mod tests {
    use crate::{Desk, Keep};
    use serde_json::{Value, json};

    /// Any part that is on the board.
    fn board_part(board: &Value) -> String {
        board["parts"][0]["part"].as_str().or(board["parts"][0]["reference"].as_str()).unwrap().to_owned()
    }

    #[test]
    fn a_review_is_made_beside_the_board() {
        crate::keep_apart();
        let desk = Desk::new(Keep::Here, None);
        let call = |name: &str, args: Value| desk.call(name, args.as_object().unwrap().clone());
        let board = concat!(env!("CARGO_MANIFEST_DIR"), "/../kicad/tests/files/kicad9/board.kicad_pcb");
        call("load", json!({ "board": board, "temporary": true, "paused": true, "name": "review-test" })).unwrap();
        let time = || call("state", json!({})).unwrap()["time"].clone();
        let before = time();
        let review = call("review", json!({ "full": true, "maker": "pcbway" })).unwrap();
        assert!(review["remarks"].as_array().unwrap().len() > 5 && review["maker"] == "PCBWay", "{review:#}");
        assert_eq!(time(), before, "a paused board stays where it is");
        let folder = std::env::temp_dir().join(format!("boardsim-review-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let report = |name: &str| call("review", json!({ "area": ["making"], "report": folder.join(name) }));
        let file = report("a.html").unwrap()["file"].as_str().unwrap().to_owned();
        assert!(std::fs::read_to_string(file).unwrap().starts_with("<!doctype html>"));
        assert!(report("a.pdf").unwrap_err().contains(".html"));
        assert!(call("review", json!({ "area": ["taste"] })).unwrap_err().contains("mechanics"));
        assert!(call("review", json!({ "maker": "nobody" })).unwrap_err().contains("jlcpcb"));
        // what somebody has stated counts from then on
        let part = board_part(&call("board", json!({ "full": true })).unwrap());
        let stated = |amps: &str| call("review", json!({ "area": ["heat"], "full": true, "amps": [amps] }));
        assert_eq!(stated(&format!("{part}=300mA")).unwrap()["stated"][&part], 0.3);
        assert!(stated("U999=1").unwrap_err().contains("U999") && stated(&format!("{part}=much")).unwrap_err().contains("300mA"));
        assert!(stated(&format!("{part}=")).unwrap()["stated"].as_object().unwrap().is_empty());
        call("stop", json!({})).unwrap();
        std::fs::remove_dir_all(folder).unwrap();
        let all = call("review", json!({ "board": board, "maker": "all" })).unwrap();
        let names: Vec<&str> = all["makers"].as_array().unwrap().iter().filter_map(|offer| offer["maker"].as_str()).collect();
        assert!(names.contains(&"JLCPCB") && names.contains(&"PCBWay"), "{all:#}");
        let makers = call("makers", json!({})).unwrap();
        assert!(makers["makers"].as_array().unwrap().iter().any(|maker| maker["title"] == "JLCPCB"));
    }

    /// Our own example board with parts taken off: `check` and the review say the same, and the review says it once.
    #[test]
    fn a_missing_capacitor_and_a_chip_that_cannot_start() {
        crate::keep_apart();
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../boards/demo");
        let desk = Desk::new(Keep::Here, None);
        let ask = |name: &str, faults: &[String]| {
            let args = json!({ "board": folder, "faults": faults });
            desk.call(name, args.as_object().unwrap().clone()).unwrap()
        };
        let loaded = kicad::load_board(&folder, kicad::Source::Schematic, &[]).unwrap();
        let at = |part: &str, pin: &str| {
            let part = loaded.spec.parts.iter().find(|own| own.reference == part).unwrap();
            part.pins.iter().find(|own| own.name == pin).unwrap().net.clone()
        };
        let without = |net: Option<String>| -> Vec<String> {
            let there =
                loaded.spec.parts.iter().filter(|own| own.model == "Capacitor" && own.pins.iter().any(|pin| pin.net == net));
            there.map(|own| format!("remove {}", own.reference)).collect()
        };
        let count = |review: &Value, words: &str| review.to_string().matches(words).count();
        let good = ask("review", &[]);
        assert!(!good["decision"].as_str().unwrap().contains("Do not order"), "{good:#}");
        assert_eq!(
            (count(&good, "keep their supply"), count(&good, "The capacitors that data sheets ask for are there")),
            (1, 1)
        );
        assert_eq!(ask("check", &[])["good"], true);
        // the regulator has nothing at its output, which its data sheet asks for "to be stable"
        let missing = without(at("U4", "OUT"));
        assert!(!missing.is_empty());
        let check = ask("check", &missing);
        assert!(check["good"] == false && count(&check, "U4 has no capacitor") == 1, "{check:#}");
        let review = ask("review", &missing);
        assert!(review["decision"].as_str().unwrap().starts_with("Do not order it like this"), "{review:#}");
        for word in ["keep their supply", "supplies that change nothing", "are there\""] {
            assert_eq!(count(&review, word), 0, "{word}: {review:#}");
        }
        assert_eq!(count(&review, "without which it may oscillate"), 1, "{review:#}");
        // a processor whose core has no capacitors does not start
        let missing = [without(at("U1", "VCAP_1")), without(at("U1", "VCAP_2"))].concat();
        assert_eq!(ask("check", &missing)["good"], false);
        let review = ask("review", &missing);
        assert!(review["decision"].as_str().unwrap().starts_with("Do not order it like this"), "{review:#}");
        assert_eq!((count(&review, "to ground (it needs"), count(&review, "\"serious\"")), (0, 1), "said once: {review:#}");
        // when it is fitted again nothing is left of it
        assert_eq!(count(&ask("check", &[]), "data sheet"), 0);
    }
}
