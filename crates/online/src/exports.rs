//! What the scripts of the page call.
use wasm_bindgen::prelude::wasm_bindgen;

/// Once, before anything else.
#[wasm_bindgen]
pub fn unpack() {
    crate::library::unpack();
}

/// Puts a file into the memory of this program.
#[wasm_bindgen]
pub fn put_file(path: &str, bytes: Vec<u8>) {
    host::memory::place(path, bytes);
}

/// Runs a board and returns the sum of the result, the seconds it took to get ready, the seconds of the run, and what came out.
#[wasm_bindgen]
pub fn trial(path: &str, ms: u32) -> Result<Vec<String>, String> {
    let trial = crate::trial::run(path, u64::from(ms))?;
    Ok(vec![format!("{:016x}", trial.sum), trial.ready.to_string(), trial.took.to_string(), trial.text])
}
