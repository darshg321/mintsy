//! Pictures of the app without a window: `picture BOARD FILE.png [WxH] [light] [2x] [schematic|both] STEP...`
//!
//! A step is `key:Ctrl+P`, `text:u5`, `click:600,300`, `on:Record` (a click on whatever says that), `scroll:600,650,5` (lines), `call:strike {"at": "J1"}` (any command), `until:Listen again` (waits for the words), `move:600,300`, `zoom:600,300,4`, `menu:600,300` (a right click), `drag:100,100,300,200`,
//! `drop:FILE,FILE` (files dropped on the window), `clip:FOLDER,60,30` (60 pictures at 30 in a second), `wait:0.5` (seconds), `save:other.png`
//! or `time:20` (how long a picture takes, as the middle of so many). `projects=A,B` makes projects of other boards first, in a folder
//! that is gone afterwards, `other=A` has another program switch a board on, `ideal` leaves the copper of the layout out, and `ask` opens the board as somebody who has no project of it yet. BOARD can be `-`.
use eframe::egui;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable as _;
use gui::app::App;
use gui::middle::Middle;
use gui::shelf::Shelf;
use std::time::{Duration, Instant};

type State = Option<App>;

#[derive(Debug)]
struct Dropped(std::path::PathBuf);
impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|error| error.to_string())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    linked::register();
    // with a folder for sessions the boards and projects of the programs that have the same one
    if std::env::var_os("BOARDSIM_SESSIONS").is_none() {
        control::keep_apart();
    }
    let words: Vec<String> = std::env::args().skip(1).collect();
    let [board, file, rest @ ..] = &words[..] else { return Err("picture BOARD FILE.png [WxH] [light] [2x] STEP...".into()) };
    let is = |word: &str| rest.iter().any(|other| other == word);
    let size = rest
        .iter()
        .find_map(|word| word.split_once('x').and_then(|(w, h)| Some((w.parse::<f32>().ok()?, h.parse::<f32>().ok()?))));
    let scale = if is("2x") { 2.0 } else { 1.0 };
    let (w, h) = size.unwrap_or((1366.0, 768.0));
    let mut harness: Harness<State> = Harness::builder()
        .with_size(vec2(w, h) / scale)
        .with_pixels_per_point(scale)
        .with_context_setup(gui::theme::set_up)
        .wgpu()
        .build_ui_state(draw, None);
    let mut app = App::new(&harness.ctx, Shelf::none());
    let theme = if is("light") { "light" } else { "dark" };
    app.set("appearance.theme", Some(&theme.into()));
    if let Some(name) = rest.iter().find_map(|word| word.strip_prefix("theme=")) {
        app.set(&format!("appearance.{theme}"), Some(&name.replace('_', " ").into()));
    }
    let middle = if is("schematic") { Middle::Schematic } else { Middle::Board };
    app.docks.middle = if is("both") { Middle::Both } else { middle };
    let place = std::env::temp_dir().join(format!("boardsim-picture-{}", std::process::id()));
    let others = rest.iter().find_map(|word| word.strip_prefix("projects=")).map(|boards| boards.split(','));
    for other in others.into_iter().flatten() {
        let folder = place.join(other.split('/').nth(1).unwrap_or(other));
        app.link.call("project new", serde_json::json!({ "board": other, "folder": folder }))?;
    }
    // as a terminal or an agent would: it reaches this program through sockets only
    let other = control::Desk::new(control::Keep::Here, None);
    for board in rest.iter().filter_map(|word| word.strip_prefix("other=")) {
        let given = serde_json::json!({ "board": board, "temporary": true });
        other.call("load", given.as_object().cloned().unwrap_or_default())?;
    }
    app.start.refresh();
    *harness.state_mut() = Some(app);
    if is("ask") {
        harness.state_mut().as_mut().ok_or("no app")?.load(board);
        pass(&mut harness, 1.0);
    }
    let begin = Instant::now();
    if board != "-" && !is("ask") {
        let app = harness.state_mut().as_mut().ok_or("no app")?;
        let physics = if is("ideal") { "ideal" } else { "real" };
        app.start.load(&app.link, board, serde_json::json!({ "temporary": true, "physics": physics }), None);
        while harness.state().as_ref().is_some_and(|app| app.board.is_none()) && begin.elapsed() < Duration::from_secs(400) {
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
            ("click", _) => click(&mut harness, point(&numbers)?),
            ("on", words) => {
                let at = found(&harness, words).ok_or_else(|| format!("nothing says {words}"))?;
                click(&mut harness, at);
            }
            ("until", words) => {
                let begin = Instant::now();
                while found(&harness, words).is_none() {
                    if begin.elapsed() > Duration::from_secs(60) {
                        save(&mut harness, file)?;
                        return Err(format!("waited in vain for {words}").into());
                    }
                    pass(&mut harness, 0.05);
                }
            }
            // with the button down all the way, in steps that a hand makes
            ("drag", _) => {
                let [from, to] = [point(&numbers)?, point(numbers.get(2..).unwrap_or_default())?];
                let button = |pos, pressed| Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                };
                harness.event(Event::PointerMoved(from));
                harness.event(button(from, true));
                harness.step();
                for step in 1..=20 {
                    harness.event(Event::PointerMoved(from.lerp(to, step as f32 / 20.0)));
                    pass(&mut harness, 0.016);
                }
                harness.event(button(to, false));
                harness.step();
            }
            ("drop", _) => {
                let files = step.1.split(',').map(|file| std::sync::Arc::new(Dropped(file.into())) as egui::DroppedFileHandle);
                harness.input_mut().dropped_files = files.collect();
                harness.step();
            }
            // so many pictures, at so many in a second, as folder/0001.png and so on
            ("clip", _) => {
                let mut parts = step.1.split(',');
                let (Some(folder), Some(count), Some(rate)) = (parts.next(), parts.next(), parts.next()) else {
                    return Err("clip:FOLDER,COUNT,PER_SECOND".into());
                };
                let (count, rate) = (count.parse::<u32>()?, rate.parse::<f64>()?);
                std::fs::create_dir_all(folder)?;
                let begin = Instant::now();
                for number in 1..=count {
                    pass(&mut harness, (f64::from(number) / rate - begin.elapsed().as_secs_f64()).max(0.001));
                    save(&mut harness, &format!("{folder}/{number:04}.png"))?;
                }
                println!("{count} pictures in {:.1?}, {:.1?} wanted", begin.elapsed(), f64::from(count) / rate);
            }
            ("menu", _) => {
                let at = point(&numbers)?;
                harness.event(Event::PointerMoved(at));
                harness.step();
                for pressed in [true, false] {
                    harness.event(Event::PointerButton {
                        pos: at,
                        button: PointerButton::Secondary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    });
                    harness.step();
                }
            }
            ("zoom", _) => {
                harness.event(Event::PointerMoved(point(&numbers)?));
                harness.step();
                harness.event(Event::Zoom(numbers.get(2).copied().unwrap_or(2.0)));
                harness.step();
                harness.remove_cursor();
            }
            // so many lines, up if there is a minus before them
            ("scroll", _) => {
                harness.event(Event::PointerMoved(point(&numbers)?));
                harness.event(Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: vec2(0.0, -numbers.get(2).copied().unwrap_or(3.0)),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Wheel,
                    modifiers: Modifiers::NONE,
                });
                pass(&mut harness, 0.5);
            }
            ("call", words) => {
                let (command, given) =
                    words.split_once('{').map_or((words, "{}".into()), |(name, rest)| (name, format!("{{{rest}")));
                let app = harness.state().as_ref().ok_or("no app")?;
                app.link.call(command.trim().to_owned().leak(), serde_json::from_str(&given)?)?;
            }
            ("bright", _) => bright(&mut harness)?,
            ("wait", _) => pass(&mut harness, numbers.first().copied().unwrap_or(0.0).into()),
            ("save", file) => save(&mut harness, file)?,
            ("time", _) => time(&mut harness, numbers.first().copied().unwrap_or(20.0) as usize),
            _ => return Err(format!("what is {}:{}?", step.0, step.1).into()),
        }
        pass(&mut harness, 0.15);
    }
    save(&mut harness, file)?;
    let _ = std::fs::remove_dir_all(place);
    Ok(())
}

