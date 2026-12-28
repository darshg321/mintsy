//! Reviews board files without the rest of `BoardSim`: `cargo run -p review --example review -- MAKER [--all|--json|--count] BOARD...`
use anyhow::Result;
use kicad::layout::Layout;
use review::{Board, Verdict, Wish};
use std::path::{Path, PathBuf};

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let maker = if args.is_empty() { "jlcpcb".to_owned() } else { args.remove(0) };
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    let (all, json, count) = (has("--all"), has("--json"), has("--count"));
    let makers = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../library/makers"));
    let maker = review::maker::find(&maker, &[makers])?;
    for path in args.iter().filter(|arg| !arg.starts_with("--")).map(Path::new) {
        let start = std::time::Instant::now();
        // without its schematic if that cannot be read
        let loaded = kicad::load_with(path, kicad::Source::Schematic, &kicad::Changes::default());
        let layout = Layout::load(path)?;
        let read = start.elapsed();
        let name = path.file_stem().and_then(|name| name.to_str()).unwrap_or_default();
        let board = match &loaded {
            Ok(loaded) => Board::with(name, layout, loaded),
            Err(_) => Board::new(name, layout),
        };
        let result = review::review(&board, &maker, &Wish::default());
        if json {
            println!("{}", serde_json::to_string_pretty(&result)?);
        } else if count {
            let of = |verdict| {
                let own = result.remarks.iter().filter(|remark| remark.verdict == verdict);
                own.map(|remark| format!("{}*{}", remark.rule, remark.count)).collect::<Vec<_>>().join(" ")
            };
            println!(
                "{name}: {:?}, read {} ms, all {} ms\n  serious: {}\n  worth: {}\n  minor: {}",
                result.decision,
                read.as_millis(),
                start.elapsed().as_millis(),
                of(Verdict::Serious),
                of(Verdict::Worth),
                of(Verdict::Minor)
            );
        } else {
            println!("{}", review::text(&result, all));
        }
    }
    Ok(())
}
