//! The settings as a window with a search field. Everything acts at once and goes back to usual with a click. The table of them
//! is in `control::config`, so that `boardsim config` and agents have the same.
use crate::app::App;
use crate::icons::{self, Icon};
use crate::keys::{Action, DEEDS, Keys, Press};
use crate::link::Asked;
use crate::ruler::Unit;
use crate::shelf::{Shelf, expand};
use crate::theme::{self, Coat};
use crate::themes::{self, Theme};
use crate::view::Ways;
use crate::widgets::{cover, cut_label, dim, link, mono, row};
use control::config::{Config, Entry, GROUPS, Kind, TABLE};
use eframe::egui;
use egui::{
    Align, Button, ComboBox, DragValue, Event, Frame, Key, Layout, Margin, RichText, ScrollArea, Slider, Stroke, TextEdit,
    ThemePreference, Ui, pos2, vec2,
};
use serde_json::{Value, json};

const SIZE: egui::Vec2 = vec2(900.0, 620.0);
const GROUPS_WIDE: f32 = 210.0;
/// Of the controls at the right, and of the word that sets one back.
const CONTROL: f32 = 250.0;
const RESET: f32 = 46.0;

/// What is written into parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Labels {
    None,
    #[default]
    Names,
    Values,
}
/// What the settings say about the picture of the board.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Taste {
    pub labels: Labels,
    pub products: bool,
    pub ways: Ways,
    pub unit: Unit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Group(usize),
    Keys,
}

#[derive(Debug)]
pub struct Settings {
    pub config: Config,
    pub themes: Vec<Theme>,
    pub page: Option<Page>,
    search: String,
    is_new: bool,
    /// The action that gets the next key.
    waiting: Option<Action>,
    /// The dialog for the folder of a setting.
    dialog: Option<(&'static str, Asked)>,
}

impl Settings {
    pub fn new(shelf: &Shelf) -> Self {
        let config = shelf.settings_file().map_or_else(Config::none, Config::at);
        Self {
            config,
            themes: themes::all(Vec::new()).0,
            page: None,
            search: String::new(),
            is_new: false,
            waiting: None,
            dialog: None,
        }
    }
    pub fn open(&mut self, page: Page) {
        (self.page, self.is_new) = (Some(page), true);
        self.search.clear();
        self.waiting = None;
    }

