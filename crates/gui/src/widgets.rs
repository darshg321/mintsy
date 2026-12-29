//! Small things that every dock is made of.
use crate::glance::{capital, plain};
use crate::icons::{self, Icon};
use crate::live::Board;
use crate::stage::Thing;
use crate::theme;
use eframe::egui;
use egui::{Align, Color32, FontId, Layout, Rect, Response, RichText, Role, Sense, Stroke, Ui, WidgetInfo, vec2};

/// A word that leads somewhere.
pub fn link(ui: &mut Ui, text: &str) -> Response {
    link_in(ui, text, theme::text())
}
pub fn link_in(ui: &mut Ui, text: &str, font: FontId) -> Response {
    let c = theme::of(ui);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, c.accent);
    let room = ui.available_width();
    let galley = if galley.size().x > room && room > 20.0 {
        ui.fonts_mut(|fonts| fonts.layout_job(cut(text, &galley, room, c.accent)))
    } else {
        galley
    };
    let (field, response) = ui.allocate_exact_size(galley.size(), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Link, true, text));
    if response.hovered() {
        ui.set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().hline(field.x_range(), field.bottom() - 1.0, Stroke::new(1.0, c.accent));
    }
    let is_cut = galley.elided;
    ui.painter().galley(field.min, galley, c.accent);
    icons::focus_ring(ui, &response);
    if is_cut { response.on_hover_text(text) } else { response }
}
/// One line that ends in dots where the room does.
fn cut(text: &str, galley: &egui::Galley, room: f32, colour: Color32) -> egui::text::LayoutJob {
    let font = galley.job.sections.first().map_or_else(theme::text, |section| section.format.font_id.clone());
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, colour);
    job.wrap = egui::text::TextWrapping::truncate_at_width(room);
    job
}
/// Text that takes what room there is and no more.
pub fn cut_label(ui: &mut Ui, text: RichText) -> Response {
    ui.add(egui::Label::new(text).truncate())
}
pub fn dim(ui: &Ui, text: impl Into<String>) -> RichText {
    RichText::new(text).color(theme::of(ui).dim)
}
pub fn mono(text: impl Into<String>) -> RichText {
    RichText::new(text).font(theme::mono())
}

/// What a field is called, before it.
pub fn caption(ui: &mut Ui, wide: f32, text: RichText) -> Response {
    ui.allocate_ui_with_layout(vec2(wide, theme::ROW), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_width(wide);
        ui.label(text)
    })
    .inner
}

/// A name at the left and a value at the right.
pub fn line(ui: &mut Ui, name: &str, value: &str) {
    ui.horizontal(|ui| {
        let name = dim(ui, capital(name));
        ui.label(name);
        let is_number = value.contains(|c: char| c.is_ascii_digit());
        let text = if is_number { mono(value) } else { RichText::new(value) };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| cut_label(ui, text).on_hover_text(value));
    });
}
/// A line of one pixel from edge to edge.
pub fn rule(ui: &mut Ui) {
    let (field, _) = ui.allocate_exact_size(vec2(ui.available_width(), 9.0), Sense::hover());
    ui.painter().hline(field.x_range(), field.center().y, Stroke::new(1.0, theme::of(ui).line));
}

/// A line in a list, which can be chosen as a whole. `add` draws into it.
pub fn row(ui: &mut Ui, says: &str, is_chosen: bool, add: impl FnOnce(&mut Ui)) -> Response {
    let c = theme::of(ui);
    let (field, response) = ui.allocate_exact_size(vec2(ui.available_width(), theme::ROW), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, is_chosen, says));
    if is_chosen || response.hovered() {
        ui.painter().rect_filled(field, 4.0, if is_chosen { c.chosen } else { c.hover });
    }
    let mut inner =
        ui.new_child(egui::UiBuilder::new().max_rect(field.shrink2(vec2(6.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
    inner.spacing_mut().item_spacing.x = 8.0;
    add(&mut inner);
    icons::focus_ring(ui, &response);
    response
}

/// The sign before a text that says how bad it is, as high as the first line of that.
pub fn sign(ui: &mut Ui, icon: Icon, colour: Color32) {
    let (field, _) = ui.allocate_exact_size(vec2(18.0, 21.0), Sense::hover());
    icons::draw(ui.painter(), Rect::from_center_size(field.center(), vec2(17.0, 17.0)), icon, colour);
}
/// Something with a sign that can take several lines. The one that is meant has a brighter ground.
pub fn entry(ui: &mut Ui, (icon, colour): (Icon, Color32), is_here: bool, add: impl FnOnce(&mut Ui)) {
    let start = ui.cursor().min;
    let back = ui.painter().add(egui::Shape::Noop);
    ui.horizontal_top(|ui| {
        sign(ui, icon, colour);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            add(ui);
        });
    });
    if is_here {
        let field = Rect::from_min_max(start, egui::pos2(ui.max_rect().right(), ui.cursor().top())).expand2(vec2(4.0, 1.0));
        ui.painter().set(back, egui::Shape::rect_filled(field, 4.0, theme::of(ui).hover));
    }
}
/// A line of a menu with its key or what else there is to say. Returns whether it was clicked.
pub fn menu_line(ui: &mut Ui, text: &str, key: &str) -> bool {
    let key = dim(ui, key);
    ui.add_sized(vec2(ui.available_width(), theme::ROW), egui::Button::new(text).right_text(key)).clicked()
}

/// A link to a part or net. Returns where it leads if it was clicked.
pub fn part_link(ui: &mut Ui, name: &str) -> Option<Thing> {
    link(ui, name).clicked().then(|| Thing::part(name))
}
pub fn net_link(ui: &mut Ui, board: &Board, net: Option<&str>) -> Option<Thing> {
    if let Some(net) = net.filter(|net| board.net(net).is_some()) {
        link(ui, plain(net)).clicked().then(|| Thing::Net(net.to_owned()))
    } else {
        let text = dim(ui, "not connected");
        ui.label(text);
        None
    }
}

/// Whether the mouse was pressed beside a window that lies over the others.
pub fn is_pressed_beside(ui: &Ui, window: Rect) -> bool {
    ui.input(|input| input.pointer.any_pressed() && input.pointer.interact_pos().is_some_and(|at| !window.contains(at)))
}
/// Keeps the mouse off the board while a window is open over it: no hints from below, and a click beside the window only closes that.
pub fn cover(ui: &Ui) {
    let room = ui.content_rect();
    let below = Rect::from_min_max(egui::pos2(room.left(), room.top() + theme::TITLE_HEIGHT), room.max);
    let area = egui::Area::new(egui::Id::unique("cover")).order(egui::Order::Middle).fixed_pos(below.min);
    area.show(ui, |ui| _ = ui.allocate_response(below.size(), egui::Sense::click_and_drag()));
}
