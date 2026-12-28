//! Hands on the board: settings, buttons, plugs, faults, programs and memories.
use super::{Answer, Wait};
use crate::args::Args;
use crate::session::seconds;
use crate::world::{Plan, World};
use board::{PartSpec, Program, Setting, SettingKind};
use kicad::Plug;
use library::models;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::PathBuf;

type Result<T = Answer> = std::result::Result<T, String>;

/// The settings of a part with their present values.
pub fn offered(world: &mut World, part: &str) -> Vec<Value> {
    let settings = world.board().settings(part);
    if settings.is_empty() {
        return Vec::new();
    }
    let state = world.board().describe()["parts"][part]["state"].take();
    let entry = |setting: &Setting| {
        let mut entry = json!(setting);
        entry["value"] = state[setting.key].clone();
        entry
    };
    settings.iter().map(entry).collect()
}

pub fn settings(world: &mut World, args: &Args) -> Result {
    let names: Vec<String> = match args.text("part") {
        Some(part) => vec![reference(world, part)?],
        None => world.loaded.spec.parts.iter().map(|part| part.reference.clone()).collect(),
    };
    let mut all = Map::new();
    for name in names {
        let offered = offered(world, &name);
        if !offered.is_empty() {
            all.insert(name, offered.into());
        }
    }
    Ok(Answer::Now(json!({ "settings": all })))
}

fn reference(world: &World, wanted: &str) -> Result<String> {
    let part = world.loaded.spec.parts.iter().find(|part| part.reference.eq_ignore_ascii_case(wanted));
    part.map(|part| part.reference.clone()).ok_or_else(|| format!("no part {wanted}; `board` with full lists them"))
}

pub fn set(world: &mut World, args: &Args) -> Result {
    let part = reference(world, args.must("part"))?;
    let key = args.must("key");
    let value = args.value("value").cloned().unwrap_or_default();
    if let Err(error) = world.set(&part, key, value) {
        let known: Vec<&str> = world.board().settings(&part).iter().map(|setting| setting.key).collect();
        return Err(match known[..] {
            _ if !error.contains("no setting") => format!("{part}: {error}"),
            [] => format!("{part}: nothing can be changed there"),
            _ => format!("{part}: {error}; there are {}", known.join(", ")),
        });
    }
    let now = world.board().describe()["parts"][part.as_str()]["state"][key].take();
    Ok(Answer::Now(json!({ "part": part, "key": key, "value": now })))
}

pub fn press(world: &mut World, args: &Args) -> Result {
    let part = reference(world, args.must("part"))?;
    let settings = world.board().settings(&part);
    let is_button = |setting: &&Setting| setting.key == "closed" && setting.kind == SettingKind::Switch;
    let Some(button) = settings.iter().find(is_button) else { return Err(format!("{part} is no button or switch")) };
    let end = world.now() + args.nanoseconds("seconds")?.unwrap_or(100_000_000);
    world.board().set(&part, button.key, &json!(true))?;
    world.set_at(end, &part, button.key, json!(false));
    let done = move |world: &mut World| Ok(json!({ "pressed": part, "released_at": seconds(end), "time": seconds(world.now()) }));
    Ok(Wait::until(end + 1, done))
}

// ---- things that switch the board on again ---------------------------------------------------------------------
/// The board starts again with a changed plan. What the user has set stays set.
fn again(world: &mut World, change: impl FnOnce(&mut Plan)) -> Result {
    let mut plan = world.plan.clone();
    change(&mut plan);
    world.rebuild(plan)?;
    let findings = super::look::listed(&world.findings(), false);
    Ok(Answer::Now(json!({ "restarted": true, "faults": world.loaded.spec.faults, "findings": findings })))
}

pub fn plug(world: &mut World, args: &Args) -> Result {
    let name = args.must("name").to_owned();
    let mut wires = BTreeMap::new();
    for (role, ends) in args.table("wires").into_iter().flatten() {
        let ends = match ends {
            Value::String(end) => vec![end.clone()],
            Value::Array(ends) => ends.iter().filter_map(Value::as_str).map(str::to_owned).collect(),
            other => return Err(format!("wires: {role} goes to a pad or a list of pads, not to {other}")),
        };
        wires.insert(role.clone(), ends);
    }
    let params = args.table("params").cloned().unwrap_or_default();
    let plug = Plug { model: args.must("model").into(), value: String::new(), params, wires };
    again(world, |plan| _ = plan.changes.plugs.insert(name, Some(plug)))
}

