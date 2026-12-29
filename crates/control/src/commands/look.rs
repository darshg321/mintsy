//! What is there, how it is doing, and what is wrong with it.
use super::Answer;
use super::library::{brief, missing_in};
use super::meter::rounded;
use crate::args::Args;
use crate::session::seconds;
use crate::wire::known;
use crate::world::{Plan, World};
use board::{Finding, Kind, Ns, PartSpec, Severity};
use kicad::{Changes, Physics};
use library::models;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::path::PathBuf;

type Result<T = Answer> = std::result::Result<T, String>;

/// A board that is only looked at: a path, or the name of a project, as which it is taken as it came from the factory.
pub fn board_path(board: &str) -> PathBuf {
    let is_name = !board.contains('/');
    let project = known().ok().filter(|_| is_name).and_then(|known| known.named(board));
    project.map_or_else(|| crate::file::expand(board), |project| project.board_file())
}

pub fn plan(args: &Args) -> Plan {
    let usual = || (crate::config::current().text("simulation.copper") == "ideal").then_some("ideal");
    let physics = args.text("physics").or_else(usual).map(|level| if level == "ideal" { Physics::Ideal } else { Physics::Real });
    let changes = Changes { faults: args.texts("faults"), physics, ..Changes::default() };
    Plan { path: board_path(args.must("board")), changes, blank: args.flag("blank"), ..Plan::default() }
}

/// Time to come up without programs: supplies, oscillators, and whatever a chip notices about its surroundings.
pub const LOOK_OVER: Ns = 1_500_000_000;

/// The board switched on without its programs, for as long as it takes to see what is wrong with it.
pub fn looked_over(plan: Plan) -> Result<World> {
    // nothing runs here that could send an edge, so the copper is not worth waiting for
    let mut plan = Plan { blank: true, ..plan };
    plan.changes.physics = Some(Physics::Ideal);
    let mut world = World::new(plan)?;
    world.pass(LOOK_OVER);
    Ok(world)
}

pub fn check(args: &Args) -> Result<Value> {
    let mut world = looked_over(plan(args))?;
    let findings = of_the_board(&mut world);
    let copper = &world.loaded.copper;
    let compared = json!({ "opens": copper.opens, "shorts": copper.shorts, "notes": copper.notes });
    let mut result = json!({
        "board": world.loaded.spec.name, "good": is_good(&findings), "findings": listed(&findings, true),
        "simulated": simulated(&world), "library_lacks": missing_in(&world.loaded),
        "copper": if copper.compared { compared } else { json!("no board file") }, "notes": world.loaded.notes,
    });
    if args.flag("full") {
        result["parts"] = json!(world.loaded.coverage);
    }
    Ok(result)
}

/// What the simulation finds in the board itself. A processor without its program is so on purpose where this is asked.
pub fn of_the_board(world: &mut World) -> Vec<Finding> {
    let processors = world.loaded.spec.processors.clone();
    // an FPGA without its design looks for one again and again, on wires that others drive meanwhile
    let status = world.machine.status();
    let waits = |part: &String| !matches!(status[part]["state"].as_str(), None | Some("held in reset" | "no power"));
    let on_purpose = |f: &Finding| {
        let is_about = |of: &dyn Fn(&String) -> bool| f.parts.iter().any(|part| processors.contains(part) && of(part));
        match f.kind {
            Kind::Program => is_about(&|_| true),
            Kind::Silent | Kind::Conflict => is_about(&waits),
            _ => false,
        }
    };
    world.findings().into_iter().filter(|f| !on_purpose(f)).collect()
}

pub fn is_good(findings: &[Finding]) -> bool {
    findings.iter().all(|finding| finding.severity < Severity::Error || !finding.is_open())
}

/// Lines of each serial port in the result of `test`.
const LAST_LINES: usize = 12;

