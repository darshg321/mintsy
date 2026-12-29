//! The bar above: the board, its time, its USB plug, and the window itself, which has no frame of the system.
use crate::app::App;
use crate::glance::{clock, main_plug_name, sentence};
use crate::icons::{self, Icon};
use crate::keys::Action;
use crate::live::{Board, Plug};
use crate::theme;
use crate::widgets::dim;
use eframe::egui;
use egui::viewport::{ResizeDirection, ViewportCommand};
use egui::{Align, Button, CursorIcon, Layout, Rect, RichText, Role, Sense, Ui, WidgetInfo, pos2, vec2};

pub fn show(app: &mut App, ui: &mut Ui) {
    let c = theme::of(ui);
    let bar = ui.max_rect().expand2(vec2(8.0, 0.0));
    ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, egui::Stroke::new(1.0, c.line));
    let hold = ui.interact(bar, ui.scope_id().with("move"), Sense::click_and_drag());
    if !host::IN_BROWSER && hold.drag_started_by(egui::PointerButton::Primary) {
        ui.send_viewport_cmd(ViewportCommand::StartDrag);
    }
    if !host::IN_BROWSER && hold.double_clicked() {
        larger(ui);
    }
    let end = bar.right() - at_the_right(app, ui);
    ui.horizontal_centered(|ui| {
        crate::menus::main(app, ui);
        name(app, ui, end);
        if app.board.is_some() {
            time(app, ui, end);
            if ui.cursor().left() + TABS <= end {
                crate::middle::tabs(app, ui);
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            // a page has those of its browser
            if !host::IN_BROWSER {
                window(ui, app.board.as_ref().is_some_and(|board| board.is_elsewhere));
                ui.add_space(APART);
            }
            if app.board.is_some() {
                plugs(app, ui);
                computer(app, ui);
                let key = app.keys.words(Action::Commands);
                if icons::button(ui, Icon::Search, "Find anything", &key, false).clicked() {
                    app.act(Action::Commands, true);
                }
            }
        });
    });
}
fn window(ui: &mut Ui, is_elsewhere: bool) {
    let close = if is_elsewhere { "Close the window. The board goes on" } else { "Close the window and switch the board off" };
    if icons::button(ui, Icon::Close, close, "", false).clicked() {
        ui.send_viewport_cmd(ViewportCommand::Close);
    }
    if icons::button(ui, Icon::Larger, "Fill the screen", "", false).clicked() {
        larger(ui);
    }
    if icons::button(ui, Icon::Smaller, "Put the window away", "", false).clicked() {
        ui.send_viewport_cmd(ViewportCommand::Minimized(true));
    }
}

/// Points that the words for board and schematic take, and what stands before them at most.
const TABS: f32 = 226.0;
const TIME: f32 = 150.0;
/// So much of a name is worth more than the parts of a second.
const NAME: f32 = 140.0;
/// Between the window's own buttons and those of the board.
const APART: f32 = 10.0;
/// What a plug takes besides its name.
const PLUG: f32 = 40.0;
/// What the buttons and plugs at the right take. In a narrow window everything at the left ends before that.
fn at_the_right(app: &App, ui: &Ui) -> f32 {
    let gap = ui.spacing().item_spacing.x;
    // the bar goes a little further than what is in it
    let edge = 8.0 + if host::IN_BROWSER { 0.0 } else { 3.0 * (theme::BUTTON.x + gap) + APART };
    let Some(board) = &app.board else { return edge };
    let plugs = board.main_plugs();
    let words = plugs.iter().map(|plug| width(ui, &main_plug_name(plug, plugs.len() > 1), theme::text()) + PLUG + gap);
    // whether the board is in this computer, and the search
    edge + words.sum::<f32>() + 2.0 * (theme::BUTTON.x + gap)
}
fn larger(ui: &Ui) {
    let is_large = ui.input(|input| input.viewport().maximized.unwrap_or(false));
    ui.send_viewport_cmd(ViewportCommand::Maximized(!is_large));
}

/// How wide a text is in this font.
fn width(ui: &Ui, text: &str, font: egui::FontId) -> f32 {
    ui.painter().layout_no_wrap(text.to_owned(), font, egui::Color32::WHITE).size().x
}
/// Of a name as much as there is room for, at least its first letters.
fn shortened(ui: &Ui, name: &str, room: f32) -> String {
    if width(ui, name, theme::strong()) <= room {
        return name.to_owned();
    }
    let letters: Vec<char> = name.chars().collect();
    let start = |count: usize| letters[..count].iter().collect::<String>().trim_end().to_owned() + "…";
    (3..letters.len())
        .rev()
        .map(start)
        .find(|text| width(ui, text, theme::strong()) <= room)
        .unwrap_or_else(|| start(letters.len().min(2)))
}

