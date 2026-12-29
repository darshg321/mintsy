//! Hands on the board: buttons, switches, knobs and plugs, while it runs.
use super::change::Moment;
use super::{Answer, Wait};
use crate::args::Args;
use crate::session::seconds;
use crate::world::World;
use board::{Ns, Setting, SettingKind};
use kicad::Plug;
use library::models;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

type Result<T = Answer> = std::result::Result<T, String>;

/// How long a finger stays on a button, in milliseconds.
const PRESS_MS: f64 = 100.0;
const LONGEST_MS: f64 = 60_000.0;
/// The board gets this long to react before the answer, in milliseconds: supplies fall and rise, processors start.
const REACT_MS: f64 = 200.0;

/// What a hand can do to a part.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Grip {
    /// Closed while it is pressed.
    Button,
    /// Open or closed, and stays like that.
    Toggle,
    /// Positions 0 to this.
    Positions(usize),
    /// Anything between 0 and 1.
    Knob,
    /// A knob without ends: clicks from where it was, to the left below 0.
    Dial,
}

fn grip(world: &mut World, part: &str) -> Option<Grip> {
    let state = world.state_of(part);
    let kind = |setting: &Setting| match (setting.key, setting.kind) {
        ("closed", SettingKind::Switch) if state["latching"] == true => Some(Grip::Toggle),
        ("closed", SettingKind::Switch) => Some(Grip::Button),
        ("position", SettingKind::Number { min, .. }) if min < 0.0 => Some(Grip::Dial),
        ("position", SettingKind::Number { max, step, .. }) if step >= 1.0 => Some(Grip::Positions(max as usize)),
        ("position", SettingKind::Number { .. }) => Some(Grip::Knob),
        _ => None,
    };
    world.board().settings(part).iter().find_map(kind)
}

fn touchable(world: &mut World) -> Vec<(String, Grip)> {
    let names: Vec<String> = world.loaded.spec.parts.iter().map(|part| part.reference.clone()).collect();
    names.into_iter().filter_map(|name| grip(world, &name).map(|grip| (name, grip))).collect()
}

/// Everything that can be touched, with its state.
pub fn controls(world: &mut World, _args: &Args) -> Result {
    let mut controls = Vec::new();
    for (part, grip) in touchable(world) {
        let state = world.state_of(&part);
        let open_or_closed = if state["closed"] == true { "closed" } else { "open" };
        controls.push(match grip {
            Grip::Button => json!({ "part": part, "is": "button", "held": state["closed"] }),
            Grip::Toggle => json!({ "part": part, "is": "switch", "position": open_or_closed, "positions": ["open", "closed"] }),
            Grip::Positions(last) => {
                json!({ "part": part, "is": "switch", "position": state["position"], "positions": (0..=last).collect::<Vec<_>>() })
            }
            Grip::Knob => json!({ "part": part, "is": "knob", "position": state["position"], "positions": "0 to 1" }),
            Grip::Dial => {
                json!({ "part": part, "is": "dial", "position": state["position"], "positions": "whole clicks, to the left below 0" })
            }
        });
    }
    let own = own_plugs(world);
    let plugs = plugs_of(world).into_iter().map(|plug| {
        let mut entry = shown(world, &plug);
        if own.contains(&plug) {
            entry["removable"] = json!(true);
        }
        entry
    });
    let plugs: Vec<Value> = plugs.collect();
    Ok(Answer::Now(json!({ "controls": controls, "plugs": plugs })))
}

fn plugs_of(world: &World) -> Vec<String> {
    world.loaded.spec.parts.iter().filter(|part| part.external).map(|part| part.reference.clone()).collect()
}
/// Those that somebody has put on the board. The others belong to a connector, and can only be pulled out.
fn own_plugs(world: &World) -> BTreeSet<String> {
    let mut own: BTreeSet<String> =
        kicad::Harness::load(&world.plan.path).map_or_default(|harness| harness.plugs.into_keys().collect());
    for (plug, change) in &world.plan.changes.plugs {
        if change.is_some() {
            own.insert(plug.clone())
        } else {
            own.remove(plug)
        };
    }
    own
}
fn shown(world: &mut World, plug: &str) -> Value {
    let at = world.loaded.sits_at.get(plug).cloned().unwrap_or_default();
    let is_in = world.board().is_plugged(plug);
    let part = world.loaded.spec.parts.iter().find(|part| part.reference == plug);
    json!({ "plug": plug, "is": part.map(|part| &part.value), "model": part.map(|part| &part.model), "at": at, "plugged_in": is_in })
}

