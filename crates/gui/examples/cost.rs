//! What the app costs the simulation: `cost BOARD`. The board runs as fast as it can, first with nobody looking, then with the
//! app drawing it whenever it asks to be drawn. The pictures are put together, but not shown.
use control::{Desk, Keep};
use eframe::egui::vec2;
use egui_kittest::Harness;
use gui::app::App;
use gui::shelf::Shelf;
use serde_json::{Map, Value, json};
use std::time::{Duration, Instant};

/// Seconds, after as many again to warm up.
const LENGTH: f64 = 6.0;

fn main() -> Result<(), String> {
    linked::register();
    let board = std::env::args().nth(1).ok_or("cost BOARD")?;
    for _ in 0..2 {
        println!("alone      {:.3} of real speed", alone(&board)?);
        let (speed, pictures) = watched(&board);
        println!("with app   {speed:.3} of real speed, {pictures:.1} pictures a second");
    }
    Ok(())
}
fn given(value: Value) -> Map<String, Value> {
    if let Value::Object(map) = value { map } else { Map::new() }
}
fn alone(board: &str) -> Result<f64, String> {
    let desk = Desk::new(Keep::Here, None);
    desk.call("load", given(json!({ "board": board, "temporary": true })))?;
    desk.call("speed", given(json!({ "to": "max" })))?;
    let now = || desk.session().map_or(0, |(_, session)| session.live().now);
    std::thread::sleep(Duration::from_secs_f64(LENGTH));
    let (start, from) = (Instant::now(), now());
    std::thread::sleep(Duration::from_secs_f64(LENGTH));
    let speed = (now() - from) as f64 / start.elapsed().as_nanos() as f64;
    desk.end();
    Ok(speed)
}
fn watched(board: &str) -> (f64, f64) {
    let draw = |ui: &mut eframe::egui::Ui, app: &mut Option<App>| {
        if let Some(app) = app {
            app.show(ui);
        }
    };
    let mut harness =
        Harness::builder().with_size(vec2(1920.0, 1080.0)).with_context_setup(gui::theme::set_up).build_ui_state(draw, None);
    let mut app = App::new(&harness.ctx, Shelf::none());
    app.look(board);
    *harness.state_mut() = Some(app);
    let mut pictures = 0;
    let mut pass = |harness: &mut Harness<Option<App>>, seconds: f64| {
        pictures = 0;
        let start = Instant::now();
        while start.elapsed().as_secs_f64() < seconds {
            if harness.ctx.has_requested_repaint() {
                harness.step();
                let shapes = harness.output().shapes.clone();
                let _ = harness.ctx.tessellate(shapes, 1.0);
                pictures += 1;
            }
            std::thread::sleep(Duration::from_millis(4));
        }
        pictures
    };
    pass(&mut harness, 2.0);
    if let Some(app) = harness.state_mut() {
        app.tell("speed", json!({ "to": "max" }));
    }
    pass(&mut harness, LENGTH);
    let now = |harness: &Harness<Option<App>>| harness.state().as_ref().map_or(0, |app| app.now.ns);
    let (start, from) = (Instant::now(), now(&harness));
    let pictures = pass(&mut harness, LENGTH);
    let speed = (now(&harness) - from) as f64 / start.elapsed().as_nanos() as f64;
    if let Some(app) = harness.state() {
        app.link.end();
    }
    (speed, f64::from(pictures) / LENGTH)
}
