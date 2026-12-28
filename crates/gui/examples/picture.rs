//! Pictures of the app without a window: `picture BOARD FILE.png [WxH] [light] [2x] STEP...`
//!
//! A step is `key:Ctrl+P`, `text:u5`, `click:600,300`, `move:600,300`, `drag:600,300,50,0`, `wait:0.5` (seconds), `save:other.png`
//! or `time:20` (how long a picture takes, as the middle of so many).
use eframe::egui;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Theme, pos2, vec2};
use egui_kittest::Harness;
use gui::app::App;
use gui::shelf::Shelf;
use std::time::{Duration, Instant};

type State = Option<App>;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    linked::register();
    let words: Vec<String> = std::env::args().skip(1).collect();
    let [board, file, rest @ ..] = &words[..] else { return Err("picture BOARD FILE.png [WxH] [light] [2x] STEP...".into()) };
    let is = |word: &str| rest.iter().any(|other| other == word);
    let size = rest.iter().find_map(|word| word.split_once('x').and_then(|(w, h)| Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))));
    let scale = if is("2x") { 2.0 } else { 1.0 };
    let (w, h) = size.unwrap_or((1366.0, 768.0));
    let mut harness: Harness<State> = Harness::builder()
        .with_size(vec2(w, h) / scale)
        .with_pixels_per_point(scale)
        .with_theme(if is("light") { Theme::Light } else { Theme::Dark })
        .with_context_setup(gui::theme::set_up)
        .wgpu()
        .build_ui_state(|ui, app: &mut State| app.get_or_insert_with(|| App::new(ui.ctx(), Shelf::none())).show(ui), None);
    let begin = Instant::now();
    if board != "-" {
        harness.state_mut().as_mut().ok_or("no app")?.load(board);
        while harness.state().as_ref().is_some_and(|app| app.board.is_none()) && begin.elapsed() < Duration::from_secs(60) {
            pass(&mut harness, 0.02);
        }
        println!("the board was there after {:.0?}", begin.elapsed());
    }
    pass(&mut harness, 1.0);
    for step in rest.iter().filter_map(|word| word.split_once(':')) {
        let numbers: Vec<f32> = step.1.split(',').filter_map(|number| number.parse().ok()).collect();
        match step {
            ("key", words) => press(&mut harness, words)?,
            ("text", text) => harness.event(Event::Text(text.to_owned())),
            ("move", _) => harness.event(Event::PointerMoved(point(&numbers)?)),
            ("click", _) => {
                let at = point(&numbers)?;
                harness.event(Event::PointerMoved(at));
                harness.step();
                for pressed in [true, false] {
                    harness.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
                    harness.step();
                }
            }
            ("wait", _) => pass(&mut harness, numbers.first().copied().unwrap_or(0.0).into()),
            ("save", file) => save(&mut harness, file)?,
            ("time", _) => time(&mut harness, numbers.first().copied().unwrap_or(20.0) as usize),
            _ => return Err(format!("what is {}:{}?", step.0, step.1).into()),
        }
        pass(&mut harness, 0.15);
    }
    save(&mut harness, file)
}

fn point(numbers: &[f32]) -> Result<Pos2, String> {
    if let [x, y, ..] = numbers { Ok(pos2(*x, *y)) } else { Err("a point is X,Y".into()) }
}
fn press(harness: &mut Harness<State>, words: &str) -> Result<(), String> {
    let mut held = Modifiers::NONE;
    let mut name = words;
    while let Some((before, after)) = name.split_once('+').filter(|(before, after)| !before.is_empty() && !after.is_empty()) {
        match before {
            "Ctrl" => held = held | Modifiers::CTRL | Modifiers::COMMAND,
            "Shift" => held = held | Modifiers::SHIFT,
            _ => held = held | Modifiers::ALT,
        }
        name = after;
    }
    let key = Key::from_name(name).ok_or_else(|| format!("no key {name}"))?;
    harness.key_press_modifiers(held, key);
    harness.step();
    Ok(())
}
/// Lets real time pass, in which the board runs.
fn pass(harness: &mut Harness<State>, seconds: f64) {
    let start = Instant::now();
    loop {
        harness.step();
        if start.elapsed().as_secs_f64() >= seconds {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
fn save(harness: &mut Harness<State>, file: &str) -> Result<(), Box<dyn std::error::Error>> {
    harness.render()?.save(file)?;
    println!("{file}");
    Ok(())
}
/// What the processor does for one picture: when nothing moves, and when everything does.
fn time(harness: &mut Harness<State>, count: usize) {
    let middle = |mut times: Vec<Duration>| {
        times.sort();
        times[times.len() / 2]
    };
    let clock = |harness: &mut Harness<State>, zoom: bool| {
        let times = (0..count).map(|index| {
            if zoom {
                harness.event(Event::Zoom(if index % 2 == 0 { 1.05 } else { 1.0 / 1.05 }));
            }
            let start = Instant::now();
            harness.step();
            let shapes = harness.output().shapes.clone();
            let _ = harness.ctx.tessellate(shapes, harness.ctx.pixels_per_point());
            start.elapsed()
        });
        middle(times.collect())
    };
    println!("a picture takes {:.2?} standing still, {:.2?} while zooming", clock(harness, false), clock(harness, true));
}
