//! The bar below: what is wrong and how the board is at the left, what is chosen and what it draws at the right.
use crate::app::App;
use crate::glance::{level, plain, state, volts, watts};
use crate::icons::{self, Icon};
use crate::keys::Action;
use crate::live::{Board, Now, Weight};
use crate::middle::Middle;
use crate::stage::Thing;
use crate::theme;
use crate::tools::Tool;
use crate::widgets::dim;
use eframe::egui;
use egui::{Align, Frame, Layout, Margin, Rect, RichText, Role, Sense, Stroke, Ui, WidgetInfo, pos2, vec2};
use serde_json::json;
use std::time::Duration;

/// Between two looks at what the supplies deliver.
const EVERY: Duration = Duration::from_secs(2);

/// Points in which all of the bar has room.
const NARROW: f32 = 560.0;

pub fn show(app: &mut App, ui: &mut Ui) {
    let c = theme::of(ui);
    let bar = ui.max_rect().expand2(vec2(8.0, 0.0));
    ui.painter().hline(bar.x_range(), bar.top() + 0.5, Stroke::new(1.0, c.line));
    let Some(board) = app.board.clone() else { return };
    let now = app.now.clone();
    ui.spacing_mut().item_spacing.x = 6.0;
    // on a phone there is only room for the buttons; the rest is said where it belongs as well
    let is_narrow = bar.width() < NARROW;
    ui.horizontal_centered(|ui| {
        let toggle = |app: &mut App, ui: &mut Ui, icon: Icon, action: Action, is_on: bool| {
            let key = app.keys.words(action);
            if icons::button(ui, icon, crate::keys::deed_of(action).name, &key, is_on).clicked() {
                app.act(action, true);
            }
        };
        toggle(app, ui, Icon::Left, Action::LeftDock, app.docks.left && !app.docks.layers);
        toggle(app, ui, Icon::Eye, Action::Layers, app.docks.left && app.docks.layers);
        toggle(app, ui, Icon::Bottom, Action::BottomDock, app.docks.tool.is_some());
        problems(app, ui, &now);
        if let Some((says, _)) = crate::link::work() {
            // it is being switched on again, and something about it takes long
            let text = dim(ui, says);
            ui.label(text);
        } else {
            let says = state(&board, &now);
            let colour = if matches!(says, "Running" | "Paused") { c.dim } else { c.warning };
            let label = ui.add(egui::Label::new(RichText::new(says).color(colour)).sense(Sense::click()));
            // where power is given
            if label.on_hover_text(now.trouble.as_deref().unwrap_or("How the board is")).clicked() && says == "No power" {
                app.open(Some(Tool::Power));
            }
        }
        if !is_narrow {
            place(app, ui, &board);
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            toggle(app, ui, Icon::Right, Action::RightDock, app.docks.right);
            toggle(app, ui, Icon::Whole, Action::Whole, false);
            if is_narrow {
                return;
            }
            // a schematic has no back, and nothing to measure
            if app.middle() != Middle::Schematic {
                toggle(app, ui, Icon::Ruler, Action::Ruler, app.stage.ruler.is_some());
                toggle(app, ui, Icon::Turn, Action::TurnOver, app.stage.back);
                let side = dim(ui, if app.stage.back { "Back" } else { "Front" });
                ui.label(side);
            }
            ui.add_space(8.0);
            supplied(app, ui, &now);
            chosen(app, ui, &board, &now);
        });
    });
}

/// Where the mouse is, in the coordinates of `KiCad`, and how far that is from a point that somebody has set.
fn place(app: &mut App, ui: &mut Ui, board: &Board) {
    let unit = app.settings.taste().unit;
    if app.stage.ruler.is_some() {
        ui.add_space(8.0);
        let text = dim(ui, "Ruler: click two points");
        ui.label(text);
        return;
    }
    let (at, [left, top]) =
        if app.on_sheets { (app.sheets.pointer, [0.0, 0.0]) } else { (app.stage.pointer, board.picture.origin) };
    let Some([x, y]) = at else { return };
    let own = |at: f32, from: f64| unit.number((f64::from(at) + from) as f32);
    let text = format!("{}, {} {}", own(x, left), own(y, top), unit.name());
    ui.add_space(8.0);
    let key = app.keys.words(Action::Units);
    // as wide as the longest, or everything beside it would tremble
    let label =
        egui::Label::new(RichText::new(format!("{text:<20}")).font(theme::mono()).color(theme::of(ui).dim)).sense(Sense::click());
    let response = ui.add(label);
    if response.clicked() {
        app.act(Action::Units, true);
    }
    response.on_hover_ui(|ui| icons::hint(ui, "Where the mouse is, as in KiCad", &key));
    if let Some(zero) = app.stage.zero.filter(|_| !app.on_sheets) {
        let text = crate::ruler::says(zero, [x, y], unit);
        ui.label(RichText::new(text).font(theme::mono())).on_hover_text("From the point that was set");
    }
}

