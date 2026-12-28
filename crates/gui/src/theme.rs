//! How the app looks: colours from a theme (`themes`), one size of type, no frames where there is nothing to press.
use crate::schematic::Inks;
use eframe::egui;
use egui::{
    Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Margin, Shadow, Stroke, TextStyle, Vec2,
    vec2,
};
use std::sync::Arc;

pub const TITLE_HEIGHT: f32 = 40.0;
pub const STATUS_HEIGHT: f32 = 32.0;
/// A line in a list.
pub const ROW: f32 = 26.0;
/// A picture in a button, and the button.
pub const ICON: f32 = 18.0;
pub const BUTTON: Vec2 = vec2(32.0, 27.0);
const TEXT: f32 = 15.5;
const SMALL: f32 = 13.5;
/// The size of everything, which the user changes in steps. The system's own scale comes on top.
pub const SIZES: [f32; 9] = [0.7, 0.8, 0.9, 1.0, 1.1, 1.25, 1.4, 1.6, 2.0];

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
    /// Those of the schematic.
    pub sheet: Inks,
}

/// The colours of a board: its own solder mask and silkscreen if the board file says them. The same by day and by night,
/// because a dark board shows its LEDs in both.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coat {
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

const GREEN: Coat = Coat {
    mask: hex(0x163129),
    zone: hex(0x214338),
    track: hex(0x325f4f),
    pad: hex(0xb8b196),
    silk: hex(0x869e94),
    body: hex(0x0d1b17),
    edge: hex(0x44645a),
    pick: hex(0x7cd8f5),
};
/// The colours that a window has now, for its dark and its light side. A theme lives as long as the program: there are few, and
/// somebody who tries colours leaves some bytes behind with each.
pub fn of(ui: &egui::Ui) -> &'static Colours {
    let known = ui.data(|data| data.get_temp::<&'static Colours>(place(ui.visuals().dark_mode)));
    known.unwrap_or(&NONE)
}
fn place(dark: bool) -> egui::Id {
    egui::Id::unique(if dark { "dark colours" } else { "light colours" })
}
/// Before there is a theme, in the first moment.
static NONE: Colours = Colours {
    ground: Color32::DARK_GRAY,
    panel: Color32::DARK_GRAY,
    field: Color32::BLACK,
    hover: Color32::GRAY,
    chosen: Color32::GRAY,
    line: Color32::GRAY,
    ink: Color32::WHITE,
    dim: Color32::LIGHT_GRAY,
    accent: Color32::LIGHT_BLUE,
    error: Color32::LIGHT_RED,
    warning: Color32::LIGHT_YELLOW,
    sheet: Inks::NONE,
};
/// Puts on a theme for the dark or the light side of the window.
pub fn wear(ctx: &egui::Context, dark: bool, colours: Colours) {
    let theme = if dark { egui::Theme::Dark } else { egui::Theme::Light };
    let colours: &'static Colours = Box::leak(Box::new(colours));
    ctx.data_mut(|data| data.insert_temp(place(dark), colours));
    ctx.style_mut_of(theme, |style| dress(style, colours));
}

