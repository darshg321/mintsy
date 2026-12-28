//! Makes the zip files of the examples: `pack OUT [LIST]`, by `examples.toml` of this crate unless another list is named. Each is a project as the installed program makes it, so that everything a
//! board needs is in it, wherever its files lie on this computer.
use online::{bring, zip};
use project::Known;
use serde::Deserialize;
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
}

fn main() -> Result<(), String> {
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
        let board = sources.join(&example.folder).join("board.toml");
        let harness = kicad::Harness::load(&board).map_err(|error| format!("{}: {error:#}", board.display()))?;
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
        if let Some(notice) = &example.notice {
            let file = project.folder().join("NOTICE.txt");
            std::fs::write(&file, notice).map_err(failed(&file))?;
        }
        let packed = bring::give(project.folder(), zip::now())?;
        let file = out.join(format!("{}.zip", example.name));
        std::fs::write(&file, &packed.bytes).map_err(failed(&file))?;
        println!("{}: {} kB", example.name, packed.bytes.len() / 1024);
        index.push(
            serde_json::json!({ "name": example.name, "title": example.title, "about": example.about, "hint": example.hint }),
        );
    }
    let file = out.join("index.json");
    std::fs::write(&file, serde_json::Value::from(index).to_string()).map_err(failed(&file))?;
    let _ = std::fs::remove_dir_all(&work);
    Ok(())
}
