//! What is in the middle of the window: the board, its schematic, or both side by side. What is chosen in one is chosen in the
//! other, and the keys for looking around are for the one that the mouse was over last.
use crate::app::App;
use crate::icons;
use crate::keys::{Action, deed_of};
use crate::live::{Board, Now};
use crate::schematic::Under;
use crate::stage::Scene;
use crate::theme;
use crate::widgets::{dim, link};
use eframe::egui;
use egui::{CentralPanel, Frame, Rect, Role, Sense, Stroke, Ui, Vec2, WidgetInfo, pos2, vec2};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Middle {
    #[default]
    Board,
    Schematic,
    Both,
}
impl Middle {
    const ALL: [(Self, &str); 3] = [(Self::Board, "board"), (Self::Schematic, "schematic"), (Self::Both, "both")];
    /// The word for it in `view.toml`.
    pub fn word(self) -> &'static str {
        Self::ALL.iter().find(|(own, _)| *own == self).map_or("board", |(_, word)| *word)
    }
    pub fn named(word: &str) -> Option<Self> {
        Self::ALL.iter().find(|(_, own)| *own == word).map(|(own, _)| *own)
    }
}

/// The narrowest that either of them gets.
const LEAST: f32 = 160.0;

impl App {
    /// What is seen: a project without a schematic has only its board.
    pub fn middle(&self) -> Middle {
        let has_schematic = self.board.as_ref().is_some_and(|board| board.schematic.is_some());
        if has_schematic { self.docks.middle } else { Middle::Board }
    }
    pub fn see(&mut self, middle: Middle) {
        if middle != Middle::Board && self.board.as_ref().is_none_or(|board| board.schematic.is_none()) {
            return self.say("This project has no schematic that can be drawn.");
        }
        self.writes = false;
        let was = std::mem::replace(&mut self.docks.middle, middle);
        self.on_sheets = middle == Middle::Schematic;
        // what is chosen is looked for in the view that has just been opened
        if was == Middle::Board {
            self.sheets.reveal.clone_from(&self.chosen);
        } else if was == Middle::Schematic {
            self.stage.reveal.clone_from(&self.chosen);
        }
    }
    /// Opens a sheet, and the schematic with it if it is not seen.
    pub fn open_sheet(&mut self, sheet: usize) {
        if self.docks.middle == Middle::Board {
            self.see(Middle::Schematic);
        }
        self.sheets.reveal = None;
        self.sheets.open(sheet);
    }
    /// The sheet that the open one is drawn on as a box.
    pub fn leave_sheet(&mut self, board: &Board) {
        let page = board.schematic.as_ref().and_then(|drawn| drawn.pages.get(self.sheets.now_open()));
        if let Some(parent) = page.and_then(|page| page.parent).filter(|_| self.middle() != Middle::Board) {
            self.sheets.open(parent);
        }
    }
    pub fn zoom(&mut self, factor: f32, board: &Board) {
        if self.on_sheets { self.sheets.zoom(factor, None, board) } else { self.stage.zoom(factor, None, board) }
    }
    pub fn go(&mut self, by: Vec2, board: &Board) {
        if self.on_sheets { self.sheets.go(by, board) } else { self.stage.go(by, board) }
    }
    pub fn fit(&mut self, board: &Board) {
        if self.on_sheets { self.sheets.fit() } else { self.stage.fit(board) }
    }
    /// Keeps the net under the mouse bright, in both, or no longer.
    pub fn toggle_highlight(&mut self, board: &Board) {
        let over = if self.on_sheets { self.net_on_sheet(board) } else { self.stage.net_here(board) };
        self.stage.toggle_highlight(over, self.chosen.as_ref());
    }
    fn net_on_sheet(&self, board: &Board) -> Option<String> {
        let page = board.schematic.as_ref()?.pages.get(self.sheets.now_open())?;
        let net = match page.at(self.sheets.pointer?, 1.0)? {
            Under::Pin(symbol, pin) => page.symbols[symbol].pins[pin].net,
            Under::Net(net) => Some(net),
            Under::Symbol(_) | Under::Box(_) => None,
        };
        Some(board.net_name(board.sheet_nets.get(net?).copied()??).to_owned())
    }

