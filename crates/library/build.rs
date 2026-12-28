//! A number for the sources of this crate: an index of entries that another version has written is not used.
use std::hash::{DefaultHasher, Hasher};
use std::path::{Path, PathBuf};

fn collect(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for item in std::fs::read_dir(folder)? {
        let path = item?.path();
        if path.is_dir() { collect(&path, found)? } else { found.push(path) }
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=src");
    let mut files = Vec::new();
    collect(&Path::new(&std::env::var("CARGO_MANIFEST_DIR")?).join("src"), &mut files)?;
    files.sort();
    let mut hasher = DefaultHasher::new();
    for file in &files {
        hasher.write(&std::fs::read(file)?);
    }
    println!("cargo:rustc-env=LIBRARY_SOURCES={:016x}", hasher.finish());
    Ok(())
}
