//! Commands that change the parts library or what belongs to it.
use crate::args::Args;
use crate::progress::say;
use host::time::Instant;
use loader::Source;
use serde_json::{Value, json};

type Result<T = Value> = std::result::Result<T, String>;

pub fn build(args: &Args) -> Result {
    loader::refresh(None);
    let mut sources = loader::all_sources();
    let wanted = args.texts("what");
    if !wanted.is_empty() {
        let library = super::library::open()?;
        let mut chosen: Vec<Source> = Vec::new();
        for name in &wanted {
            // the crate, a model in it, or an entry that uses one
            let model = library.head(&name.to_ascii_lowercase()).map(|head| head.model.clone());
            let is = |source: &&Source| {
                source.name == *name || source.models.iter().any(|m| m.eq_ignore_ascii_case(name) || Some(m) == model.as_ref())
            };
            match sources.iter().find(is) {
                Some(source) if chosen.contains(source) => {}
                Some(source) => chosen.push(source.clone()),
                None if model.is_some() => {
                    return Err(format!("{name} needs no code of its own, so there is nothing to compile"));
                }
                None => {
                    let known: Vec<&str> = sources.iter().map(|source| source.name.as_str()).collect();
                    return Err(format!("there is no model {name}; there are {}", known.join(", ")));
                }
            }
        }
        sources = chosen;
    }
    Ok(compile(&sources))
}

/// Compiles what is missing or outdated, says how far it is, and tries whether the results can be loaded.
pub(crate) fn compile(sources: &[Source]) -> Value {
    let start = Instant::now();
    let mut told = 0;
    let built = loader::build(sources, &mut |progress| {
        if told == 0 {
            say(&format!("compiling models with code of their own: {}", progress.total));
        }
        if progress.done > told.max(1) - 1 {
            say(&format!("compiled {} ({} of {})", progress.now, progress.done, progress.total));
        }
        told = progress.done + 1;
    });
    loader::look_again();
    let folder = built.iter().find_map(|one| one.result.as_ref().ok()?.parent().map(std::path::Path::to_owned));
    let (mut compiled, mut ready, mut failed) = (Vec::new(), Vec::new(), Vec::new());
    for one in built {
        let models = sources.iter().filter(|source| source.name == one.name).flat_map(|source| &source.models);
        let loads = || models.map(|model| loader::find(model)).find_map(std::result::Result::err);
        match one.result.map(|file| (host::fs::metadata(file).map_or(0, |meta| meta.len()), loads())) {
            Ok((_, Some(why))) => failed.push(json!({ "model": one.name, "why": why })),
            Ok((bytes, None)) if one.new => compiled.push(json!({ "model": one.name, "kilobytes": bytes / 1000 })),
            Ok(_) => ready.push(one.name),
            Err(error) => {
                say(&error.to_string());
                let place = |m: &loader::Mistake| json!({ "file": m.file, "line": m.line, "message": m.message });
                let mistakes: Vec<Value> = error.mistakes.iter().map(place).collect();
                failed.push(json!({ "model": one.name, "why": error.message, "mistakes": mistakes }));
            }
        }
    }
    json!({
        "good": failed.is_empty(), "compiled": compiled, "ready_before": ready, "failed": failed,
        "seconds": start.elapsed().as_secs(), "folder": folder,
    })
}