/// The board's name opens the last boards, and what is done to this one as a whole.
fn name(app: &mut App, ui: &mut Ui, end: f32) {
    let name = app.board.as_ref().map_or_else(|| "boardsim".to_owned(), |board| board.name.clone());
    // what comes behind it is worth more than its last letters, but not more than all of them
    let gap = ui.spacing().item_spacing.x;
    let room = |running: bool| {
        let time = theme::BUTTON.x + 2.0 * gap + width(ui, &clock(app.now.ns, running), theme::mono());
        end - ui.cursor().left() - 2.0 * ui.spacing().button_padding.x - if app.board.is_some() { time } else { 0.0 }
    };
    let room = Some(room(app.now.running)).filter(|room| *room >= NAME).unwrap_or_else(|| room(true));
    let button = ui.add(Button::new(RichText::new(shortened(ui, &name, room)).font(theme::strong())));
    button.widget_info(|| WidgetInfo::labeled(Role::Button, true, format!("{name}: other boards, switch off")));
    icons::focus_ring(ui, &button);
    let has_room = ui.cursor().left() + 80.0 + TIME + TABS <= end;
    if has_room && app.board.as_ref().is_some_and(|board| board.is_elsewhere) {
        let text = dim(ui, "shared");
        ui.label(text).on_hover_text(crate::start::ELSEWHERE);
    } else if has_room && app.board.as_ref().is_some_and(|board| board.project.is_none()) {
        let text = dim(ui, "not saved");
        ui.label(text)
            .on_hover_text("This board is only looked at. Its menu can make it a project, which keeps everything about it.");
    } else if has_room && let Some(why) = &app.now.unsaved {
        ui.label(RichText::new("cannot be saved").color(theme::of(ui).warning)).on_hover_text(crate::glance::sentence(why));
    }
    let mut wanted = None;
    let mut to_load = None;
    egui::Popup::menu(&button).gap(4.0).show(|ui| {
        ui.set_min_width(260.0);
        if app.board.is_some() {
            let folder = app.board.as_ref().and_then(|board| crate::menus::folder(board));
            for action in [Action::Restart, Action::PowerCycle, Action::SwitchOff].into_iter().chain(folder) {
                if entry(app, ui, action) {
                    wanted = Some(action);
                }
            }
            ui.separator();
        }
        if entry(app, ui, Action::Load) {
            wanted = Some(Action::Load);
        }
        for project in app.start.others(app.board.as_ref()).take(8) {
            let text = Button::new(project.name.as_str()).right_text(dim(ui, short_path(&project.folder)));
            if ui.add_sized(vec2(ui.available_width(), theme::ROW), text).clicked() {
                to_load = Some(project.folder.clone());
            }
        }
    });
    if let Some(path) = to_load {
        app.start.is_open = true;
        app.load(&path);
    }
    if let Some(action) = wanted {
        app.act(action, true);
    }
}
/// "~/coding/icey"
pub fn short_path(path: &str) -> String {
    // a page has files from the visitor in one place, which he has not chosen
    let own = crate::shelf::DROPPED.iter().find_map(|folder| path.strip_prefix(folder)).filter(|_| host::IN_BROWSER);
    if let Some(name) = own {
        return name.to_owned();
    }
    let home = host::home_dir().map_or_default(|home| home.to_string_lossy().into_owned());
    match path.strip_prefix(&home) {
        Some(rest) if !home.is_empty() => format!("~{rest}"),
        _ => path.to_owned(),
    }
}
fn entry(app: &App, ui: &mut Ui, action: Action) -> bool {
    let key = dim(ui, app.keys.words(action));
    ui.add_sized(vec2(ui.available_width(), theme::ROW), Button::new(crate::keys::deed_of(action).name).right_text(key)).clicked()
}

/// Run or pause, what has passed on the board, and how fast.
fn time(app: &mut App, ui: &mut Ui, end: f32) {
    let c = theme::of(ui);
    let now = app.now.clone();
    let (icon, says) = if now.running { (Icon::Pause, "Pause") } else { (Icon::Run, "Run") };
    let key = app.keys.words(Action::RunPause);
    if icons::button(ui, icon, says, &key, !now.running).clicked() {
        app.act(Action::RunPause, true);
    }
    // in a narrow window without the parts of a second, or not at all
    let room = end - ui.cursor().left();
    let texts = [clock(now.ns, now.running), clock(now.ns, true)];
    if let Some(text) = texts.into_iter().find(|text| width(ui, text, theme::mono()) <= room) {
        ui.label(RichText::new(text).font(theme::mono())).on_hover_text("What has passed on the board");
    }
    if now.running && now.ratio > 0.0 && ui.cursor().left() + 60.0 + TABS <= end {
        let wanted = now.speed.unwrap_or(f64::INFINITY);
        let is_slow = now.ratio < 0.9 * wanted && now.speed.is_some();
        let text = if (now.ratio - 1.0).abs() < 0.03 { "1×".to_owned() } else { format!("{:.2}×", now.ratio) };
        let says =
            if is_slow { "Slower than the real board: this computer cannot keep up" } else { "Simulated time for each second" };
        ui.label(RichText::new(text).font(theme::mono()).color(if is_slow { c.warning } else { c.dim })).on_hover_text(says);
    }
}