pub fn unplug(world: &mut World, args: &Args) -> Result {
    let name = reference(world, args.must("name"))?;
    if !world.loaded.spec.parts.iter().any(|part| part.external && part.reference == name) {
        return Err(format!("{name} is soldered on, not plugged in; `fault` with \"remove {name}\" takes it off"));
    }
    again(world, |plan| _ = plan.changes.plugs.insert(name, None))
}

pub fn plugs(world: &mut World, _args: &Args) -> Result {
    let plug = |part: &PartSpec| {
        let wires: Map<String, Value> = part.pins.iter().map(|pin| (pin.name.clone(), json!(pin.net))).collect();
        json!({ "name": part.reference, "model": part.model, "value": part.value, "wires": wires })
    };
    let plugged: Vec<Value> = world.loaded.spec.parts.iter().filter(|part| part.external).map(plug).collect();
    let models = models::all().filter(|model| model.external);
    let known: Map<String, Value> = models.map(|model| (model.name.to_owned(), json!(model.roles))).collect();
    Ok(Answer::Now(json!({ "plugged_in": plugged, "models_and_their_wires": known })))
}

pub fn fault(world: &mut World, args: &Args) -> Result {
    let fault = args.must("fault").to_owned();
    again(world, |plan| plan.changes.faults.push(fault))
}

pub fn faults(world: &mut World, _args: &Args) -> Result {
    Ok(Answer::Now(json!({ "faults": world.plan.changes.faults })))
}

pub fn repair(world: &mut World, args: &Args) -> Result {
    let wanted = args.text("fault").map(str::to_owned);
    let faults = &world.plan.changes.faults;
    if faults.is_empty() {
        return Err("nothing has been broken".into());
    }
    if let Some(wanted) = wanted.as_ref().filter(|wanted| !faults.contains(wanted)) {
        return Err(format!("no fault \"{wanted}\"; there are \"{}\"", faults.join("\", \"")));
    }
    again(world, |plan| plan.changes.faults.retain(|fault| wanted.as_ref().is_some_and(|wanted| wanted != fault)))
}

pub fn program(world: &mut World, args: &Args) -> Result {
    let processor = reference(world, args.must("processor"))?;
    let processors = &world.loaded.spec.processors;
    if !processors.contains(&processor) {
        let who = if processors.is_empty() {
            "nothing on this board does".to_owned()
        } else {
            format!("{} can", processors.join(", "))
        };
        return Err(format!("{processor} runs no program; {who}"));
    }
    let file = std::path::absolute(PathBuf::from(args.must("file"))).map_err(|error| error.to_string())?;
    if !file.exists() {
        return Err(format!("there is no {}", file.display()));
    }
    if args.text("into").is_some() && args.text("over").is_some() {
        return Err("`into` and `over` are two ways to the same end; choose one".into());
    }
    let pin = |(line, pad): (&String, &Value)| Some((line.clone(), pad.as_str()?.to_owned()));
    let program = Program {
        processor: processor.clone(),
        file,
        into: args.text("into").map(str::to_owned),
        offset: args.whole("offset").unwrap_or(0),
        over: args.text("over").map(str::to_owned),
        pins: args.table("pins").into_iter().flatten().filter_map(pin).collect(),
    };
    again(world, |plan| {
        plan.blank = false;
        plan.changes.programs.retain(|old| old.processor != processor);
        plan.changes.programs.push(program);
    })
}

pub fn memory(world: &mut World, args: &Args) -> Result {
    let part = reference(world, args.must("part"))?;
    let (offset, length) = (args.whole("offset").unwrap_or(0), args.whole("length").unwrap_or(256).min(1 << 16));
    let Some(contents) = world.board().contents(&part) else { return Err(format!("{part} has no memory to read")) };
    if let Some(file) = args.text("file") {
        std::fs::write(file, &*contents).map_err(|error| format!("{file}: {error}"))?;
        return Ok(Answer::Now(json!({ "part": part, "bytes": contents.len(), "file": file })));
    }
    let end = offset.saturating_add(length).min(contents.len());
    let shown = contents.get(offset..end).ok_or_else(|| format!("{part} has only {} bytes", contents.len()))?;
    let line = |(index, bytes): (usize, &[u8])| {
        let hex: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let text: String = bytes.iter().map(|b| if (0x20..0x7F).contains(b) { char::from(*b) } else { '.' }).collect();
        format!("{:06x}  {:<47}  {text}", offset + index * 16, hex.join(" "))
    };
    let lines: Vec<String> = shown.chunks(16).enumerate().map(line).collect();
    Ok(Answer::Now(json!({ "part": part, "bytes": contents.len(), "offset": offset, "contents": lines })))
}