fn list(names: &[String]) -> String {
    if names.is_empty() { "none".to_owned() } else { names.join(", ") }
}

/// A part that can be used like this. Any other one gets the list of those that can.
fn wanted(world: &mut World, args: &Args, what: &str, fits: fn(Grip) -> bool) -> Result<(String, Grip)> {
    let all = touchable(world);
    // the button of a module is pressed by the name of the module
    let of_kind = all.iter().filter(|(_, grip)| fits(*grip)).map(|(part, _)| part.as_str());
    let given = match kicad::inside::meant(args.must("part"), of_kind) {
        Ok(only) => only,
        Err(several) if several.len() > 1 => {
            return Err(format!("{} has more than one {what}: {}", args.must("part"), several.join(", ")));
        }
        Err(_) => args.must("part"),
    };
    if let Some((part, grip)) = all.iter().find(|(part, _)| part.eq_ignore_ascii_case(given)) {
        if fits(*grip) {
            return Ok((part.clone(), *grip));
        }
        return Err(match grip {
            Grip::Button => format!("{part} is a push button: `press`, `hold` or `release` it"),
            _ => format!("{part} stays where it is put: use `switch {part}`"),
        });
    }
    let fitting: Vec<String> = all.iter().filter(|(_, grip)| fits(*grip)).map(|(part, _)| part.clone()).collect();
    let there = world.loaded.coverage.iter().any(|part| part.reference.eq_ignore_ascii_case(given));
    let why = if there { format!("{given} is no {what}") } else { format!("no part {given}") };
    Err(format!("{why}; there are: {}", list(&fitting)))
}

/// What was there before a hand came, to say afterwards what is different.
struct Before {
    moment: Option<Moment>,
    near: Vec<String>,
    react: Ns,
}

impl Before {
    fn new(world: &mut World, near: Vec<String>, args: &Args) -> Result<Self> {
        let react = milliseconds(args, "react", REACT_MS, 0.0)?;
        Ok(Self { moment: (react > 0).then(|| Moment::now(world, &near)), near, react })
    }
    /// Answers when the board had time to react. Without that time it answers at once, and has nothing to compare.
    fn answer(self, world: &mut World, mut result: Map<String, Value>) -> Answer {
        let Some(moment) = self.moment else {
            result.insert("time".into(), seconds(world.now()).into());
            return Answer::Now(result.into());
        };
        Wait::until(world.now() + self.react, move |world| {
            let changes = moment.changes(world, &self.near);
            // after a press the question is whether everything is as it was
            let (key, nothing) =
                if result.contains_key("while_pressed") { ("after_release", "as before") } else { ("changed", "nothing") };
            result.insert(key.into(), if changes == "nothing" { json!(nothing) } else { changes });
            result.insert("time".into(), seconds(world.now()).into());
            Ok(result.into())
        })
    }
}

fn milliseconds(args: &Args, name: &str, otherwise: f64, least: f64) -> Result<Ns> {
    let ms = args.number(name).unwrap_or(otherwise);
    if !(least..=LONGEST_MS).contains(&ms) {
        return Err(format!("{name}: {ms} is not between {least} and {LONGEST_MS} milliseconds"));
    }
    Ok((ms * 1e6) as Ns)
}

fn table(value: Value) -> Map<String, Value> {
    if let Value::Object(table) = value { table } else { Map::new() }
}

pub fn press(world: &mut World, args: &Args) -> Result {
    let (part, _) = wanted(world, args, "button", |grip| grip == Grip::Button)?;
    let time = milliseconds(args, "ms", PRESS_MS, 0.001)?;
    let near = vec![part.clone()];
    let pressing = Moment::now(world, &near);
    let before = Before::new(world, near.clone(), args)?;
    world.push(&part, true)?;
    let let_go = move |world: &mut World| {
        let while_pressed = pressing.changes(world, &near);
        // a press that `hold` turned into a longer one goes on
        if !world.settings.get(&(part.clone(), "closed".into())).is_some_and(|held| *held == true) {
            world.push(&part, false)?;
        }
        let result = json!({ "pressed": part, "ms": time as f64 / 1e6, "while_pressed": while_pressed });
        Ok(before.answer(world, table(result)))
    };
    Ok(Answer::Later(Wait { until: world.now() + time, early: None, then: Box::new(let_go) }))
}

