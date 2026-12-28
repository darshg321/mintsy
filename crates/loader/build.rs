//! The compiler this program is made with: a module has to come from the same one.
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=BOARDSIM_PACKED");
    // where the library is while developing. A program that is packed goes elsewhere and must not look there
    if std::env::var_os("BOARDSIM_PACKED").is_none() {
        let sources = std::path::Path::new(&std::env::var("CARGO_MANIFEST_DIR")?).join("../..").canonicalize()?;
        println!("cargo:rustc-env=BOARDSIM_SOURCES={}", sources.display());
    }
    let version = Command::new(std::env::var("RUSTC")?).arg("--version").output()?.stdout;
    println!("cargo:rustc-env=BUILT_WITH={}", String::from_utf8(version)?.trim());
    Ok(())
}