    /// The next key is for an action and means nothing else.
    pub const fn waits_for_a_key(&self) -> bool {
        self.waiting.is_some()
    }
    /// Reads everything again. Returns what cannot be used.
    fn read(&mut self, shelf: &Shelf) -> Option<String> {
        self.config.refresh();
        let (themes, mut trouble) = themes::all(shelf.theme_files());
        self.themes = themes;
        trouble.extend(self.config.trouble.clone());
        (!trouble.is_empty()).then(|| trouble.join("; "))
    }
    fn theme(&self, dark: bool) -> Option<&Theme> {
        themes::choose(&self.themes, &self.config.text(if dark { "appearance.dark" } else { "appearance.light" }), dark)
    }
    /// The colours of a side of the board, with what its file says about them.
    pub fn coat(&self, dark: bool, mask: Option<&str>, silk: Option<&str>) -> Coat {
        let usual = self.theme(dark).map_or_else(Coat::default, |theme| theme.board);
        if self.config.is("appearance.board", "theme") { usual } else { theme::coat(mask, silk, &usual) }
    }
    pub fn taste(&self) -> Taste {
        let labels = match self.config.text("appearance.labels").as_str() {
            "none" => Labels::None,
            "values" => Labels::Values,
            _ => Labels::Names,
        };
        let ways =
            Ways { wheel_zooms: self.config.is("mouse.wheel", "zoom"), speed: self.config.number("mouse.zoom_speed") as f32 };
        let unit = if self.config.is("appearance.units", "mil") { Unit::Mil } else { Unit::Mm };
        Taste { unit, labels, products: self.config.flag("appearance.products"), ways }
    }
    /// The next size up or down from the one there is.
    pub fn size_after(&self, up: bool) -> f64 {
        let now = self.config.number("appearance.size");
        let steps = theme::SIZES.map(f64::from).map(|size| (size * 100.0).round() / 100.0);
        let next = if up {
            steps.into_iter().find(|size| *size > now + 0.01)
        } else {
            steps.into_iter().rev().find(|size| *size < now - 0.01)
        };
        next.unwrap_or(now)
    }
}

impl App {
    /// Reads settings and themes and puts them on.
    pub fn wear_settings(&mut self) {
        let ctx = &self.ctx.clone();
        if let Some(trouble) = self.settings.read(&self.shelf) {
            self.say(trouble);
        }
        for dark in [true, false] {
            if let Some(theme) = self.settings.theme(dark) {
                theme::wear(ctx, dark, theme.colours);
            }
        }
        let config = &self.settings.config;
        ctx.set_theme(match config.text("appearance.theme").as_str() {
            "dark" => ThemePreference::Dark,
            "light" => ThemePreference::Light,
            _ => ThemePreference::System,
        });
        ctx.set_zoom_factor(config.number("appearance.size") as f32);
        self.keys = Keys::new(&config.keys());
        self.link.suppose();
    }
    /// Changes one, or makes it as usual again, and lets it act.
    pub fn set(&mut self, key: &str, value: Option<&Value>) {
        if let Err(error) = self.settings.config.set(key, value) {
            self.say(error);
        }
        self.wear_settings();
        self.ctx.request_repaint();
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    if let Some((key, answer)) = app.settings.dialog.as_ref().and_then(|(key, asked)| Some((*key, asked.take()?))) {
        app.settings.dialog = None;
        if let Ok(Value::String(folder)) = answer {
            app.set(key, Some(&json!(folder)));
        }
    }
    let Some(page) = app.settings.page else { return };
    cover(ui);
    let c = theme::of(ui);
    let window = ui.content_rect();
    let size = SIZE.min(window.size() - vec2(40.0, theme::TITLE_HEIGHT + theme::STATUS_HEIGHT + 24.0));
    let area = egui::Area::new(egui::Id::unique("settings"))
        .order(egui::Order::Foreground)
        .fixed_pos(pos2(window.center().x - size.x / 2.0, (window.center().y - size.y / 2.0).max(theme::TITLE_HEIGHT + 8.0)));
    let mut stays = true;
    let shown = area.show(ui, |ui| {
        Frame::popup(ui.style()).fill(c.panel).inner_margin(Margin::ZERO).show(ui, |ui| {
            ui.set_min_size(size);
            ui.set_max_size(size);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.allocate_ui_with_layout(vec2(GROUPS_WIDE, size.y), Layout::top_down(Align::Min), |ui| {
                    Frame::NONE.inner_margin(Margin::same(10)).show(ui, |ui| {
                        ui.set_min_height(size.y - 20.0);
                        groups(app, ui, page);
                    });
                });
                let x = ui.cursor().left();
                ui.painter().vline(x, ui.max_rect().y_range(), Stroke::new(1.0, c.line));
                ui.allocate_ui_with_layout(vec2(size.x - GROUPS_WIDE, size.y), Layout::top_down(Align::Min), |ui| {
                    Frame::NONE.inner_margin(Margin { left: 20, right: 14, top: 10, bottom: 10 }).show(ui, |ui| {
                        ui.set_min_width(size.x - GROUPS_WIDE - 34.0);
                        stays = content(app, ui, page);
                    });
                });
            });
        });
    });
    let elsewhere = ui.input(|input| {
        input.pointer.any_pressed() && input.pointer.interact_pos().is_some_and(|at| !shown.response.rect.contains(at))
    });
    if !stays || elsewhere && !egui::Popup::is_any_open(ui) {
        app.settings.page = None;
    }
}

fn groups(app: &mut App, ui: &mut Ui, page: Page) {
    let field = ui.add(TextEdit::singleline(&mut app.settings.search).hint_text("Search").desired_width(f32::INFINITY));
    field.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Search the settings"));
    if std::mem::take(&mut app.settings.is_new) {
        field.request_focus();
    }
    ui.add_space(4.0);
    ui.spacing_mut().item_spacing.y = 1.0;
    let pages = GROUPS.iter().enumerate().map(|(index, name)| (Page::Group(index), *name)).chain([(Page::Keys, "All keys")]);
    for (other, name) in pages {
        let is_here = other == page && app.settings.search.is_empty();
        if row(ui, name, is_here, |ui| _ = ui.label(name)).clicked() {
            app.settings.open(other);
        }
    }
    ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
        if !host::IN_BROWSER
            && app.settings.config.file().is_some()
            && link(ui, "Show the file").on_hover_text("settings.toml, and the folder themes beside it").clicked()
        {
            let file = app.settings.config.file().map(std::path::Path::to_path_buf);
            if let Some(file) = file {
                app.link.show_in_files(&file);
            }
        }
    });
}

