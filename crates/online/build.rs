//! Packs the library into the program: every file of it that a board can need, as (path, contents).
use std::fmt::Write;
use std::path::{Path, PathBuf};

/// Crates and documents: the models are linked into the program, and nobody compiles anything in a browser.
const LEFT_OUT: &[&str] = &["models", "cores", "datasheets"];

fn collect(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    println!("cargo:rerun-if-changed={}", folder.display());
    for item in std::fs::read_dir(folder)? {
        let path = item?.path();
        let hidden = path.file_name().is_some_and(|name| name.to_string_lossy().starts_with('.'));
        if path.is_dir() && !hidden {
            collect(&path, found)?;
        } else if !hidden && path.extension().is_some_and(|ending| ending == "toml") {
            found.push(path);
        }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let library = Path::new(&std::env::var("CARGO_MANIFEST_DIR")?).join("../../library").canonicalize()?;
    println!("cargo:rerun-if-changed={}", library.display());
    let mut files = Vec::new();
    for item in std::fs::read_dir(&library)? {
        let path = item?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if path.is_dir() && !name.starts_with('.') && !LEFT_OUT.contains(&name.as_str()) {
            collect(&path, &mut files)?;
        }
    }
    files.sort();
    let mut text = "pub const FILES: &[(&str, &[u8])] = &[\n".to_owned();
    for file in &files {
        let name = Path::new("/library").join(file.strip_prefix(&library)?);
        writeln!(text, "    ({:?}, include_bytes!({:?})),", name.display().to_string(), file.display().to_string())?;
    }
    text.push_str("];\n");
    std::fs::write(Path::new(&std::env::var("OUT_DIR")?).join("library.rs"), text)?;
    Ok(())
}