pub fn hold(world: &mut World, args: &Args) -> Result {
    move_button(world, args, true)
}
pub fn release(world: &mut World, args: &Args) -> Result {
    move_button(world, args, false)
}
fn move_button(world: &mut World, args: &Args, down: bool) -> Result {
    let (part, _) = wanted(world, args, "button", |grip| grip == Grip::Button)?;
    let before = Before::new(world, vec![part.clone()], args)?;
    world.touch(&part, down, milliseconds(args, "least", 0.0, 0.0)?)?;
    let result = json!({ "button": part, "held": down });
    Ok(before.answer(world, table(result)))
}

pub fn switch(world: &mut World, args: &Args) -> Result {
    let (part, grip) = wanted(world, args, "switch", |grip| grip != Grip::Button)?;
    let state = world.state_of(&part);
    let position = args.value("position");
    let word = position.map(|position| position.as_str().map_or_else(|| position.to_string(), str::to_lowercase));
    let (key, value) = match (grip, word.as_deref()) {
        (Grip::Toggle | Grip::Button, None) => ("closed", json!(state["closed"] != true)),
        (Grip::Toggle | Grip::Button, Some("on" | "closed" | "1" | "true")) => ("closed", json!(true)),
        (Grip::Toggle | Grip::Button, Some("off" | "open" | "0" | "false")) => ("closed", json!(false)),
        (Grip::Toggle | Grip::Button, Some(other)) => return Err(format!("{part} is open or closed, not {other}")),
        // from one end to the other, where a slide switch rests
        (Grip::Positions(last), None) => ("position", json!(if state["position"] == last { 1.min(last) } else { last })),
        (Grip::Dial, None) => ("position", json!(state["position"].as_i64().unwrap_or(0) + 1)),
        (Grip::Knob, None) => return Err(format!("{part} turns from 0 to 1: say where to")),
        (_, Some(_)) => ("position", position.cloned().unwrap_or_default()),
    };
    let before = Before::new(world, vec![part.clone()], args)?;
    world.set(&part, key, value)?;
    let now = world.state_of(&part)[key].take();
    let now = if key == "closed" { json!(if now == true { "closed" } else { "open" }) } else { now };
    let result = json!({ "switch": part, "position": now });
    Ok(before.answer(world, table(result)))
}

// ---- plugs -------------------------------------------------------------------------------------------------------
/// The plugs somebody means, by their own name or by the connector they fit into.
fn meant(world: &World, wanted: &str) -> Vec<String> {
    let all = plugs_of(world);
    if let Some(plug) = all.iter().find(|plug| plug.eq_ignore_ascii_case(wanted)) {
        return vec![plug.clone()];
    }
    let sits_at = |plug: &&String| {
        let at = world.loaded.sits_at.get(*plug).and_then(|at| at.first());
        at.is_some_and(|at| at.eq_ignore_ascii_case(wanted))
    };
    all.iter().filter(sits_at).cloned().collect()
}

pub fn plug(world: &mut World, args: &Args) -> Result {
    if args.text("model").is_some() {
        return plug_new(world, args);
    }
    move_plug(world, args, true)
}
pub fn unplug(world: &mut World, args: &Args) -> Result {
    if args.flag("remove") {
        return remove(world, args.must("part"));
    }
    move_plug(world, args, false)
}

fn move_plug(world: &mut World, args: &Args, into: bool) -> Result {
    let given = args.must("part");
    let plugs = meant(world, given);
    if plugs.is_empty() {
        let known = list(&plugs_of(world));
        let is_part = world.loaded.coverage.iter().any(|part| part.reference.eq_ignore_ascii_case(given));
        return Err(if is_part {
            format!(
                "nothing is known that goes into {given}. Plugs: {known}. For something else say `model` and `wires`; `plugs` lists the models"
            )
        } else {
            format!("no plug or connector {given}. Plugs: {known}")
        });
    }
    let near: Vec<String> =
        plugs.iter().flat_map(|plug| world.loaded.sits_at.get(plug).into_iter().flatten().take(1)).cloned().collect();
    let before = Before::new(world, near, args)?;
    let was: Vec<bool> = plugs.iter().map(|plug| world.board().is_plugged(plug)).collect();
    for plug in &plugs {
        world.plug(plug, into)?;
    }
    let mut result = table(json!({ if into { "plugged_in" } else { "pulled_out" }: plugs }));
    if was.iter().all(|was| *was == into) {
        result.insert("note".into(), json!(if into { "it was in already" } else { "it was out already" }));
        return Ok(Answer::Now(result.into()));
    }
    Ok(before.answer(world, result))
}