/// Returns whether the window stays.
fn content(app: &mut App, ui: &mut Ui, page: Page) -> bool {
    let wanted = app.settings.search.trim().to_lowercase();
    let title = match page {
        _ if !wanted.is_empty() => "Found",
        Page::Group(index) => GROUPS[index],
        Page::Keys => "All keys",
    };
    let mut stays = true;
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(theme::strong()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            stays = !icons::button(ui, Icon::Close, "Close the settings", &app.keys.words(Action::Close), false).clicked();
        });
    });
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.set_max_width(ui.available_width() - 8.0);
        let fits = |texts: &[&str]| texts.iter().any(|text| text.to_lowercase().contains(&wanted));
        for entry in TABLE {
            let is_here = if wanted.is_empty() {
                page == Page::Group(GROUPS.iter().position(|group| *group == entry.group).unwrap_or(0))
            } else {
                fits(&[entry.name, entry.about, entry.key])
            };
            if is_here {
                setting(app, ui, entry);
            }
        }
        if page == Page::Group(0) && wanted.is_empty() {
            own_theme(app, ui);
        }
        let deeds: Vec<_> = DEEDS
            .iter()
            .filter(|deed| if wanted.is_empty() { page == Page::Keys } else { fits(&[deed.name, deed.about]) })
            .collect();
        if !deeds.is_empty() {
            keys(app, ui, &deeds.iter().map(|deed| deed.action).collect::<Vec<_>>());
        }
    });
    stays
}

fn setting(app: &mut App, ui: &mut Ui, entry: &'static Entry) {
    let now = app.settings.config.get(entry.key);
    let mut to: Option<Option<Value>> = None;
    ui.add_space(6.0);
    ui.horizontal_top(|ui| {
        let text = ui.available_width() - CONTROL - RESET - 24.0;
        ui.allocate_ui_with_layout(vec2(text, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(text);
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.label(entry.name);
            let about = RichText::new(entry.about).font(theme::small()).color(theme::of(ui).dim);
            ui.add(egui::Label::new(about).wrap());
            if let Kind::Folder(_) = entry.kind {
                let folder = now.as_str().unwrap_or_default();
                let text = mono(crate::title::short_path(folder)).color(theme::of(ui).dim);
                cut_label(ui, text).on_hover_text(folder);
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            // at the right edge of its row, where it takes no room from anything
            ui.allocate_ui_with_layout(vec2(RESET, theme::ROW), Layout::right_to_left(Align::Center), |ui| {
                ui.set_min_width(RESET);
                if !app.settings.config.is_usual(entry.key)
                    && link(ui, "Reset").on_hover_text("As it is without a setting").clicked()
                {
                    to = Some(None);
                }
            });
            let changed = control(app, ui, entry, &now);
            to = changed.map(Some).or(to.take());
        });
    });
    ui.add_space(6.0);
    if let Some(to) = to {
        app.set(entry.key, to.as_ref());
    }
}

/// The control for a setting. Returns the new value.
fn control(app: &mut App, ui: &mut Ui, entry: &Entry, now: &Value) -> Option<Value> {
    let mut to = None;
    let named =
        |response: &egui::Response| response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, entry.name));
    match entry.kind {
        Kind::Flag(_) => {
            let mut on = now == true;
            let response = ui.checkbox(&mut on, "");
            response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, entry.name));
            to = response.changed().then(|| json!(on));
        }
        Kind::One(choices) => {
            let means = choices.iter().find(|(word, _)| now == word).map_or("", |(_, means)| *means);
            let list = ComboBox::from_id_salt(entry.key).selected_text(means).width(CONTROL).show_ui(ui, |ui| {
                for (word, means) in choices {
                    if ui.selectable_label(now == word, *means).clicked() {
                        to = Some(json!(word));
                    }
                }
            });
            named(&list.response);
        }
        Kind::Name(_) => {
            let dark = entry.key == "appearance.dark";
            let name = app.settings.theme(dark).map_or("", |theme| theme.name.as_str());
            let list = ComboBox::from_id_salt(entry.key).selected_text(name).width(CONTROL).show_ui(ui, |ui| {
                for theme in app.settings.themes.iter().filter(|theme| theme.dark == dark) {
                    let text = if theme.file.is_some() { format!("{} (yours)", theme.name) } else { theme.name.clone() };
                    if ui.selectable_label(theme.name == name, text).clicked() {
                        to = Some(json!(theme.name));
                    }
                }
            });
            named(&list.response);
        }
        Kind::Folder(_) => {
            let folder = expand(now.as_str().unwrap_or_default());
            if ui.add_enabled(app.settings.dialog.is_none(), Button::new("Choose")).clicked() {
                app.settings.dialog = Some((entry.key, app.link.pick_folder(folder.clone())));
            }
            if ui.add_enabled(host::fs::is_dir(&folder), Button::new("Show")).on_hover_text("In the program for files").clicked()
            {
                app.link.show_in_files(&folder);
            }
        }
        Kind::Number { min, max, step, unit, .. } => {
            let mut value = now.as_f64().unwrap_or(min);
            let suffix = if unit.is_empty() { "×".to_owned() } else { format!(" {unit}") };
            ui.add(DragValue::new(&mut value).range(min..=max).speed(step / 2.0).fixed_decimals(2).suffix(suffix));
            ui.spacing_mut().slider_width = CONTROL - 80.0;
            let slider = ui.add(Slider::new(&mut value, min..=max).step_by(step).show_value(false));
            slider.widget_info(|| egui::WidgetInfo::slider(true, value, entry.name));
            // the size changes everything under the hand, so it waits until the hand is gone
            let is_done = !ui.input(|input| input.pointer.any_down());
            let id = ui.scope_id().with(entry.key);
            if (value - now.as_f64().unwrap_or(min)).abs() > step / 4.0 {
                ui.data_mut(|data| data.insert_temp(id, value));
            }
            if let Some(value) = ui.data(|data| data.get_temp::<f64>(id)).filter(|_| is_done) {
                ui.data_mut(|data| data.remove::<f64>(id));
                to = Some(json!((value / step).round() * step))
                    .map(|value| json!((value.as_f64().unwrap_or(1.0) * 100.0).round() / 100.0));
            }
        }
    }
    to
}

