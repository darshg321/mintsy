//! The fingerprint of everything that decides how the types of this crate lie in memory and what they mean: the compiler,
//! the sources of this crate, and the versions of the crates whose types appear in its interface.
use std::path::{Path, PathBuf};
use std::process::Command;

/// FNV-1a with 128 bits. Not for keeping anyone out, only for telling builds apart.
struct Hash(u128);
impl Hash {
    fn add(&mut self, bytes: &[u8]) {
        for byte in bytes.iter().chain(&[0xFF]) {
            self.0 = (self.0 ^ u128::from(*byte)).wrapping_mul(0x0000_0000_0100_0000_0000_0000_0000_013B);
        }
    }
}

fn sources(folder: &Path, found: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for item in std::fs::read_dir(folder)? {
        let path = item?.path();
        if path.is_dir() {
            sources(&path, found)?;
        } else {
            found.push(path);
        }
    }
    Ok(())
}

/// The lines of the lock file about the crates whose types modules and base exchange.
fn locked(lock: &str) -> String {
    let shared =
        |block: &&str| ["serde_json", "serde", "serde_core"].iter().any(|name| block.contains(&format!("name = \"{name}\"\n")));
    lock.split("[[package]]").filter(shared).collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR")?);
    let lock = root.join("../../Cargo.lock");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={}", lock.display());
    let mut hash = Hash(0x6C62_272E_07BB_0142_62B8_2175_6295_C58D);
    hash.add(&Command::new(std::env::var("RUSTC")?).arg("-vV").output()?.stdout);
    // not the panic strategy: it changes no type, and base and modules each have a std of their own
    hash.add(std::env::var("TARGET")?.as_bytes());
    hash.add(locked(&std::fs::read_to_string(lock)?).as_bytes());
    let mut files = Vec::new();
    sources(&root.join("src"), &mut files)?;
    files.sort();
    for file in files {
        hash.add(file.strip_prefix(&root)?.to_string_lossy().as_bytes());
        hash.add(&std::fs::read(&file)?);
    }
    println!("cargo:rustc-env=BOARD_FINGERPRINT={:032x}", hash.0);
    Ok(())
}
