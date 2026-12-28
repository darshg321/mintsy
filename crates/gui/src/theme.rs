//! How the app looks: two sets of colours, one size of type, no frames where there is nothing to press.
use eframe::egui;
use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Margin, Shadow, Stroke, TextStyle, Vec2, vec2};
use std::sync::Arc;

pub const TITLE_HEIGHT: f32 = 34.0;
pub const STATUS_HEIGHT: f32 = 26.0;
/// A line in a list.
pub const ROW: f32 = 22.0;
const TEXT: f32 = 13.0;
const SMALL: f32 = 11.5;

/// Every colour of the app.
#[derive(Debug, Clone, Copy)]
pub struct Colours {
    /// Behind the board.
    pub ground: Color32,
    /// Bars, docks and lists.
    pub panel: Color32,
    /// Where something is typed.
    pub field: Color32,
    /// Under the mouse, and pressed or chosen.
    pub hover: Color32,
    pub chosen: Color32,
    pub line: Color32,
    pub ink: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub error: Color32,
    pub warning: Color32,
    // the board, which is the same by day and by night: a dark one shows its LEDs in both
    pub mask: Color32,
    pub zone: Color32,
    pub track: Color32,
    pub pad: Color32,
    pub silk: Color32,
    pub body: Color32,
    pub edge: Color32,
    /// What is chosen on the board.
    pub pick: Color32,
}

const fn hex(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

const DARK: Colours = Colours {
    ground: hex(0x15181b),
    panel: hex(0x1c2024),
    field: hex(0x131618),
    hover: hex(0x292e33),
    chosen: hex(0x32393f),
    line: hex(0x2c3237),
    ink: hex(0xd8dcde),
    dim: hex(0x8e979c),
    accent: hex(0x5fb0c9),
    error: hex(0xef7468),
    warning: hex(0xdda948),
    mask: hex(0x12322a),
    zone: hex(0x1c4639),
    track: hex(0x2b6350),
    pad: hex(0xb8b196),
    silk: hex(0x849f94),
    body: hex(0x0b1c17),
    edge: hex(0x3f6458),
    pick: hex(0x7cd8f5),
};
const LIGHT: Colours = Colours {
    ground: hex(0xe9ecec),
    panel: hex(0xf7f8f8),
    field: hex(0xffffff),
    hover: hex(0xe6eaea),
    chosen: hex(0xd8dfe0),
    line: hex(0xd5dadb),
    ink: hex(0x1d2326),
    dim: hex(0x5c676c),
    accent: hex(0x0d6a85),
    error: hex(0xbb2d22),
    warning: hex(0x8a5a00),
    ..DARK
};

pub const fn colours(dark: bool) -> &'static Colours {
    if dark { &DARK } else { &LIGHT }
}
pub fn of(ui: &egui::Ui) -> &'static Colours {
    colours(ui.visuals().dark_mode)
}

/// One colour with a share of another.
pub fn mix(a: Color32, b: Color32, share: f32) -> Color32 {
    let part = |a: u8, b: u8| (f32::from(a) + (f32::from(b) - f32::from(a)) * share).round() as u8;
    Color32::from_rgb(part(a.r(), b.r()), part(a.g(), b.g()), part(a.b(), b.b()))
}

/// The heavier type for names and titles.
pub fn strong() -> FontId {
    FontId::new(TEXT, FontFamily::Name("strong".into()))
}
pub fn mono() -> FontId {
    FontId::monospace(TEXT - 0.5)
}
pub fn text() -> FontId {
    FontId::proportional(TEXT)
}
pub fn small() -> FontId {
    FontId::proportional(SMALL)
}

fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::empty();
    let files: [(&str, &[u8]); 3] = [
        ("sans", include_bytes!("../fonts/IBMPlexSans-Regular.ttf")),
        ("strong", include_bytes!("../fonts/IBMPlexSans-SemiBold.ttf")),
        ("mono", include_bytes!("../fonts/IBMPlexMono-Regular.ttf")),
    ];
    for (name, file) in files {
        // the mono stands lower than the sans beside it
        let up = if name == "mono" { -0.06 } else { 0.0 };
        let tweak = FontTweak { y_offset_factor: up, ..FontTweak::default() };
        fonts.font_data.insert(name.into(), Arc::new(FontData::from_static(file).tweak(tweak)));
    }
    let families = [
        (FontFamily::Proportional, vec!["sans"]),
        (FontFamily::Name("strong".into()), vec!["strong", "sans"]),
        (FontFamily::Monospace, vec!["mono", "sans"]),
    ];
    fonts.families = families.into_iter().map(|(family, names)| (family, names.into_iter().map(str::to_owned).collect())).collect();
    fonts
}