/// The colours of a board: from its file, as names of `KiCad`'s list or "#RRGGBBAA", and from the theme where that says nothing.
pub fn coat(mask: Option<&str>, silk: Option<&str>, usual: &Coat) -> Coat {
    let read = |name: &str| {
        let known = [
            ("green", GREEN.mask),
            ("red", hex(0x4a1414)),
            ("blue", hex(0x122a4e)),
            ("purple", hex(0x2e1a42)),
            ("black", hex(0x181b1d)),
            ("white", hex(0xd3d8d6)),
            ("yellow", hex(0x5f4b0e)),
        ];
        let named = known.iter().find(|(known, _)| name.eq_ignore_ascii_case(known)).map(|(_, colour)| *colour);
        named.or_else(|| u32::from_str_radix(name.strip_prefix('#')?.get(..6)?, 16).ok().map(hex))
    };
    match (mask.and_then(read), silk.and_then(read)) {
        (None, None) => *usual,
        (mask, silk) => coat_of(mask.unwrap_or(usual.mask), silk.or_else(|| mask.is_none().then_some(usual.silk)), None),
    }
}
/// Everything that is drawn on a board, from the colour of its solder mask. `silk` and `pad` are the usual ones otherwise.
pub fn coat_of(mask: Color32, silk: Option<Color32>, pad: Option<Color32>) -> Coat {
    let mut coat = GREEN;
    if mask != GREEN.mask {
        let is_light = light(mask) > 0.25;
        let away = if is_light { Color32::BLACK } else { Color32::WHITE };
        coat = Coat {
            mask,
            zone: mix(mask, away, 0.07),
            track: mix(mask, away, 0.2),
            edge: mix(mask, away, 0.35),
            body: mix(mask, Color32::BLACK, if is_light { 0.85 } else { 0.5 }),
            ..coat
        };
        if is_light {
            coat.pad = hex(0x7a6420);
            coat.pick = hex(0x005a8c);
            coat.silk = hex(0x3c4447);
        }
    }
    coat.pad = pad.unwrap_or(coat.pad);
    if let Some(silk) = silk.filter(|silk| *silk != GREEN.silk && contrast(*silk, coat.zone) > 2.0) {
        // a little of the mask in it, so that it does not shout louder than what is shown
        let quiet = mix(silk, coat.mask, 0.3);
        coat.silk = if contrast(quiet, coat.zone) > 2.0 { quiet } else { silk };
    }
    // whatever colour somebody has chosen, everything on it can be told apart
    coat.pad = readable(coat.pad, coat.zone, 3.0);
    coat.pick = readable(coat.pick, coat.zone, 3.0);
    coat.silk = readable(coat.silk, coat.zone, 1.8);
    coat
}
impl Default for Coat {
    fn default() -> Self {
        GREEN
    }
}
/// This colour, or as much lighter or darker as it takes to stand out from the ground.
fn readable(colour: Color32, ground: Color32, least: f32) -> Color32 {
    let away = if light(ground) > 0.18 { Color32::BLACK } else { Color32::WHITE };
    let shares = [0.0, 0.15, 0.3, 0.45, 0.6, 0.75, 0.9];
    shares.iter().map(|share| mix(colour, away, *share)).find(|colour| contrast(*colour, ground) >= least).unwrap_or(away)
}

/// How light a colour is, and how much two differ, as the guidelines for accessible pages define it.
pub fn light(c: Color32) -> f32 {
    let part = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * part(c.r()) + 0.7152 * part(c.g()) + 0.0722 * part(c.b())
}
pub fn contrast(a: Color32, b: Color32) -> f32 {
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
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
    fonts.families =
        families.into_iter().map(|(family, names)| (family, names.into_iter().map(str::to_owned).collect())).collect();
    fonts
}

/// Before the first picture.
pub fn set_up(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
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
    spacing.item_spacing = vec2(9.0, 5.0);
    spacing.button_padding = vec2(9.0, 3.0);
    spacing.interact_size = Vec2::new(28.0, ROW);
    spacing.icon_width = 16.0;
    spacing.icon_width_inner = 9.0;
    spacing.icon_spacing = 6.0;
    spacing.menu_margin = Margin::same(4);
    spacing.window_margin = Margin::same(8);
    spacing.slider_rail_height = 3.0;
    spacing.tooltip_width = 420.0;
    let visuals = &mut style.visuals;
    visuals.override_text_color = None;
    visuals.panel_fill = c.panel;
    visuals.window_fill = c.panel;
    visuals.window_stroke = Stroke::new(1.0, c.line);
    visuals.window_corner_radius = CornerRadius::same(6);
    visuals.menu_corner_radius = CornerRadius::same(6);
    let shadow = Shadow {
        offset: [0, 4],
        blur: 16,
        spread: 0,
        color: Color32::from_black_alpha(if visuals.dark_mode { 110 } else { 40 }),
    };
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

    #[test]
    fn boards_of_every_colour_can_be_read() {
        for mask in [
            None,
            Some("Green"),
            Some("Red"),
            Some("Blue"),
            Some("Purple"),
            Some("Black"),
            Some("White"),
            Some("Yellow"),
            Some("#102030FF"),
            Some("#7F7F7FFF"),
            Some("#FF8800"),
            Some("Not specified"),
        ] {
            for silk in [None, Some("White"), Some("Black"), Some("Yellow")] {
                let coat = coat(mask, silk, &GREEN);
                for (what, ink, least) in
                    [("pads", coat.pad, 3.0), ("what is chosen", coat.pick, 3.0), ("silkscreen", coat.silk, 1.8)]
                {
                    let ratio = contrast(ink, coat.zone);
                    assert!(ratio >= least, "{what} on {mask:?} with {silk:?}: {ratio:.1}");
                }
            }
        }
        assert_eq!(coat(Some("#ff000080"), None, &GREEN).mask, Color32::from_rgb(255, 0, 0));
        assert_eq!(coat(Some("no colour"), None, &GREEN), GREEN);
    }
}
