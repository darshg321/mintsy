//! The menu that holds everything in the usual order, and what a right click gives: what fits the thing under the pointer.
use crate::app::App;
use crate::glance::{hand_name, plain};
use crate::hands::Hands;
use crate::icons::{self, Icon};
use crate::keys::{Action, Keys, deed_of};
use crate::live::{Board, Grip, Now};
use crate::stage::{Done, Thing};
use crate::theme;
use crate::tools::Tool;
use crate::widgets::dim;
use eframe::egui;
use egui::containers::menu::SubMenuButton;
use egui::{Button, Popup, Ui, vec2};
use serde_json::json;

/// A line of a menu with its key. Returns whether it was clicked.
fn line(ui: &mut Ui, text: &str, key: &str) -> bool {
    let key = dim(ui, key);
    ui.add_sized(vec2(ui.available_width(), theme::ROW), Button::new(text).right_text(key)).clicked()
}
fn deed(ui: &mut Ui, keys: &Keys, action: Action, wanted: &mut Option<Action>) {
    if line(ui, deed_of(action).name, &keys.words(action)) {
        *wanted = Some(action);
    }
}
fn group(ui: &mut Ui, name: &str, add: impl FnOnce(&mut Ui)) {
    ui.set_min_width(180.0);
    SubMenuButton::new(name).ui(ui, |ui| {
        ui.set_min_width(290.0);
        add(ui);
    });
}

/// What can be done about the folder of a board: only looked at, it can get one, by whoever runs it.
pub fn folder(board: &Board) -> Option<Action> {
    if board.project.is_some() { Some(Action::ShowFiles) } else { (!board.is_elsewhere).then_some(Action::Keep) }
}

/// The button at the top left.
pub fn main(app: &mut App, ui: &mut Ui) {
    let button = icons::button(ui, Icon::Menu, "Menu", &app.keys.words(Action::Menu), false);
    let id = Popup::default_response_id(&button);
    if std::mem::take(&mut app.opens_menu) {
        Popup::open_id(ui, id);
    }
    let (board, now) = (app.board.clone(), app.now.clone());
    let has_board = board.is_some();
    let mut wanted = None;
    let mut to_load = None;
    Popup::menu(&button).gap(6.0).show(|ui| {
        let keys = &app.keys;
        let mut list = |ui: &mut Ui, actions: &[Action]| actions.iter().for_each(|action| deed(ui, keys, *action, &mut wanted));
        group(ui, "File", |ui| {
            list(ui, &[Action::Load]);
            for project in app.start.others(app.board.as_ref()).take(6) {
                if line(ui, &project.name, &crate::title::short_path(&project.folder)) {
                    to_load = Some(project.folder.clone());
                }
            }
            if let Some(board) = &board {
                ui.separator();
                list(ui, folder(board).as_slice());
            }
            ui.separator();
            list(ui, &[Action::Settings, Action::Keys]);
            ui.separator();
            if has_board {
                list(ui, &[Action::SwitchOff]);
            }
            list(ui, &[Action::Quit]);
        });
        if has_board {
            group(ui, "Edit", |ui| {
                list(ui, &[Action::Find, Action::Commands]);
                ui.separator();
                list(ui, &[Action::Copy, Action::Close]);
            });
        }
        group(ui, "View", |ui| {
            if has_board {
                list(ui, &[Action::Whole, Action::Closer, Action::Farther, Action::TurnOver]);
                ui.separator();
                if board.as_ref().is_some_and(|board| board.schematic.is_some()) {
                    list(ui, &[Action::BoardView, Action::SchematicView, Action::BothViews, Action::LeaveSheet]);
                    ui.separator();
                }
                list(ui, &[Action::LeftDock, Action::Layers, Action::RightDock, Action::BottomDock]);
                ui.separator();
                list(ui, &[Action::Highlight, Action::Units]);
                ui.separator();
            }
            list(ui, &[Action::Larger, Action::Smaller, Action::UsualSize, Action::Theme]);
        });
        let Some(board) = &board else {
            group(ui, "Help", |ui| list(ui, &[Action::Commands, Action::About]));
            return;
        };
        group(ui, "Board", |ui| {
            list(ui, &[Action::RunPause, Action::Step]);
            ui.separator();
            list(ui, &[Action::Usb, Action::Press, Action::Hold]);
            ui.separator();
            list(ui, &[Action::PowerCycle, Action::Restart]);
            if !board.picture.is_sketch {
                ui.separator();
                list(ui, &[Action::Copper, Action::Compare]);
            }
        });
        group(ui, "Tools", |ui| {
            for tool in Tool::ALL.into_iter().filter(|tool| tool.is_offered(board, &now)) {
                list(ui, &[Action::Open(tool)]);
            }
            ui.separator();
            list(ui, &[Action::Ruler, Action::Record, Action::NextProblem, Action::LastProblem]);
        });
        group(ui, "Help", |ui| list(ui, &[Action::Commands, Action::Keys, Action::About]));
    });
    if let Some(path) = to_load {
        app.start.is_open = true;
        app.load(&path);
    }
    if let Some(action) = wanted {
        app.act(action, true);
        app.act(action, false);
    }
}

