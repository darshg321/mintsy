//! Embeds every entry of the top-level `library/` folder: writes a list of `(path, include_str!(..))` pairs.
use std::fmt::Write;
use std::path::{Path, PathBuf};

fn collect(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    println!("cargo:rerun-if-changed={}", folder.display());
    for item in std::fs::read_dir(folder)? {
        let path = item?.path();
        // models are crates, not entries
        let hidden =
            path.file_name().is_some_and(|name| name == "models" || name == "cores" || name.to_string_lossy().starts_with('.'));
        if path.is_dir() && !hidden {
            collect(&path, found)?;
        } else if !hidden && path.extension().is_some_and(|extension| extension == "toml") {
            found.push(path);
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = Path::new(&std::env::var("CARGO_MANIFEST_DIR")?).join("../../library").canonicalize()?;
    let mut files = Vec::new();
    collect(&root, &mut files)?;
    files.sort();
    let mut text = String::from("pub static FILES: &[(&str, &str)] = &[\n");
    for file in &files {
        println!("cargo:rerun-if-changed={}", file.display());
        let name = file.strip_prefix(&root)?.to_string_lossy().replace('\\', "/");
        writeln!(text, "    ({name:?}, include_str!({:?})),", file.display().to_string())?;
    }
    text.push_str("];\n");
    std::fs::write(Path::new(&std::env::var("OUT_DIR")?).join("files.rs"), text)?;
    Ok(())
}