/// How many errors and warnings there are. Opens their list.
fn problems(app: &mut App, ui: &mut Ui, now: &Now) {
    let c = theme::of(ui);
    let number = |weight: Weight| now.serious().filter(|problem| problem.weight == weight).count();
    let (errors, warnings) = (number(Weight::Error), number(Weight::Warning));
    let mut shown: Vec<(Icon, egui::Color32, String)> = Vec::new();
    if errors > 0 {
        shown.push((Icon::Error, c.error, errors.to_string()));
    }
    if warnings > 0 {
        shown.push((Icon::Warning, c.warning, warnings.to_string()));
    }
    if shown.is_empty() {
        shown.push((Icon::Good, c.dim, String::new()));
    }
    let galleys: Vec<_> =
        shown.iter().map(|(_, colour, text)| ui.painter().layout_no_wrap(text.clone(), theme::mono(), *colour)).collect();
    let wide: f32 =
        galleys.iter().map(|galley| 18.0 + if galley.size().x > 0.0 { galley.size().x + 5.0 } else { 0.0 } + 8.0).sum();
    let (field, response) = ui.allocate_exact_size(vec2(wide + 8.0, theme::BUTTON.y), Sense::click());
    let says = match (errors, warnings) {
        (0, 0) => "Nothing wrong so far".to_owned(),
        _ => format!("{} and {}", crate::glance::count(errors, "error"), crate::glance::count(warnings, "warning")),
    };
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &says));
    if response.hovered() || app.docks.tool == Some(Tool::Problems) {
        ui.painter().rect_filled(field, 4.0, c.hover);
    }
    let mut x = field.left() + 7.0;
    for ((icon, colour, _), galley) in shown.iter().zip(galleys) {
        icons::draw(ui.painter(), Rect::from_min_size(pos2(x, field.center().y - 9.0), vec2(18.0, 18.0)), *icon, *colour);
        x += 23.0;
        let size = galley.size();
        ui.painter().galley(pos2(x, field.center().y - size.y / 2.0), galley, *colour);
        x += if size.x > 0.0 { size.x + 8.0 } else { 3.0 };
    }
    icons::focus_ring(ui, &response);
    if response.clicked() {
        app.act(Action::Open(Tool::Problems), true);
    }
    let key = app.keys.words(Action::Open(Tool::Problems));
    response.on_hover_ui(|ui| icons::hint(ui, &says, &key));
}

fn chosen(app: &App, ui: &mut Ui, board: &Board, now: &Now) {
    let c = theme::of(ui);
    let net = match &app.chosen {
        Some(Thing::Net(name)) => board.net(name),
        Some(Thing::Part { name, pad: Some(pad) }) => {
            let pin = board.part(name).and_then(|part| part.pins.iter().find(|pin| pin.number == *pad));
            pin.and_then(|pin| board.net(pin.net.as_ref()?))
        }
        _ => None,
    };
    let Some(net) = net else { return };
    ui.add_space(8.0);
    let level = level(board, now, net);
    if !level.is_empty() {
        ui.label(RichText::new(level).color(c.dim));
    }
    ui.label(RichText::new(volts(now.volts(net))).font(theme::mono()));
    ui.label(RichText::new(plain(board.net_name(net))).color(c.accent));
}

/// What all supplies deliver together.
fn supplied(app: &mut App, ui: &mut Ui, now: &Now) {
    // no time passes on the board because somebody looks at it
    let reads =
        app.supplied.look(&app.link, if now.running { EVERY } else { EVERY * 5 }, "consumption", || json!({ "seconds": 0 }));
    let Some(supplies) = reads.and_then(|reads| reads["supplies"].as_array()) else { return };
    let sum: f64 = supplies.iter().filter_map(|supply| supply["watts"].as_f64()).sum();
    ui.label(RichText::new(watts(sum)).font(theme::mono())).on_hover_text("What the supplies deliver");
}

/// Something went wrong that somebody asked for. It says so over the board, at the bottom, and goes away by itself.
pub fn notice(app: &mut App, ui: &mut Ui) {
    let Some((message, _)) = app.notice.clone() else { return };
    let c = theme::of(ui);
    let window = ui.content_rect();
    let mut close = false;
    egui::Area::new(egui::Id::unique("notice"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::RIGHT_BOTTOM)
        .fixed_pos(pos2(window.right() - 12.0, window.bottom() - theme::STATUS_HEIGHT - 12.0))
        .show(ui, |ui| {
            Frame::NONE
                .fill(c.panel)
                .stroke(Stroke::new(1.0, c.line))
                .corner_radius(6)
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_max_width(420.0);
                    ui.horizontal_top(|ui| {
                        let (field, _) = ui.allocate_exact_size(vec2(18.0, 21.0), Sense::hover());
                        icons::draw(ui.painter(), field, Icon::Warning, c.warning);
                        ui.add(egui::Label::new(&message).wrap().selectable(true));
                        close = icons::button(ui, Icon::Close, "Close this message", "", false).clicked();
                    });
                });
        });
    if close {
        app.notice = None;
    }
}