fn click(harness: &mut Harness<State>, at: Pos2) {
    harness.event(Event::PointerMoved(at));
    harness.step();
    for pressed in [true, false] {
        harness.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        harness.step();
    }
}
/// The middle of what is called so, or else of the first thing that has these words in it.
fn found(harness: &Harness<State>, words: &str) -> Option<Pos2> {
    let exact = harness.query_all_by_label(words).next();
    exact.or_else(|| harness.query_all_by_label_contains(words).next()).map(|node| node.rect().center())
}
/// In the whole window: the harness leaves an edge free.
fn draw(ui: &mut egui::Ui, app: &mut State) {
    let mut whole = ui.new_child(egui::UiBuilder::new().max_rect(ui.content_rect()));
    whole.set_clip_rect(ui.content_rect());
    if let Some(app) = app {
        app.show(&mut whole);
    }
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
            "Shift" => held |= Modifiers::SHIFT,
            _ => held |= Modifiers::ALT,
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
/// What the processor does for one picture: when nothing moves, and when everything does. Counted is the time that this thread had a
/// processor, because others may be busy too. The system adds it up in steps of milliseconds, so only a sum is right.
fn time(harness: &mut Harness<State>, count: usize) {
    let own = || -> Duration {
        let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap_or_default();
        Duration::from_nanos(text.split(' ').next().and_then(|own| own.parse().ok()).unwrap_or(0))
    };
    let mut clock = |what: &str, change: &dyn Fn(usize) -> Option<Event>| {
        let mut sum = [Duration::ZERO; 2];
        for index in 0..count {
            harness.input_mut().events.extend(change(index));
            let start = own();
            harness.step();
            let made = own();
            let shapes = harness.output().shapes.clone();
            let _ = harness.ctx.tessellate(shapes, harness.ctx.pixels_per_point());
            sum = [sum[0] + made.saturating_sub(start), sum[1] + own().saturating_sub(made)];
        }
        let [made, triangles] = sum.map(|sum| sum / count.max(1) as u32);
        println!("a picture takes {made:.1?} and {triangles:.1?} for its triangles {what}");
    };
    clock("standing still", &|_| None);
    clock("while zooming", &|index| Some(Event::Zoom(if index % 2 == 0 { 1.05 } else { 1.0 / 1.05 })));
    let shapes = harness.output().shapes.clone();
    let meshes = harness.ctx.tessellate(shapes, harness.ctx.pixels_per_point());
    let sizes = meshes.iter().filter_map(|mesh| {
        if let egui::epaint::Primitive::Mesh(mesh) = &mesh.primitive {
            Some((mesh.vertices.len(), mesh.indices.len() / 3))
        } else {
            None
        }
    });
    let (corners, triangles) = sizes.fold((0, 0), |sum, own| (sum.0 + own.0, sum.1 + own.1));
    println!("{} meshes of {corners} corners and {triangles} triangles", meshes.len());
}
/// Single pixels that are much lighter than all around them: faults of triangles that are thinner than a pixel.
fn bright(harness: &mut Harness<State>) -> Result<(), Box<dyn std::error::Error>> {
    let image = harness.render()?;
    let light = |x: u32, y: u32| image.get_pixel(x, y).0[..3].iter().map(|part| i32::from(*part)).sum::<i32>();
    let mut found = 0;
    for y in 1..image.height() - 1 {
        for x in 1..image.width() - 1 {
            let around = [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1), (x - 1, y - 1), (x + 1, y + 1)];
            if around.iter().all(|(a, b)| light(x, y) > light(*a, *b) + 250) {
                found += 1;
                if found < 8 {
                    println!("{x},{y}: {:?}, beside it {:?}", image.get_pixel(x, y).0, image.get_pixel(x - 1, y).0);
                }
            }
        }
    }
    println!("{found} single bright pixels");
    Ok(())
}