pub fn test(args: &Args) -> Result<Value> {
    let mut world = World::new(plan(args))?;
    let end = world.now() + args.nanoseconds("seconds")?.unwrap_or(5_000_000_000);
    while world.now() < end {
        world.advance(end - world.now());
        for port in 0..world.terminals.count() {
            if !world.terminals.is_open(port) {
                world.terminals.open(port, Some(crate::serial::USUAL_BAUD));
            }
        }
    }
    let findings = world.findings();
    let describe = world.board().describe();
    let printed = |port: &crate::Terminal| {
        let text = String::from_utf8_lossy(&port.tail).into_owned();
        let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|line| !line.is_empty()).collect();
        json!({ "port": port.name, "lines": lines.len(), "last": lines[lines.len().saturating_sub(LAST_LINES)..] })
    };
    Ok(json!({
        "board": world.loaded.spec.name, "good": is_good(&findings) && world.trouble.is_none(), "seconds": seconds(world.now()),
        "findings": listed(&findings, true), "processors": processors(&world.status()),
        "without_supply": without_supply(&describe), "printed": world.ports().iter().map(printed).collect::<Vec<_>>(),
        "library_lacks": missing_in(&world.loaded),
    }))
}

// ---- pieces of results -----------------------------------------------------------------------------------------
/// Findings as results, those that are so now. The short form leaves out small notes and what follows from another finding, which says
/// how many those are.
pub fn listed(findings: &[Finding], all: bool) -> Vec<Value> {
    chosen(findings, all, true)
}
/// The same for what was so until something was changed.
pub fn over(findings: &[Finding], all: bool) -> Vec<Value> {
    chosen(findings, all, false)
}
/// Those that were not there before, or not as they are now. Their causes were places in the whole list, which they are no longer in.
pub fn new_since(before: &[Finding], now: Vec<Finding>) -> Vec<Finding> {
    let same =
        |a: &Finding, b: &Finding| (a.kind, &a.message, &a.parts, a.is_open()) == (b.kind, &b.message, &b.parts, b.is_open());
    let new = now.into_iter().filter(|finding| !before.iter().any(|old| same(old, finding)));
    new.map(|finding| Finding { cause: None, ..finding }).collect()
}
fn chosen(findings: &[Finding], all: bool, open: bool) -> Vec<Value> {
    let follows = |at: usize| findings.iter().filter(|f| f.cause == Some(at)).count();
    let shown = findings.iter().enumerate().filter(|(_, f)| f.is_open() == open);
    let shown = shown.filter(|(_, f)| all || f.is_limit() || f.severity > Severity::Info && f.cause.is_none());
    let entry = |(at, f): (usize, &Finding)| {
        let evidence: Map<String, Value> = f.evidence.iter().map(|e| (e.what.clone(), json!(e.shows))).collect();
        let mut entry = json!({
            "severity": f.severity, "kind": f.kind, "message": f.message, "parts": f.parts, "nets": f.nets, "evidence": evidence,
        });
        // what is there from the start needs no time
        if f.first_ns >= 1_000_000 {
            entry["since"] = json!(seconds(f.first_ns));
        }
        if let Some(until) = f.over_ns {
            entry["until"] = json!(seconds(until));
        }
        if follows(at) > 0 {
            entry["explains"] = json!(follows(at));
        }
        if let Some(cause) = f.cause {
            entry["because_of"] = json!(findings[cause].message);
        }
        if let Some(entry) = entry.as_object_mut() {
            let is_empty =
                |value: &Value| value.as_array().is_some_and(Vec::is_empty) || value.as_object().is_some_and(Map::is_empty);
            entry.retain(|_, value| !is_empty(value));
        }
        entry
    };
    shown.map(entry).collect()
}

fn simulated(world: &World) -> Value {
    let sum = world.loaded.summary();
    json!({ "chips": format!("{} of {}", sum.chips_modelled, sum.chips), "parts": format!("{} of {}", sum.parts_modelled, sum.parts) })
}

/// State and program of each processor; the rest is in `part`.
pub(super) fn processors(status: &Value) -> Value {
    let short = |(name, status): (&String, &Value)| {
        let mut short = json!({ "state": status["state"], "program": status["firmware"] });
        if let Some(trouble) = [&status["lockup"], &status["crash"]].into_iter().find(|trouble| trouble.is_string()) {
            short["trouble"] = trouble.clone();
        }
        (name.clone(), short)
    };
    status.as_object().into_iter().flatten().map(short).collect()
}