pub fn set_up(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        ctx.style_mut_of(theme, |style| dress(style, colours(theme == egui::Theme::Dark)));
    }
}

fn dress(style: &mut egui::Style, c: &Colours) {
    style.text_styles = [
        (TextStyle::Body, text()),
        (TextStyle::Button, text()),
        (TextStyle::Small, small()),
        (TextStyle::Heading, strong()),
        (TextStyle::Monospace, mono()),
    ]
    .into();
    // it should feel immediate
    style.animation_time = 0.0;
    style.interaction.tooltip_delay = 0.35;
    style.interaction.selectable_labels = false;
    let spacing = &mut style.spacing;
    spacing.item_spacing = vec2(8.0, 4.0);
    spacing.button_padding = vec2(8.0, 2.0);
    spacing.interact_size = Vec2::new(24.0, ROW);
    spacing.icon_width = 14.0;
    spacing.icon_width_inner = 8.0;
    spacing.icon_spacing = 6.0;
    spacing.menu_margin = Margin::same(4);
    spacing.window_margin = Margin::same(8);
    spacing.slider_rail_height = 3.0;
    spacing.tooltip_width = 360.0;
    let visuals = &mut style.visuals;
    visuals.override_text_color = None;
    visuals.panel_fill = c.panel;
    visuals.window_fill = c.panel;
    visuals.window_stroke = Stroke::new(1.0, c.line);
    visuals.window_corner_radius = CornerRadius::same(6);
    visuals.menu_corner_radius = CornerRadius::same(6);
    let shadow = Shadow { offset: [0, 4], blur: 16, spread: 0, color: Color32::from_black_alpha(if visuals.dark_mode { 110 } else { 40 }) };
    (visuals.window_shadow, visuals.popup_shadow) = (shadow, shadow);
    visuals.extreme_bg_color = c.field;
    visuals.text_edit_bg_color = Some(c.field);
    visuals.faint_bg_color = c.hover;
    visuals.code.bg_color = c.field;
    visuals.hyperlink_color = c.accent;
    visuals.error_fg_color = c.error;
    visuals.warn_fg_color = c.warning;
    visuals.weak_text_color = Some(c.dim);
    visuals.selection.bg_fill = mix(c.panel, c.accent, 0.35);
    visuals.selection.stroke = Stroke::new(1.0, c.accent);
    visuals.slider_trailing_fill = true;
    let corner = CornerRadius::same(4);
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, c.line);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0, c.ink);
    widgets.noninteractive.bg_fill = c.panel;
    for (widget, fill, rail) in [
        // buttons show themselves under the mouse
        (&mut widgets.inactive, Color32::TRANSPARENT, c.chosen),
        (&mut widgets.hovered, c.hover, c.chosen),
        (&mut widgets.active, c.chosen, c.chosen),
        (&mut widgets.open, c.chosen, c.chosen),
    ] {
        widget.weak_bg_fill = fill;
        widget.bg_fill = rail;
        widget.bg_stroke = Stroke::NONE;
        widget.fg_stroke = Stroke::new(1.0, c.ink);
        widget.corner_radius = corner;
        widget.expansion = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As the guidelines for accessible pages define it.
    fn contrast(a: Color32, b: Color32) -> f32 {
        let light = |c: Color32| {
            let part = |v: u8| {
                let v = f32::from(v) / 255.0;
                if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * part(c.r()) + 0.7152 * part(c.g()) + 0.0722 * part(c.b())
        };
        let (a, b) = (light(a), light(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn everything_can_be_read_in_both_themes() {
        for (name, c) in [("dark", &DARK), ("light", &LIGHT)] {
            for (what, ink) in [("ink", c.ink), ("dim", c.dim), ("accent", c.accent), ("error", c.error), ("warning", c.warning)] {
                for (on, ground) in [("ground", c.ground), ("panel", c.panel), ("field", c.field), ("hover", c.hover)] {
                    let ratio = contrast(ink, ground);
                    assert!(ratio >= 4.5, "{name}: {what} on {on} is {ratio:.1}");
                }
            }
            assert!(contrast(c.pick, c.mask) > 4.5 && contrast(c.pad, c.mask) > 4.5);
        }
    }
}