    /// Fills all the room that the docks leave.
    pub fn show_middle(&mut self, ui: &mut Ui, board: &Arc<Board>, now: &Now) {
        let middle = self.middle();
        CentralPanel::no_frame().show(ui, |ui| {
            if middle != Middle::Both {
                return self.view(ui, board, now, middle == Middle::Schematic);
            }
            // each keeps its share when a dock opens
            let area = ui.available_rect_before_wrap();
            let (first, last) = (area.left() + LEAST, area.right() - LEAST);
            let split = (area.right() - self.docks.sheet_share * area.width()).round().min(last).max(first.min(last));
            for (is_schematic, field) in [
                (false, Rect::from_min_max(area.min, pos2(split, area.bottom()))),
                (true, Rect::from_min_max(pos2(split, area.top()), area.max)),
            ] {
                let mut half = ui.new_child(egui::UiBuilder::new().id_salt(is_schematic).max_rect(field));
                half.set_clip_rect(field.intersect(ui.clip_rect()));
                self.view(&mut half, board, now, is_schematic);
            }
            self.border(ui, area, split);
        });
    }
    /// The edge between the two, which can be dragged.
    fn border(&mut self, ui: &Ui, area: Rect, split: f32) {
        let c = theme::of(ui);
        let handle = Rect::from_x_y_ranges(split - 4.0..=split + 4.0, area.y_range());
        let response = ui.interact(handle, ui.scope_id().with("border"), Sense::drag());
        let is_used = response.hovered() || response.dragged();
        if is_used {
            ui.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        }
        if let Some(at) = response.interact_pointer_pos().filter(|_| response.dragged()) {
            self.docks.sheet_share = ((area.right() - at.x) / area.width().max(1.0)).clamp(0.1, 0.9);
        }
        let colour = if is_used { c.accent } else { c.line };
        ui.painter().vline(split, area.y_range(), Stroke::new(if is_used { 2.0 } else { 1.0 }, colour));
    }
    fn view(&mut self, ui: &mut Ui, board: &Arc<Board>, now: &Now, is_schematic: bool) {
        let area = ui.max_rect();
        if ui.rect_contains_pointer(area) || self.middle() != Middle::Both {
            self.on_sheets = is_schematic;
        }
        let side = board.picture.side(self.stage.back);
        let dark = ui.visuals().dark_mode;
        let coat = self.settings.coat(dark, side.mask_colour.as_deref(), side.silk_colour.as_deref());
        let taste = self.settings.taste();
        let chosen = self.chosen.as_ref();
        let scene = Scene { board, now, link: &self.link, chosen, coat: &coat, taste, keys: &self.keys };
        let done = if is_schematic {
            self.sheets.show(ui, &scene, self.stage.highlight.as_deref(), &self.hands)
        } else {
            self.stage.show(ui, &scene, &mut self.hands)
        };
        for done in done {
            self.carry_out(done);
        }
        if is_schematic {
            self.crumbs(ui, board, area.min);
        }
    }
    /// Which sheet it is, and the way back to those that it is on.
    fn crumbs(&mut self, ui: &mut Ui, board: &Board, corner: egui::Pos2) {
        let Some(pages) = board.schematic.as_ref().map(|drawn| &drawn.pages) else { return };
        let open = self.sheets.now_open();
        let above = std::iter::successors(Some(open), |sheet| pages.get(*sheet)?.parent);
        let mut way: Vec<usize> = above.take(pages.len()).collect();
        way.reverse();
        if way.len() < 2 {
            return;
        }
        let c = theme::of(ui);
        let mut to = None;
        egui::Area::new(ui.scope_id().with("way"))
            .fixed_pos(pos2(corner.x + 10.0, corner.y + 10.0))
            .order(egui::Order::Middle)
            .show(ui, |ui| {
                Frame::NONE.fill(c.panel).corner_radius(4).inner_margin(egui::Margin::symmetric(9, 4)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        for (index, sheet) in way.iter().enumerate() {
                            let name = &pages[*sheet].name;
                            if *sheet == open {
                                ui.label(name);
                            } else if link(ui, name).clicked() {
                                to = Some(*sheet);
                            }
                            if index + 1 < way.len() {
                                let mark = dim(ui, "/");
                                ui.label(mark);
                            }
                        }
                    });
                });
            });
        if let Some(sheet) = to {
            self.sheets.open(sheet);
        }
    }
}

/// The words in the title bar that change between them.
pub fn tabs(app: &mut App, ui: &mut Ui) {
    let has_schematic = app.board.as_ref().is_some_and(|board| board.schematic.is_some());
    if !has_schematic && app.describe.is_none() || app.start.is_open {
        return;
    }
    ui.add_space(16.0);
    ui.spacing_mut().item_spacing.x = 2.0;
    let all = [
        (Middle::Board, "Board", Action::BoardView),
        (Middle::Schematic, "Schematic", Action::SchematicView),
        (Middle::Both, "Both", Action::BothViews),
    ];
    for (middle, text, action) in all.into_iter().take(if has_schematic { 3 } else { 1 }) {
        let response = tab(ui, text, app.middle() == middle && !app.writes, &format!("See {}", middle.word()));
        if response.clicked() {
            app.act(action, true);
        }
        let key = app.keys.words(action);
        response.on_hover_ui(|ui| icons::hint(ui, deed_of(action).about, &key));
    }
    // the entry of a part that is being written, like a file in an editor
    if let Some(title) = app.describe.as_ref().map(|open| open.title.clone()) {
        let response = tab(ui, &title, app.writes, &format!("See the entry {title}"));
        if response.clicked() {
            app.writes = true;
        }
        response.on_hover_ui(|ui| icons::hint(ui, "What the library knows about this part", ""));
        if icons::button(ui, icons::Icon::Close, "Close the entry; it is kept", "", false).clicked() {
            app.close_entry();
        }
    }
}

fn tab(ui: &mut Ui, text: &str, is_open: bool, says: &str) -> egui::Response {
    let c = theme::of(ui);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), theme::text(), if is_open { c.ink } else { c.dim });
    let (field, response) = ui.allocate_exact_size(vec2(galley.size().x + 18.0, theme::BUTTON.y), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, is_open, says));
    if is_open || response.hovered() {
        ui.painter().rect_filled(field, 4.0, if is_open { c.chosen } else { c.hover });
    }
    ui.painter().galley(field.center() - galley.size() / 2.0, galley, c.ink);
    icons::focus_ring(ui, &response);
    response
}
