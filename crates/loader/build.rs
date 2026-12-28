//! The compiler this program is made with: a module has to come from the same one.
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    let version = Command::new(std::env::var("RUSTC")?).arg("--version").output()?.stdout;
    println!("cargo:rustc-env=BUILT_WITH={}", String::from_utf8(version)?.trim());
    Ok(())
}
