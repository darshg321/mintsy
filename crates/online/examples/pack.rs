//! Makes the zip files of the examples: `pack OUT [LIST]`, by `examples.toml` of this crate unless another list is named. Each is a project as the installed program makes it, so that everything a
//! board needs is in it, wherever its files lie on this computer.
use control::{Desk, Keep};
use online::{bring, zip};
use project::{Known, Project};
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;

#[derive(Deserialize)]
struct List {
    example: Vec<Example>,
}
#[derive(Deserialize)]
struct Example {
    name: String,
    folder: String,
    title: String,
    about: String,
    /// What to try first, shown until somebody touches anything.
    #[serde(default)]
    hint: String,
    notice: Option<String>,
    /// Why it is not offered yet, although it is ready.
    waits: Option<String>,
    /// Commands that the board gets before it is packed, so that it arrives in that state: a file beside `board.toml` with a command and
    /// its arguments as JSON in each line. A text "@FILE" is what is in that file.
    first: Option<String>,
}

/// Switches a project on, carries out these commands, and switches it off: its memories are then as after a run. What was worked out
/// about its copper goes into the project, if this program has a place of its own for that.
fn run(project: &Project, commands: Option<&Path>) -> Result<(), String> {
    let kept = std::env::var_os("XDG_CACHE_HOME").and_then(|_| circuit::kept_in());
    let _ = kept.as_ref().map(std::fs::remove_dir_all);

    let desk = Desk::new(Keep::Here, None);
    let call = |command: &str, given: Value| {
        let given = given.as_object().cloned().unwrap_or_default();
        desk.call(command, given).map_err(|error| format!("{}: {command}: {error}", project.name()))
    };
    let read = |file: &Path| std::fs::read_to_string(file).map_err(|error| format!("{}: {error}", file.display()));
    call("load", json!({ "board": project.folder() }))?;
    call("speed", json!({ "to": "max" }))?;
    let folder = commands.and_then(Path::parent).unwrap_or(Path::new("."));
    let commands = commands.map(read).transpose()?.unwrap_or_default();
    for line in commands.lines().filter(|line| !line.is_empty() && !line.starts_with('#')) {
        let (command, given) = line.split_at(line.find('{').unwrap_or(line.len()));
        let mut given: Value =
            serde_json::from_str(if given.is_empty() { "{}" } else { given }).map_err(|error| format!("{line}: {error}"))?;
        if let Some(file) = given["text"].as_str().and_then(|text| text.strip_prefix('@')) {
            given["text"] = json!(read(&folder.join(file))?);
        }
        call(command.trim(), given)?;
    }
    // a board that does not come up is nothing to show, whatever the reason
    call("run", json!({ "seconds": 0.5 }))?;
    let findings = call("findings", json!({}))?;
    let stands = |finding: &&Value| {
        finding["severity"] == "error" && ["power", "silent", "program"].iter().any(|kind| finding["kind"] == *kind)
    };
    let wrong =
        findings["findings"].as_array().and_then(|all| all.iter().find(stands)).map(|finding| finding["message"].to_string());
    call("speed", json!({ "to": 1 }))?;
    call("stop", json!({}))?;
    desk.end();
    if let Some(kept) = kept.filter(|kept| kept.is_dir()) {
        project::disk::copy_folder(&kept, &project.folder().join(bring::COPPER))?;
    }
    // it was not the visitor who ran it
    for folder in ["runs", "recordings"] {
        let _ = std::fs::remove_dir_all(project.folder().join(folder));
    }
    wrong.map_or(Ok(()), Err)
}

/// Nobody else has the folders of the computer that packs, so an example is made from the drawings that it brings, and names no others.
fn stand_alone(project: &Project) -> Result<(), String> {
    let mut own = project.harness()?;
    let copies = project.folder().join(kicad::SOURCE);
    for path in [&mut own.schematic, &mut own.pcb] {
        let copy = path.file_name().map(|name| copies.join(name)).filter(|copy| copy.is_file());
        *path = copy.unwrap_or_else(|| std::mem::take(path));
    }
    own.from = Some(own.schematic.clone());
    for origin in own.origins.values_mut() {
        origin.from = Path::new(&origin.from).file_name().unwrap_or_default().to_string_lossy().into_owned();
    }
    project.write_harness(&own)
}

fn main() -> Result<(), String> {
    control::keep_apart();
    online::library::unpack();
    let mut words = std::env::args().skip(1);
    let out = words.next().ok_or("pack OUT [LIST]")?;
    let out = Path::new(&out);
    let sources = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let failed = |what: &Path| {
        let what = what.display().to_string();
        move |error: std::io::Error| format!("{what}: {error}")
    };
    let list = words.next().map_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("examples.toml"), Into::into);
    let list: List =
        toml::from_str(&std::fs::read_to_string(&list).map_err(failed(&list))?).map_err(|error| error.to_string())?;
    let work = std::env::temp_dir().join(format!("boardsim-examples-{}", std::process::id()));
    std::fs::create_dir_all(out).map_err(failed(out))?;
    let mut index = Vec::new();
    for example in list.example {
        if let Some(why) = &example.waits {
            println!("{} is left out: {why}", example.name);
            continue;
        }
        let board = sources.join(&example.folder).join("board.toml");
        // boards of other people are fetched and not kept here
        let harness = match kicad::Harness::load(&board) {
            Ok(harness) if harness.schematic.is_file() || harness.pcb.is_file() => harness,
            Ok(harness) => {
                println!("{} is left out: there is no {}", example.name, harness.schematic.display());
                continue;
            }
            Err(why) => {
                println!("{} is left out: {why:#}", example.name);
                continue;
            }
        };
        // without its program the board would only stand there
        if let Some(program) = harness.programs.values().find(|program| !program.file.is_file()) {
            println!("{} is left out: there is no {}", example.name, program.file.display());
            continue;
        }
        let project = Known::at(&work.join("known")).make(&board, &work.join(&example.name), Some(&example.name))?;
        // a project that somebody opens elsewhere has its programs with it
        let mut own = project.harness()?;
        for (processor, program) in &mut own.programs {
            program.file = project.keep_program(processor, &program.file)?;
        }
        project.write_harness(&own)?;
        // one example that does not run is no reason to have no page
        let first = example.first.as_ref().map(|first| sources.join(&example.folder).join(first));
        if let Err(why) = run(&project, first.as_deref()) {
            println!("{} is left out: {why}", example.name);
            continue;
        }
        stand_alone(&project)?;
        if let Some(notice) = &example.notice {
            let file = project.folder().join("NOTICE.txt");
            std::fs::write(&file, notice).map_err(failed(&file))?;
        }
        let packed = bring::give(project.folder(), zip::now())?;
        let file = out.join(format!("{}.zip", example.name));
        std::fs::write(&file, &packed.bytes).map_err(failed(&file))?;
        println!("{}: {} kB", example.name, packed.bytes.len() / 1024);
        index.push(json!({ "name": example.name, "title": example.title, "about": example.about, "hint": example.hint }));
    }
    let file = out.join("index.json");
    std::fs::write(&file, Value::from(index).to_string()).map_err(failed(&file))?;
    let _ = std::fs::remove_dir_all(&work);
    Ok(())
}