pub(super) fn without_supply(describe: &Value) -> Vec<String> {
    let parts = describe["parts"].as_object().into_iter().flatten();
    parts.filter(|(_, part)| part["powered"] == false).map(|(name, _)| name.clone()).collect()
}

/// Nets that supply something: what a person checks first with a multimeter. In the order of the netlist.
pub fn rails(spec: &board::BoardSpec) -> Vec<String> {
    let (mut plus, mut minus) = (BTreeSet::new(), BTreeSet::new());
    for part in &spec.parts {
        let net = |role: &str| part.pins.iter().find(|pin| pin.name == role).and_then(|pin| pin.net.as_deref());
        for (high, low) in models::find(&part.model).map_or(&[][..], |model| model.supplies) {
            plus.extend(net(high));
            minus.extend(net(low));
        }
    }
    spec.nets.iter().filter(|net| plus.contains(net.as_str()) && !minus.contains(net.as_str())).cloned().collect()
}

pub(super) fn volts(value: Option<f64>) -> Value {
    value.map_or(Value::Null, |volts| json!((volts * 1000.0).round() / 1000.0 + 0.0))
}

/// The LEDs in the state of a part: the colours of those that are lit, `None` when it has none.
fn lit(state: &Value) -> Option<Vec<String>> {
    let inside: Vec<Option<Vec<String>>> = match state {
        Value::Object(map) if map.contains_key("lit") => {
            let color = map.get("color").and_then(Value::as_str).filter(|color| !color.is_empty()).unwrap_or("on");
            return Some(if map["lit"] == true { vec![color.to_owned()] } else { Vec::new() });
        }
        Value::Object(map) => map.values().map(lit).collect(),
        Value::Array(list) => list.iter().map(lit).collect(),
        _ => return None,
    };
    let known: Vec<Vec<String>> = inside.into_iter().flatten().collect();
    (!known.is_empty()).then(|| known.concat())
}

pub(super) fn lamps(describe: &Value) -> Value {
    let parts = describe["parts"].as_object().into_iter().flatten();
    let shown = |(name, part): (&String, &Value)| {
        let lit = lit(&part["state"])?;
        Some((name.clone(), json!(if lit.is_empty() { "off".to_owned() } else { lit.join("+") })))
    };
    parts.filter_map(shown).collect()
}

// ---- commands ----------------------------------------------------------------------------------------------------
pub fn overview(world: &mut World, full: bool) -> Value {
    let findings = listed(&world.findings(), false);
    let status = processors(&world.status());
    let next = next_steps(world);
    let spec = &world.loaded.spec;
    let plugs: Map<String, Value> =
        spec.parts.iter().filter(|part| part.external).map(|part| (part.reference.clone(), json!(part.model))).collect();
    let programs: Map<String, Value> = world
        .ways
        .iter()
        .map(|program| &program.processor)
        .chain(world.written.keys())
        .map(|name| (name.clone(), program_of(world, name)))
        .collect();
    let mut result = json!({
        "board": spec.name, "simulated": simulated(world), "library_lacks": missing_in(&world.loaded), "processors": status,
        "programs": programs, "plugs": plugs, "faults": spec.faults, "supplies": rails(spec), "screens": world.displays, "findings": findings,
        "notes": world.loaded.notes, "usb_in_this_computer": world.is_in_this_computer(),
    });
    if let Some(keeper) = &world.keeper {
        result["project"] = json!({ "name": keeper.project.name(), "folder": keeper.project.folder() });
        result["view"] = keeper.project.view().into();
    } else {
        result["temporary"] = json!("nothing of this board is kept");
    }
    if !next.is_empty() {
        result["next"] = json!(next);
    }
    if let Some(why) = world.not_in_this_computer() {
        result["why_not_in_this_computer"] = json!(why);
    }
    if full {
        let part =
            |part: &PartSpec| json!({ "part": part.reference, "value": part.value, "model": part.model, "plug": part.external });
        result["parts"] = spec.parts.iter().map(part).collect();
    }
    result
}

