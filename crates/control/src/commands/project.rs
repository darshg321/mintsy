//! Projects as things on the disk, and what was recorded in them. Everything else uses the project of the running board by itself.
use super::Answer;
use crate::args::Args;
use crate::wire::known;
use crate::world::World;
use project::Project;
use serde_json::{Map, Value, json};
use std::path::PathBuf;

type Result<T = Value> = std::result::Result<T, String>;

pub fn list(_args: &Args) -> Result {
    let mut all: Vec<(String, Value)> = known()?.folders().into_iter().map(line).collect();
    all.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(json!({ "projects": all.into_iter().map(|(_, line)| line).collect::<Vec<_>>() }))
}
/// With the time it was used last, to sort by.
fn line(folder: PathBuf) -> (String, Value) {
    let Some(project) = Project::at(&folder) else {
        let trouble = if host::fs::is_dir(&folder) {
            "there is no project in this folder any more"
        } else {
            "the folder is gone, or on a disk that is not there"
        };
        let trouble = format!("{trouble}. If it was moved, `load` it from its new place once");
        return (
            String::new(),
            json!({ "name": folder.file_name().unwrap_or_default().to_string_lossy(), "folder": folder, "trouble": trouble }),
        );
    };
    let mut line = json!({ "name": project.name(), "folder": folder, "bytes": project.bytes() });
    let mut used = String::new();
    match project.harness() {
        Ok(harness) => {
            used.clone_from(&harness.made);
            line["from"] = json!(harness.from);
            if host::fs::is_file(&harness.pcb) {
                line["drawing"] = json!(harness.pcb);
            }
        }
        Err(why) => line["trouble"] = json!(why),
    }
    if let Some(run) = project.last_run() {
        used.clone_from(&run.when);
        line["last_run"] = json!({ "state": run.state, "errors": run.errors, "seconds": run.seconds });
    }
    if let Some(session) = project.running() {
        line["running"] = json!(session);
    }
    line["last_used"] = json!(used.get(..16));
    (used, line)
}

fn made(project: &Project) -> Value {
    json!({ "name": project.name(), "folder": project.folder() })
}
fn chosen(args: &Args) -> PathBuf {
    crate::file::expand(args.must("folder"))
}
pub fn plan(args: &Args) -> Result {
    let known = known()?;
    if let Some(project) = known.find(args.must("board"))? {
        return Ok(json!({ "name": project.name(), "folder": project.folder(), "is_new": false }));
    }
    let place = known.plan(&crate::file::expand(args.must("board")), &chosen(args), args.text("name"))?;
    let name = place.folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(json!({ "name": name, "folder": place.folder, "is_new": place.is_new }))
}
pub fn new(args: &Args) -> Result {
    let (known, board) = (known()?, args.must("board"));
    if let Some(project) = known.find(board)? {
        let folder = project.folder().display();
        return Err(format!(
            "{} is the project of this board already: {folder}; `project copy` makes a second one",
            project.name()
        ));
    }
    known.make(&crate::file::expand(board), &chosen(args), args.text("name")).map(|project| made(&project))
}
pub fn rename(args: &Args) -> Result {
    known()?.rename(args.must("name"), args.must("to")).map(|project| made(&project))
}
pub fn move_to(args: &Args) -> Result {
    known()?.move_to(args.must("name"), &chosen(args)).map(|project| made(&project))
}
pub fn copy(args: &Args) -> Result {
    known()?.copy(args.must("name"), &chosen(args)).map(|project| made(&project))
}
pub fn delete(args: &Args) -> Result {
    let trashed = known()?.delete(args.must("name"))?;
    Ok(json!({ "deleted": args.must("name"), "in_the_trash": trashed }))
}
pub fn forget(args: &Args) -> Result {
    let folder = known()?.forget(args.must("name"))?;
    Ok(json!({ "forgotten": args.must("name"), "still_there": folder }))
}

const NONE: &str = "this board was loaded as a temporary one: nothing of it is kept";

fn of(world: &World) -> Result<&Project> {
    world.keeper.as_ref().map(|keeper| &keeper.project).ok_or_else(|| NONE.to_owned())
}
fn named(args: &Args) -> Result<Project> {
    known()?.must(args.must("board"))
}

pub fn view(world: &mut World, args: &Args) -> Result<Answer> {
    let project = of(world)?;
    if let Some(new) = args.table("set") {
        project.write_view(new)?;
    }
    Ok(Answer::Now(json!({ "view": project.view() })))
}

fn runs_of(project: &Project) -> Value {
    json!({ "runs": project.runs() })
}
pub fn runs(args: &Args) -> Result {
    Ok(runs_of(&named(args)?))
}
pub fn runs_here(world: &mut World, _args: &Args) -> Result<Answer> {
    world.keep_now(); // this one too
    Ok(Answer::Now(runs_of(of(world)?)))
}

fn recordings_of(project: &Project) -> Value {
    let line = |(name, recording, file): (String, project::Recording, PathBuf)| {
        json!({
            "name": name, "kind": recording.kind, "when": recording.when, "nets": recording.nets, "seconds": recording.seconds,
            "bytes": project::disk::bytes(&file), "file": file,
        })
    };
    json!({ "recordings": project.recordings().into_iter().map(line).collect::<Vec<_>>() })
}
pub fn recordings(args: &Args) -> Result {
    Ok(recordings_of(&named(args)?))
}
pub fn recordings_here(world: &mut World, _args: &Args) -> Result<Answer> {
    Ok(Answer::Now(recordings_of(of(world)?)))
}

fn recorded(project: &Project, name: &str) -> Result {
    let none = || format!("there is no recording {name} that can be shown; `recordings` lists them");
    let text = project.recorded(name).ok_or_else(none)?;
    let all: Map<String, Value> = serde_json::from_str(&text).map_err(|error| format!("{name} cannot be read: {error}"))?;
    Ok(all.into())
}
pub fn recording(args: &Args) -> Result {
    recorded(&named(args)?, args.must("name"))
}
pub fn recording_here(world: &mut World, args: &Args) -> Result<Answer> {
    recorded(of(world)?, args.must("name")).map(Answer::Now)
}