/// A theme of one's own begins as a copy.
fn own_theme(app: &mut App, ui: &mut Ui) {
    if host::IN_BROWSER {
        return; // there is no file to change
    }
    let dark = ui.visuals().dark_mode;
    let Some(theme) = app.settings.theme(dark).cloned() else { return };
    if app.settings.config.file().is_none() {
        return;
    }
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let fill = theme::of(ui).chosen;
        if theme.file.is_none() && ui.add(Button::new(format!("Copy {} to change it", theme.name)).fill(fill)).clicked() {
            let name = format!("My {}", theme.name);
            match app.shelf.keep_theme(&name, &theme.copy(&name)) {
                Ok(file) => {
                    app.link.show_in_files(&file);
                    app.set(if dark { "appearance.dark" } else { "appearance.light" }, Some(&json!(name)));
                }
                Err(error) => app.say(error),
            }
        }
        if ui
            .add(Button::new("Open themes folder").fill(fill))
            .on_hover_text("A theme acts as soon as its file is saved")
            .clicked()
        {
            let folder = app.shelf.themes_folder();
            if let Some(folder) = folder {
                app.link.show_in_files(&folder);
            }
        }
    });
}

/// Every key, to give it another one: click a line, then press the key.
fn keys(app: &mut App, ui: &mut Ui, shown: &[Action]) {
    let mut changed = false;
    if let Some(action) = app.settings.waiting {
        let pressed = ui.input_mut(|input| {
            let found = input.events.iter().find_map(|event| match event {
                Event::Key { key, pressed: true, modifiers, .. } => Some(Press::new(*key, *modifiers)),
                _ => None,
            });
            input.events.clear();
            found
        });
        if let Some(press) = pressed {
            app.settings.waiting = None;
            changed = true;
            match press.key {
                Key::Escape => changed = false,
                Key::Delete | Key::Backspace => app.keys.set(action, None),
                _ => app.keys.set(action, Some(press)),
            }
        }
    }
    ui.add_space(6.0);
    let text = dim(ui, "Click a line, then press its new key. Delete takes it away, Escape leaves it.");
    ui.label(text);
    ui.add_space(4.0);
    ui.spacing_mut().item_spacing.y = 0.0;
    for deed in DEEDS.iter().filter(|deed| shown.contains(&deed.action)) {
        let is_waiting = app.settings.waiting == Some(deed.action);
        let words = if is_waiting { "Press a key".to_owned() } else { app.keys.all(deed.action) };
        let response = row(ui, &format!("{} {words}", deed.name), is_waiting, |ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let words = if is_waiting {
                    RichText::new(words).color(theme::of(ui).accent)
                } else {
                    mono(words).color(theme::of(ui).dim)
                };
                ui.label(words);
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.label(deed.name);
                    let about = dim(ui, deed.about);
                    cut_label(ui, about);
                });
            });
        });
        if response.clicked() {
            app.settings.waiting = if is_waiting { None } else { Some(deed.action) };
        }
    }
    ui.add_space(8.0);
    if ui.add(Button::new("Reset all keys")).clicked() {
        app.keys.reset();
        changed = true;
    }
    if changed && let Err(error) = app.settings.config.set_keys(&app.keys.own()) {
        app.say(error);
    }
}