/// The plug that is always in sight: a click puts the cable in or pulls it out.
fn plugs(app: &mut App, ui: &mut Ui) {
    let Some(board) = app.board.clone() else { return };
    let plugs = board.main_plugs();
    for plug in plugs.iter().rev() {
        let is_in = app.now.is_in(&plug.name);
        let text = main_plug_name(plug, plugs.len() > 1);
        let c = theme::of(ui);
        let galley = ui.painter().layout_no_wrap(text.clone(), theme::text(), if is_in { c.ink } else { c.dim });
        let (field, response) = ui.allocate_exact_size(vec2(galley.size().x + PLUG, theme::BUTTON.y), Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(Role::Button, true, is_in, format!("{text} {}", if is_in { "in" } else { "out" }))
        });
        if response.hovered() {
            ui.painter().rect_filled(field, 4.0, c.hover);
        }
        let icon =
            Rect::from_min_size(pos2(field.left() + 7.0, field.center().y - theme::ICON / 2.0), egui::Vec2::splat(theme::ICON));
        icons::draw(ui.painter(), icon, if is_in { Icon::Plug } else { Icon::Unplugged }, if is_in { c.accent } else { c.dim });
        ui.painter().galley(pos2(icon.right() + 6.0, field.center().y - galley.size().y / 2.0), galley, c.ink);
        icons::focus_ring(ui, &response);
        if response.clicked() {
            app.hands.plug(&app.link, &plug.name, !is_in);
        }
        let key = if plugs.len() == 1 { app.keys.words(Action::Usb) } else { String::new() };
        response.on_hover_ui(|ui| icons::hint(ui, if is_in { "Pull it out" } else { "Plug it in" }, &key));
    }
}

/// Whether the USB devices of the board are in this computer, and one click to change that. Those that would act here by themselves,
/// like a keyboard, wait for the click.
fn computer(app: &mut App, ui: &mut Ui) {
    let has_usb = |board: &Board| {
        let is_usb =
            |plug: &&Plug| app.now.is_in(&plug.name) && board.part(&plug.name).is_some_and(|part| part.model == "UsbHost");
        board.main_plugs().iter().any(is_usb)
    };
    if host::IN_BROWSER || !app.board.as_deref().is_some_and(has_usb) {
        return;
    }
    let is_in = app.now.in_computer;
    let says = match &app.now.kept_out {
        // some of them can be in while another one waits
        Some(why) => format!("{}. A click plugs it in", sentence(why).trim_end_matches('.')),
        None if is_in => "In this computer: every program finds it like a real board. A click takes it out".to_owned(),
        None => "Not in this computer. A click plugs it in, and every program finds it like a real board".to_owned(),
    };
    if icons::button(ui, Icon::Computer, &says, "", is_in).clicked() {
        let takes_out = is_in && app.now.kept_out.is_none();
        app.tell(if takes_out { "usb disconnect" } else { "usb connect" }, serde_json::json!({}));
    }
}

/// The window has no frame of the system, so its edges are here.
pub fn borders(ui: &Ui) {
    const WIDE: f32 = 5.0;
    if host::IN_BROWSER {
        return;
    }
    let window = ui.content_rect();
    let is_large = ui.input(|input| input.viewport().maximized.unwrap_or(false) || input.viewport().fullscreen.unwrap_or(false));
    let Some(at) = ui.input(|input| input.pointer.hover_pos()).filter(|at| !is_large && window.contains(*at)) else { return };
    let near = |a: f32, b: f32| (a - b).abs() < WIDE;
    let (left, right) = (near(at.x, window.left()), near(at.x, window.right()));
    let (top, bottom) = (near(at.y, window.top()), near(at.y, window.bottom()));
    let (way, cursor) = match (left, right, top, bottom) {
        (true, _, true, _) => (ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest),
        (true, _, _, true) => (ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest),
        (_, true, true, _) => (ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast),
        (_, true, _, true) => (ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast),
        (true, ..) => (ResizeDirection::West, CursorIcon::ResizeWest),
        (_, true, ..) => (ResizeDirection::East, CursorIcon::ResizeEast),
        (_, _, true, _) => (ResizeDirection::North, CursorIcon::ResizeNorth),
        (.., true) => (ResizeDirection::South, CursorIcon::ResizeSouth),
        _ => return,
    };
    ui.set_cursor_icon(cursor);
    if ui.input(|input| input.pointer.primary_pressed()) {
        ui.send_viewport_cmd(ViewportCommand::BeginResize(way));
    }
}