/// The file it came from, or that something else has written it.
fn program_of(world: &World, processor: &str) -> Value {
    let file = || world.ways.iter().find(|way| way.processor == processor).map(|way| json!(way.file));
    world.written_by_another(processor).map_or_else(|| file().unwrap_or_default(), Value::from)
}

/// What a board still needs before it can show anything, and which command gives it that.
fn next_steps(world: &mut World) -> Vec<String> {
    let mut steps = Vec::new();
    let lacks = missing_in(&world.loaded);
    let lines = lacks["missing"].as_array().into_iter().flatten();
    let unknown: Vec<&str> = lines.filter_map(|line| line["parts"].as_array()).flatten().filter_map(Value::as_str).collect();
    if !unknown.is_empty() {
        steps.push(format!(
            "the library does not have {}: `parts search` looks for something alike, `parts new` makes an entry from the symbol",
            unknown.join(", ")
        ));
    }
    if !world.has_supply() {
        steps.push("nothing supplies the board: `plug` something in, `controls` lists what fits".into());
    }
    let has_program = |name: &String| world.has_program_in(name);
    let idle = world.loaded.spec.processors.iter().filter(|name| !has_program(name));
    let idle: Vec<&str> = idle.map(String::as_str).collect();
    if !idle.is_empty() {
        steps.push(format!("{} has no program: `program` gives it one", idle.join(", ")));
    }
    steps
}

pub fn board(world: &mut World, args: &Args) -> Result {
    Ok(Answer::Now(overview(world, args.flag("full"))))
}

pub fn state(world: &mut World, args: &Args) -> Result {
    let mut describe = world.board().describe();
    if args.flag("full") {
        describe["processors"] = world.status();
        let findings = world.findings();
        describe["findings"] = json!(listed(&findings, true));
        describe["over"] = json!(over(&findings, true));
        return Ok(Answer::Now(describe));
    }
    Ok(Answer::Now(brief_state(world, &describe)))
}

/// The state that people ask for: `describe` is what the board says about itself.
pub(super) fn brief_state(world: &mut World, describe: &Value) -> Value {
    let unsaved = world.keeper.as_ref().and_then(crate::keeper::Keeper::trouble);
    let mut supplies = Map::new();
    for net in rails(&world.loaded.spec) {
        let value = volts(world.volts(&net));
        supplies.insert(net, value);
    }
    let ports: Vec<Value> = world.ports().iter().map(super::serial::shown).collect();
    let findings = world.findings();
    let count = |severity| findings.iter().filter(|finding| finding.is_open() && finding.severity == severity).count();
    let [errors, warnings, notes] = [Severity::Error, Severity::Warning, Severity::Info].map(count);
    let mut state = json!({
        "time": seconds(world.now()), "processors": processors(&world.status()), "volts": supplies, "leds": lamps(describe),
        "without_supply": without_supply(describe), "serial_ports": ports, "trouble": world.trouble, "errors": errors,
        "warnings": warnings, "notes": notes,
    });
    if let Some(why) = unsaved {
        state["unsaved"] = json!(why);
    }
    if let Some(why) = world.not_in_this_computer() {
        state["why_not_in_this_computer"] = json!(why);
    }
    state
}

pub fn findings(world: &mut World, args: &Args) -> Result {
    let mut findings = world.findings();
    if let Some(about) = args.text("about") {
        let plain = |name: &str| name.trim_start_matches('/').to_lowercase();
        let names = |f: &Finding| f.parts.iter().chain(&f.nets).any(|name| plain(name) == plain(about));
        for finding in &mut findings {
            finding.cause = None; // places in the shortened list would be others
        }
        findings.retain(names);
    }
    let shown = listed(&findings, args.flag("all") || args.text("about").is_some());
    let ended = over(&findings, args.flag("all") || args.text("about").is_some());
    let left_out = findings.len() - shown.len() - ended.len();
    let mut result = json!({ "time": seconds(world.now()), "findings": shown });
    if !ended.is_empty() {
        result["over"] = json!(ended);
    }
    if left_out > 0 {
        result["left_out"] = json!(format!("{left_out} small notes and consequences; `all` shows them"));
    }
    Ok(Answer::Now(result))
}

