//! Changes to the board and around it: settings, faults, programs and memories.
use super::Answer;
use crate::args::Args;
use crate::pieces;
use crate::world::{Plan, World};
use board::{Program, Setting};
use host::fs::File;
use kicad::{Override, Status};
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

type Result<T = Answer> = std::result::Result<T, String>;

/// The settings of a part with their present values.
pub fn offered(world: &mut World, part: &str) -> Vec<Value> {
    let settings = world.settings_of(part);
    if settings.is_empty() {
        return Vec::new();
    }
    let state = world.state_of(part);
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
        let known: Vec<&str> = world.settings_of(&part).iter().map(|setting| setting.key).collect();
        return Err(match known[..] {
            _ if !error.contains("no setting") => format!("{part}: {error}"),
            [] => format!("{part}: nothing can be changed there"),
            _ => format!("{part}: {error}; there are {}", known.join(", ")),
        });
    }
    let now = world.state_of(&part)[key].take();
    Ok(Answer::Now(json!({ "part": part, "key": key, "value": now })))
}

// ---- things that switch the board on again ---------------------------------------------------------------------
/// The board starts again with a changed plan. What the user has set stays set.
pub(super) fn again(world: &mut World, change: impl FnOnce(&mut Plan)) -> Result {
    let mut plan = world.plan.clone();
    change(&mut plan);
    world.rebuild(plan)?;
    let findings = super::look::listed(&world.findings(), false);
    Ok(Answer::Now(json!({ "restarted": true, "faults": world.loaded.spec.faults, "findings": findings })))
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

/// What a part is. It is told once, as if it had been drawn, and is no fault.
pub fn value(world: &mut World, args: &Args) -> Result {
    let wanted = args.must("part");
    let known = world.loaded.coverage.iter().find(|part| part.reference.eq_ignore_ascii_case(wanted));
    let part = known.map(|part| part.reference.clone()).ok_or_else(|| {
        let plug = world.is_plug(wanted);
        let hint = if plug { "what is plugged in has its figures from `plug`" } else { "`board` with full lists them" };
        format!("no part {wanted} on the board; {hint}")
    })?;
    // 47 and "47" are the same
    let value = args.value("value").map(|value| value.as_str().map_or_else(|| value.to_string(), str::to_owned));
    let figures = args.table("figures").cloned().unwrap_or_default();
    let fitted = args.value("fitted").and_then(Value::as_bool);
    let change = if args.flag("as_drawn") {
        if value.is_some() || fitted.is_some() || !figures.is_empty() {
            return Err("`as_drawn` forgets what was said about a part, so nothing else goes with it".into());
        }
        world.loaded.told.contains_key(&part).then_some(None)
    } else {
        let change = Override { value, fitted, params: figures, ..Override::default() };
        (change != Override::default()).then_some(Some(change))
    };
    if let Some(change) = change {
        let mut plan = world.plan.clone();
        match (plan.changes.parts.get_mut(&part), change) {
            (Some(Some(before)), Some(change)) => before.take(change),
            (_, change) => _ = plan.changes.parts.insert(part.clone(), change),
        }
        world.rebuild(plan)?;
    }
    let mut result = json!({ "part": part });
    if let Some(now) = world.loaded.coverage.iter().find(|known| known.reference == part) {
        result["value"] = json!(now.value);
        result["fitted"] = json!(now.status != Status::NotFitted);
        if !now.why.is_empty() {
            result["note"] = json!(now.why);
        }
    }
    if let Some(spec) = world.loaded.spec.parts.iter().find(|spec| spec.reference == part) {
        result["figures"] = json!(spec.params);
    }
    if let Some(told) = world.loaded.told.get(&part) {
        result["not_as_drawn"] = json!({ "value": told.value, "fitted": told.fitted, "figures": told.params });
    }
    Ok(Answer::Now(result))
}

pub fn program(world: &mut World, args: &Args) -> Result {
    let processors = &world.loaded.spec.processors;
    let named = args.must("processor");
    let of_module = kicad::inside::meant(named, processors.iter().map(String::as_str));
    let processor = of_module.map_or_else(|_| reference(world, named), |only| Ok(only.to_owned()))?;
    if !processors.contains(&processor) {
        let who = if processors.is_empty() {
            "nothing on this board does".to_owned()
        } else {
            format!("{} can", processors.join(", "))
        };
        return Err(format!("{processor} runs no program; {who}"));
    }
    let given = args.texts("file");
    for file in given.iter().map(|text| PathBuf::from(pieces::split(text).1)) {
        if !host::fs::exists(&file) {
            return Err(format!("there is no {}", file.display()));
        }
    }
    let pieces = pieces::gather(&given)?;
    if args.flag("plan") {
        let files = if pieces.is_empty() { json!([{ "file": given.first() }]) } else { pieces::told(&pieces) };
        return Ok(Answer::Now(json!({ "processor": processor, "files": files })));
    }
    if args.text("into").is_some() && args.text("over").is_some() {
        return Err("`into` and `over` are two ways to the same end; choose one".into());
    }
    let pin = |(line, pad): (&String, &Value)| Some((line.clone(), pad.as_str()?.to_owned()));
    let part = |name: &str| args.text(name).filter(|part| !part.is_empty()).map(str::to_owned);
    // the way into the chip belongs to the board, so without another one it stays
    let old = world.ways.iter().find(|way| way.processor == processor).cloned().unwrap_or_default();
    let program = if args.text("into").is_some() || args.text("over").is_some() {
        let over = part("over");
        let pins = if over.is_some() && over == old.over { old.pins } else { BTreeMap::new() };
        Program { into: part("into"), over, pins, ..Program::default() }
    } else {
        old
    };
    let file =
        if pieces.is_empty() { given.first().map_or_default(PathBuf::from) } else { world.keep_image(&processor, &pieces)? };
    let program = Program {
        processor: processor.clone(),
        file,
        offset: args.whole("offset").unwrap_or(program.offset),
        pins: args.table("pins").map_or(program.pins, |pins| pins.iter().filter_map(pin).collect()),
        ..program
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
    let whole = args.text("file").map(str::to_owned);
    if world.board().contents(&part).is_none() {
        return card(world, &part, whole, offset, length);
    }
    let Some(contents) = world.board().contents(&part) else { return Err(format!("{part} has no memory to read")) };
    if let Some(file) = args.text("file") {
        host::fs::write(file, &*contents).map_err(|error| format!("{file}: {error}"))?;
        return Ok(Answer::Now(json!({ "part": part, "bytes": contents.len(), "file": file })));
    }
    let end = offset.saturating_add(length).min(contents.len());
    let shown = contents.get(offset..end).ok_or_else(|| format!("{part} has only {} bytes", contents.len()))?;
    Ok(Answer::Now(json!({ "part": part, "bytes": contents.len(), "offset": offset, "contents": dump(shown, offset) })))
}

/// A card is too big to be kept in one piece, but it can be saved, with holes where nothing is.
fn card(world: &mut World, part: &str, file: Option<String>, offset: usize, length: usize) -> Result {
    let passing = host::temp_dir().join(format!("boardsim-card-{}-{part}.img", host::process_id()));
    let path = file.as_ref().map_or_else(|| passing.clone(), PathBuf::from);
    let saved = host::fs::absolute(&path).map_err(|error| error.to_string())?;
    let done = world.board().set(part, "save", &json!(saved));
    done.map_err(|why| if why.contains("card image") { why } else { format!("{part} has no memory to read") })?;
    let read = || {
        let mut image = File::open(&path)?;
        image.seek(SeekFrom::Start(offset as u64))?;
        let mut shown = Vec::new();
        Read::by_ref(&mut image).take(length as u64).read_to_end(&mut shown)?;
        Ok((image.metadata()?.len(), shown))
    };
    let read: std::io::Result<(u64, Vec<u8>)> = read();
    if file.is_none() {
        let _ = host::fs::remove_file(&passing);
    }
    let (bytes, shown) = read.map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Answer::Now(match file {
        Some(file) => json!({ "part": part, "bytes": bytes, "file": file }),
        None => json!({ "part": part, "bytes": bytes, "offset": offset, "contents": dump(&shown, offset) }),
    }))
}

fn dump(bytes: &[u8], offset: usize) -> Vec<String> {
    let line = |(index, bytes): (usize, &[u8])| {
        let hex: Vec<String> = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let text: String = bytes.iter().map(|b| if (0x20..0x7F).contains(b) { char::from(*b) } else { '.' }).collect();
        format!("{:06x}  {:<47}  {text}", offset + index * 16, hex.join(" "))
    };
    bytes.chunks(16).enumerate().map(line).collect()
}