/// Takes something off the board that somebody has put there. What belongs to a connector comes with it, and can only be pulled out.
fn remove(world: &mut World, given: &str) -> Result {
    let plugs = meant(world, given);
    let [plug] = &plugs[..] else {
        return Err(format!("which one? `unplug` with `remove` takes the name of one plug: {}", list(&plugs_of(world))));
    };
    if !own_plugs(world).contains(plug) {
        return Err(format!(
            "{plug} comes with its connector and has nothing to be removed from: `unplug {plug}` pulls it out, and it stays out"
        ));
    }
    let plug = plug.clone();
    super::act::again(world, |plan| _ = plan.changes.plugs.insert(plug.clone(), None))?;
    world.settings.retain(|(part, _), _| *part != plug);
    world.plugged.remove(&plug);
    Ok(Answer::Now(json!({ "removed": plug, "plugs": plugs_of(world) })))
}

/// Something that the board has never seen. Its wires are new, so everything is built again.
fn plug_new(world: &mut World, args: &Args) -> Result {
    let name = args.must("part").to_owned();
    let model = args.text("model").unwrap_or_default().to_owned();
    if world.loaded.coverage.iter().any(|part| part.reference == name) {
        return Err(format!("{name} is on the board; give the plug a name of its own, like X-{name}"));
    }
    let mut wires = BTreeMap::new();
    for (role, ends) in args.table("wires").into_iter().flatten() {
        let ends = match ends {
            Value::String(end) => vec![end.clone()],
            Value::Array(ends) => ends.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            other => return Err(format!("wires: {role} goes to a pad or a list of pads, not to {other}")),
        };
        wires.insert(role.clone(), ends);
    }
    if let Some(at) = args.text("at") {
        let own = super::connect::wires(world, at, &model)?;
        for (role, ends) in own {
            wires.entry(role).or_insert(ends);
        }
    }
    if wires.is_empty() {
        // a part of the library goes by its own name or number
        let own = models::need(&model).is_err().then(|| world.loaded.library.part(&model)).flatten();
        let known = own.map_or_else(|| model.clone(), |(_, rule, _)| rule.model);
        let hint = match models::need(&known) {
            Ok(known) if known.roles.is_empty() => format!("{model} has contacts with numbers"),
            Ok(known) => format!("{model} has {}", known.roles.join(", ")),
            Err(why) => format!("{why}; `plugs` lists the models"),
        };
        return Err(format!(
            "`at` names the connector it goes into, or `wires` where its contacts go, like {{\"GND\": \"J1.1\"}}; {hint}"
        ));
    }
    let params = args.table("params").cloned().unwrap_or_default();
    super::params::check(&world.loaded.library, &model, &params)?;
    let plug = Plug { model, value: args.text("called").unwrap_or_default().to_owned(), params, wires };
    super::act::again(world, |plan| _ = plan.changes.plugs.insert(name, Some(plug)))
}

pub fn plugs(world: &mut World, args: &Args) -> Result {
    if let Some(at) = args.text("at") {
        return super::connect::at(world, at, args.text("model"), args.flag("full")).map(Answer::Now);
    }
    if args.text("model").is_some() {
        return Err("`model` goes with `at`, the connector".into());
    }
    let plugs = plugs_of(world);
    let mut all = Vec::new();
    for plug in &plugs {
        let mut entry = shown(world, plug);
        let part = world.loaded.spec.parts.iter().find(|part| part.reference == *plug);
        let wires = part.into_iter().flat_map(|part| &part.pins).map(|pin| (pin.name.clone(), json!(pin.net)));
        entry["wires"] = wires.collect::<Map<_, _>>().into();
        all.push(entry);
    }
    // a model that no board has used yet is not loaded only to be listed
    let library = library::Library::built_in()?;
    let modules = library.heads().filter(|entry| entry.category == "modules").map(|entry| (&entry.model, &entry.model));
    // displays are sold on boards of their own
    let displays = library.heads().filter(|entry| entry.category == "displays").map(|entry| (&entry.id, &entry.model));
    let roles = |model: &str| {
        models::known(model).map_or(json!("not loaded: `plug` without `wires` tells them"), |model| json!(model.roles))
    };
    let known: Map<String, Value> = modules.chain(displays).map(|(name, model)| (name.clone(), roles(model))).collect();
    Ok(Answer::Now(json!({
        "plugs": all, "models_and_their_wires": known,
        "more": "also any chip of the library by its name, with the wires that it has, and a Switch, Led or Resistor on two wires; \
                 `plug` without `wires` says what the contacts are called",
    })))
}