pub fn part(world: &mut World, args: &Args) -> Result {
    let wanted = args.must("part");
    let spec = world.loaded.spec.parts.iter().find(|part| part.reference.eq_ignore_ascii_case(wanted)).cloned();
    let Some(spec) = spec else {
        let known = world.loaded.coverage.iter().find(|part| part.reference.eq_ignore_ascii_case(wanted));
        return Err(match known {
            Some(part) => format!("{} is not simulated: {}", part.reference, part.why),
            None => format!("no part {wanted}; `board` with full lists them"),
        });
    };
    let name = spec.reference.as_str();
    let state = world.board().describe()["parts"][name].take();
    let mut status = world.status()[name].take();
    let functions = status.as_object_mut().and_then(|status| status.remove("pins")).unwrap_or_default();
    let reading = world.board().measure(name);
    let mut pins = Vec::new();
    for (at, pin) in spec.pins.iter().enumerate() {
        let mut entry = json!({ "pin": pin.number, "net": pin.net });
        if pin.name != pin.number {
            entry["name"] = json!(pin.name);
        }
        if let Some(net) = &pin.net {
            entry["volts"] = volts(world.volts(net));
            if let Some(reading) = reading.as_ref().and_then(|reading| reading.pins.get(at)) {
                entry["amps"] = json!(rounded(reading.amps));
            }
        }
        if let Some(function) = functions[&pin.name].as_str() {
            entry["used_as"] = json!(function);
        }
        pins.push(entry);
    }
    let settings = super::act::offered(world, name);
    let about = world.findings().into_iter().filter(|f| f.is_about(name)).map(|f| Finding { cause: None, ..f });
    let findings: Vec<Finding> = about.collect();
    let coverage = world.loaded.coverage.iter().find(|part| part.reference == name);
    let entry = coverage.and_then(|part| world.loaded.library.entry(&part.entry)).map(|entry| {
        let mut entry = brief(&world.loaded.library, entry);
        // `parts show` has the figures
        entry.as_object_mut().map(|entry| (entry.remove("figures"), entry.remove("pinouts")));
        entry
    });
    let mut result = json!({
        "part": name, "value": spec.value, "model": spec.model, "has_supply": state["powered"], "state": state["state"],
        "settings": settings, "findings": listed(&findings, true), "pins": pins, "library": entry,
    });
    if let Some(reading) = reading {
        result["watts"] = json!(rounded(reading.watts));
        result["celsius"] = json!(reading.celsius.round());
    }
    if status.is_object() {
        result["processor"] = status;
    }
    let parts = world.loaded.spec.parts.iter().map(|part| part.reference.as_str());
    let inside: Vec<&str> = parts.filter(|part| kicad::inside::split(part).is_some_and(|(module, _)| module == name)).collect();
    if !inside.is_empty() {
        result["made_of"] = json!(inside);
    }
    if let Some(why) = coverage.map(|part| &part.why).filter(|why| !why.is_empty()) {
        result["note"] = json!(why);
    }
    Ok(Answer::Now(result))
}

pub fn nets(world: &mut World, args: &Args) -> Result {
    let like = args.text("like").unwrap_or_default().to_lowercase();
    let names: Vec<String> = world.loaded.spec.nets.iter().filter(|net| net.to_lowercase().contains(&like)).cloned().collect();
    let mut nets = Map::new();
    for net in names {
        let value = volts(world.volts(&net));
        nets.insert(net, value);
    }
    Ok(Answer::Now(json!({ "volts": nets })))
}

pub fn net(world: &mut World, args: &Args) -> Result {
    let net = world.net(args.must("net"))?;
    let value = volts(world.volts(&net));
    let on_net = |part: &PartSpec| -> Vec<Value> {
        let pins = part.pins.iter().filter(|pin| pin.net.as_deref() == Some(&net));
        pins.map(|pin| json!({ "part": part.reference, "pin": pin.number, "name": pin.name, "value": part.value })).collect()
    };
    let pins: Vec<Value> = world.loaded.spec.parts.iter().flat_map(on_net).collect();
    Ok(Answer::Now(json!({ "net": net, "volts": value, "pins": pins })))
}
