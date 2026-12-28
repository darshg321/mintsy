//! The window: the app of the installed program, drawn into a canvas of the page. Its board runs in the worker.
use eframe::{WebOptions, WebRunner};
use gui::link::{Example, Page};
use gui::shelf::Shelf;
use js_sys::{Array, Function, Uint8Array};
use wasm_bindgen::JsValue;
use wasm_bindgen::prelude::wasm_bindgen;
use web_sys::HtmlCanvasElement;

/// What the scripts do for the window.
struct Scripts {
    send: Function,
    pick: Function,
    example: Function,
}

impl Page for Scripts {
    fn send(&self, message: Vec<u8>) {
        let _ = self.send.call1(&JsValue::NULL, &Uint8Array::from(&message[..]));
    }
    fn pick(&self, number: u64, folder: bool, endings: &[&str]) {
        let endings: Array = endings.iter().map(|ending| JsValue::from_str(ending)).collect();
        let _ = self.pick.call3(&JsValue::NULL, &(number as f64).into(), &folder.into(), &endings);
    }
    fn open_example(&self, name: &str) {
        let _ = self.example.call1(&JsValue::NULL, &name.into());
    }
}

/// Starts the app. `examples`: name, title, one sentence and a hint of each, one after the other.
#[wasm_bindgen]
pub async fn open_window(
    canvas: HtmlCanvasElement,
    send: Function,
    pick: Function,
    example: Function,
    examples: Vec<String>,
) -> Result<(), JsValue> {
    crate::exports::tell_troubles();
    let examples = examples.chunks_exact(4).map(|words| Example {
        name: words[0].clone(),
        title: words[1].clone(),
        about: words[2].clone(),
        hint: words[3].clone(),
    });
    gui::link::plug(Box::new(Scripts { send, pick, example }), examples.collect());
    if let Some(file) = control::config::usual_file() {
        control::config::use_file(file);
    }
    let start = |context: &eframe::CreationContext| -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Box::new(gui::app::App::new(&context.egui_ctx, Shelf::usual())))
    };
    WebRunner::new().start(canvas, WebOptions::default(), Box::new(start)).await
}

/// A message from the simulation.
#[wasm_bindgen]
pub fn hear(message: &[u8]) {
    gui::link::hear(message);
}
/// What the visitor has chosen for `pick`.
#[wasm_bindgen]
pub fn picked(number: f64, path: Option<String>) {
    gui::link::picked(number as u64, path);
}
/// Files were brought by the visitor: what to open, or why that is not possible, and a line to show until he touches anything.
#[wasm_bindgen]
pub fn open_board(path: &str, error: &str, hint: &str) {
    gui::link::brought(if error.is_empty() { Ok(path.into()) } else { Err(error.to_owned()) }, hint);
}
/// How far the simulation is with something that takes long.
#[wasm_bindgen]
pub fn progress(text: &str) {
    control::progress::say(text);
}
/// Something that the visitor should know.
#[wasm_bindgen]
pub fn note(text: &str) {
    gui::link::note(text.to_owned());
}
/// The name of the board that is shown.
#[wasm_bindgen]
pub fn board() -> Option<String> {
    gui::link::board()
}
/// The simulation has ended for good.
#[wasm_bindgen]
pub fn crashed(why: &str) {
    gui::link::crashed(why);
}
/// The board as it is, as JSON: for tests, and for whoever shows this page as a part of his own.
#[wasm_bindgen]
pub fn about() -> String {
    gui::link::about().to_string()
}
/// Where the project of this name is, if the visitor has one.
#[wasm_bindgen]
pub fn project(name: &str) -> Option<String> {
    let folder = format!("/home/projects/{name}");
    host::fs::exists(format!("{folder}/board.toml")).then_some(folder)
}