/// What a right click on a part, a net or nothing gives.
pub fn thing(ui: &mut Ui, board: &Board, now: &Now, hands: &Hands, keys: &Keys, thing: Option<&Thing>) -> Option<Done> {
    ui.set_min_width(230.0);
    let mut done = None;
    match thing {
        Some(Thing::Part { name, pad }) => {
            let value = board.part(name).map_or_else(String::new, |part| part.value.clone());
            title(ui, name, &value);
            if line(ui, "Show it", "") {
                done = Some(Done::Chose(thing.cloned()));
            }
            hand(ui, board, now, hands, keys, name, &mut done);
            if crate::connect::fits(board, now, name) && line(ui, crate::connect::words(board, name), "") {
                done = Some(Done::Connect(name.clone()));
            }
            if board.lacks.contains(name) && line(ui, "Describe it for the library", "") {
                done = Some(Done::Describe(name.clone()));
            }
            if board.spec.processors.contains(name) && line(ui, "Give it another program", "") {
                done = Some(Done::Act(Action::Open(Tool::Programs)));
            }
            let is_soldered = board.part(name).is_some_and(|part| !part.external);
            if is_soldered {
                ui.separator();
                if let Some(pad) = pad
                    && line(ui, &format!("Cut pin {pad} loose"), "")
                {
                    done = Some(Done::Tell("fault", json!({ "fault": format!("cut {name}.{pad}") })));
                }
                if line(ui, "Take it off the board", "") {
                    done = Some(Done::Tell("fault", json!({ "fault": format!("remove {name}") })));
                }
            }
            ui.separator();
            if line(ui, "Copy its name", "") {
                done = Some(Done::Copy(name.clone()));
            }
        }
        Some(Thing::Net(name)) => {
            title(ui, plain(name), &board.net(name).map_or_else(String::new, |net| crate::glance::volts(now.volts(net))));
            if line(ui, "Show it", "") {
                done = Some(Done::Chose(thing.cloned()));
            }
            if line(ui, "Record it", &keys.words(Action::Record)) {
                done = Some(Done::Record(name.clone()));
            }
            if board.laid
                && board.net(name).is_some_and(|net| !crate::glance::is_supply(board, net))
                && line(ui, "Shape of its edges", "")
            {
                done = Some(Done::Edge(name.clone()));
            }
            if line(ui, "Join it with another net", "") {
                done = Some(Done::Join(name.clone()));
            }
            ui.separator();
            if line(ui, "Copy its name", "") {
                done = Some(Done::Copy(plain(name).to_owned()));
            }
        }
        None => {
            for action in [Action::Whole, Action::TurnOver, Action::RunPause, Action::Find, Action::Settings] {
                if line(ui, deed_of(action).name, &keys.words(action)) {
                    done = Some(Done::Act(action));
                }
            }
        }
    }
    done
}
fn title(ui: &mut Ui, name: &str, about: &str) {
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(egui::RichText::new(name).font(theme::strong()));
        let about = dim(ui, crate::glance::short_name(about, 26));
        ui.label(about);
    });
}
/// Takes something off the board that somebody has plugged in, for good.
pub fn remove(plug: &str) -> Done {
    Done::Tell("unplug", json!({ "part": plug, "remove": true }))
}
/// The picture of a display a quarter further, clockwise. It is kept with the project.
pub fn turn_picture(now: &Now, name: &str) -> Done {
    let turned = now.state(name)["turned"].as_u64().unwrap_or(0);
    Done::Tell("set", json!({ "part": name, "key": "turned", "value": (turned + 90) % 360 }))
}
/// What a hand can do to a part.
fn hand(ui: &mut Ui, board: &Board, now: &Now, hands: &Hands, keys: &Keys, name: &str, done: &mut Option<Done>) {
    match board.control(name).map(|control| &control.is) {
        Some(Grip::Button) => {
            let held = hands.is_held(now, name);
            if line(ui, if held { "Let it go" } else { "Hold it down" }, &keys.words(Action::Hold)) {
                *done = Some(Done::Hold(name.to_owned()));
            }
            if !held && line(ui, &format!("Press {}", hand_name(board, name)), "") {
                *done = Some(Done::Tell("press", json!({ "part": name })));
            }
        }
        Some(Grip::Switch(positions)) => {
            let at = hands.place_of(now, name, positions);
            for (index, position) in positions.iter().enumerate().filter(|(index, _)| *index != at) {
                let word = position.as_str().map_or_else(|| format!("position {position}"), str::to_owned);
                if positions.len() < 9 && line(ui, &format!("Switch to {word}"), "") {
                    *done = Some(Done::Switch(name.to_owned(), positions[index].clone()));
                }
            }
        }
        _ => {}
    }
    if now.screens.contains_key(name) && line(ui, "Turn its picture", "") {
        *done = Some(turn_picture(now, name));
    }
    for plug in board.plugs.iter().filter(|plug| plug.name == name || plug.at.iter().any(|at| at == name)) {
        let is_in = now.is_in(&plug.name);
        let what = crate::glance::plug_name(plug).0;
        if line(ui, &format!("{} {what}", if is_in { "Pull out" } else { "Plug in" }), "") {
            *done = Some(Done::Plug(plug.name.clone(), !is_in));
        }
        if plug.is_removable && line(ui, &format!("Remove {what}"), "") {
            *done = Some(remove(&plug.name));
        }
    }
}
