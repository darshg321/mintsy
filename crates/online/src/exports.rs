//! What the scripts of the page call.
use crate::far::Far;
use crate::zip::Packed;
use control::parcel::Parcel;
use host::time::Duration;
use js_sys::Uint8Array;
use std::path::Path;
use wasm_bindgen::prelude::wasm_bindgen;
use wasm_bindgen::{JsCast, JsValue};

/// What the browser keeps. The library comes with the program, and /tmp is nobody's.
const KEPT: &str = "/home";

/// Leaves the reason where the scripts look for it: a panic ends the program here.
pub(crate) fn tell_troubles() {
    std::panic::set_hook(Box::new(|why| {
        let why = JsValue::from_str(&why.to_string());
        let _ = js_sys::Reflect::set(&js_sys::global(), &JsValue::from_str("boardsim_trouble"), &why);
    }));
}

/// Hands a line about long work to the scripts at once, while this program goes on with it.
fn progress(text: &str) {
    let says = js_sys::Reflect::get(&js_sys::global(), &JsValue::from_str("boardsim_progress"));
    if let Some(says) = says.ok().and_then(|says| says.dyn_into::<js_sys::Function>().ok()) {
        let _ = says.call1(&JsValue::NULL, &JsValue::from_str(text));
    }
}

fn packed(parcels: Vec<Parcel>) -> Vec<Uint8Array> {
    parcels.iter().map(|parcel| Uint8Array::from(&parcel.pack()[..])).collect()
}

/// A file for the visitor.
#[wasm_bindgen]
pub struct Gift {
    file: Packed,
    purpose: String,
}
#[wasm_bindgen]
impl Gift {
    pub fn name(&self) -> String {
        self.file.name.clone()
    }
    /// "save", "show" or "play".
    pub fn purpose(&self) -> String {
        self.purpose.clone()
    }
    pub fn bytes(&self) -> Uint8Array {
        Uint8Array::from(&self.file.bytes[..])
    }
}

/// The boards, for the worker.
#[wasm_bindgen]
pub struct Simulation(Far);

#[wasm_bindgen]
impl Simulation {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        tell_troubles();
        control::progress::listen(progress);
        crate::library::unpack();
        Self(Far::new())
    }
    /// While nobody waits for anything: what the first board needs.
    pub fn warm(&self) {
        self.0.warm();
    }
    /// A message from the window or the storage.
    pub fn order(&mut self, message: &[u8]) {
        if let Ok(parcel) = Parcel::unpack(message) {
            self.0.order(parcel);
        }
    }
    /// Lets time pass for about so many milliseconds. Returns after how many it wants that again, or nothing without a board.
    pub fn turn(&mut self, milliseconds: f64) -> Option<f64> {
        let next = self.0.turn(Duration::from_secs_f64(milliseconds / 1000.0))?;
        Some(next.as_secs_f64() * 1000.0)
    }
    /// Messages for the window.
    pub fn take(&mut self) -> Vec<Uint8Array> {
        packed(self.0.take())
    }
    /// Keeps files of the visitor. Returns what to open.
    pub fn bring(&mut self, name: &str, names: Vec<String>, contents: Vec<Uint8Array>, keep: bool) -> Result<String, String> {
        let files = names.into_iter().zip(contents).map(|(name, bytes)| Packed { name, bytes: bytes.to_vec() }).collect();
        let home = Path::new(if keep { KEPT } else { "/tmp" });
        Ok(crate::bring::bring(home, name, files)?.display().to_string())
    }
    /// Messages for another worker, which does what takes long and answers in the place of this one.
    pub fn aside(&mut self) -> Vec<Uint8Array> {
        packed(self.0.aside(&[Path::new(KEPT), Path::new("/tmp")]))
    }
    /// Files for the visitor.
    pub fn gifts(&mut self) -> Vec<Gift> {
        self.0.gifts().into_iter().map(|(file, purpose)| Gift { file, purpose }).collect()
    }
    /// Files that were written since the last time, for the storage and the window.
    pub fn files(&mut self) -> Vec<Uint8Array> {
        packed(Far::files(&[Path::new(KEPT)]))
    }
}
impl Default for Simulation {
    fn default() -> Self {
        Self::new()
    }
}

/// Puts a file into the memory of this program. For the comparison with the installed one (`tests/trial.mjs`).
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
