//! The colours of a sheet. Everybody who uses `KiCad` knows wires as green, buses as blue and symbols as dark red, so these are the
//! hues, unless a theme has a table `[sheet]` with its own; how light they are goes by the ground.
use crate::theme::{contrast, light, mix};
use eframe::egui::Color32;
use kicad::sheets::Role;

/// What a theme may say about sheets: the name in its file, and the hue without it, on a light and on a dark ground.
const HUES: [(&str, u32, u32); 12] = [
    ("wire", 0x008a00, 0x62c070),
    ("bus", 0x00009a, 0x7c9cf2),
    ("symbol", 0x840000, 0xd4907a),
    ("fill", 0xffffc2, 0x2c302d),
    ("name", 0x006464, 0x80c8c8),
    ("number", 0xa90000, 0xd88282),
    ("global", 0x840000, 0xe09a80),
    ("sheet", 0x725600, 0xd8b45c),
    ("field", 0x840084, 0xc898d4),
    ("note", 0x0000c2, 0x8ca6f0),
    ("not_fitted", 0xdc090d, 0xe06060),
    ("pick", 0xc03090, 0x7cd8f5),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Inks {
    /// Around the sheet, and the sheet itself.
    pub desk: Color32,
    pub paper: Color32,
    wire: Color32,
    bus: Color32,
    symbol: Color32,
    fill: Color32,
    name: Color32,
    number: Color32,
    label: Color32,
    global: Color32,
    sheet: Color32,
    field: Color32,
    note: Color32,
    not_fitted: Color32,
    /// What is chosen.
    pub pick: Color32,
    /// Border and title block.
    frame: Color32,
    /// Numbers that change while the board runs, and those that should not be so.
    pub value: Color32,
    pub wrong: Color32,
}

/// What can be read, and what only has to be seen.
const READABLE: f32 = 4.5;
const SEEN: f32 = 3.0;

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// This colour, or the nearest one to it that stands out from all these grounds as much as it has to.
fn against(colour: Color32, grounds: &[Color32], least: f32) -> Color32 {
    let away = if grounds.first().is_some_and(|ground| light(*ground) < 0.18) { Color32::WHITE } else { Color32::BLACK };
    let mut colours = (0..=20).map(|step| mix(colour, away, step as f32 / 20.0));
    colours.find(|colour| grounds.iter().all(|ground| contrast(*colour, *ground) >= least)).unwrap_or(away)
}

/// A ground with some of this hue that is hardly lighter than the paper.
fn tinted(paper: Color32, hue: Color32) -> Color32 {
    let shares = (0..=10).rev().map(|step| mix(paper, hue, step as f32 * 0.03));
    shares.into_iter().find(|colour| contrast(*colour, paper) <= 1.35).unwrap_or(paper)
}

impl Inks {
    /// Before there is a theme, in the first moment.
    pub const NONE: Self = Self {
        desk: Color32::DARK_GRAY,
        paper: Color32::DARK_GRAY,
        wire: Color32::WHITE,
        bus: Color32::WHITE,
        symbol: Color32::WHITE,
        fill: Color32::DARK_GRAY,
        name: Color32::WHITE,
        number: Color32::WHITE,
        label: Color32::WHITE,
        global: Color32::WHITE,
        sheet: Color32::WHITE,
        field: Color32::WHITE,
        note: Color32::WHITE,
        not_fitted: Color32::WHITE,
        pick: Color32::LIGHT_BLUE,
        frame: Color32::GRAY,
        value: Color32::LIGHT_GRAY,
        wrong: Color32::LIGHT_YELLOW,
    };

    /// `own` looks up what the theme says itself. The other colours are those of the window.
    pub fn new(
        own: &dyn Fn(&str) -> Result<Option<Color32>, String>,
        [ground, panel, ink, dim, warning]: [Color32; 5],
    ) -> Result<Self, String> {
        let paper = own("paper")?.unwrap_or(ground);
        let dark = light(paper) < 0.18;
        let hue = |name: &str| -> Result<Color32, String> {
            let usual = HUES
                .iter()
                .find(|(own, ..)| *own == name)
                .map_or(0, |(_, light, dark_one)| if dark { *dark_one } else { *light });
            Ok(own(name)?.unwrap_or(rgb(usual)))
        };
        // the ground of symbols is hardly different from the paper, so that everything can be read on both
        let fill = hue("fill")?;
        let fill = if contrast(fill, paper) > 1.35 { mix(paper, fill, 0.35) } else { fill };
        let grounds = [paper, fill];
        // on a dark ground pale colours are easier to read than strong ones, so they get some of the theme's own ink
        let find = |name: &str, least: f32| {
            let own = hue(name)?;
            Ok::<_, String>(against(
                if dark { mix(own, ink, 0.18) } else { own },
                &grounds,
                if dark { least * 1.25 } else { least },
            ))
        };
        Ok(Self {
            desk: if dark { mix(paper, Color32::BLACK, 0.25) } else { mix(paper, panel, 0.6) },
            paper,
            wire: find("wire", SEEN)?,
            bus: find("bus", READABLE)?,
            symbol: find("symbol", READABLE)?,
            fill,
            name: find("name", READABLE)?,
            number: find("number", READABLE)?,
            label: against(own("label")?.unwrap_or(ink), &grounds, READABLE),
            global: find("global", READABLE)?,
            sheet: find("sheet", READABLE)?,
            field: find("field", READABLE)?,
            note: find("note", READABLE)?,
            not_fitted: find("not_fitted", SEEN)?,
            pick: find("pick", READABLE)?,
            frame: mix(paper, dim, 0.35),
            value: against(mix(dim, ink, 0.5), &grounds, READABLE),
            wrong: against(warning, &grounds, READABLE),
        })
    }

    pub fn is_dark(&self) -> bool {
        light(self.paper) < 0.18
    }

    /// The colour of something, or the one its file gives it, made to stand out if it is a line on another ground than it was made for.
    pub fn of(&self, role: Role, own: Option<Color32>) -> Color32 {
        if let Some(own) = own {
            if !self.is_dark() {
                // files are drawn on white. Lines that would vanish there are made darker, but white letters stand on something dark
                let is_line = matches!(role, Role::Wire | Role::Bus | Role::Junction | Role::Note | Role::Box | Role::Area);
                return if is_line { against(own, &[self.paper], SEEN) } else { own };
            }
            // on a dark sheet a colour is a hue: grounds stay near the paper, so that every ink can be read on them
            return if role.is_ground() { tinted(self.paper, own) } else { against(own, &[self.paper], READABLE) };
        }
        match role {
            Role::Ground => self.fill,
            Role::BoxGround => self.paper,
            Role::Wire | Role::Junction => self.wire,
            Role::Bus | Role::NoConnect => self.bus,
            Role::Label => self.label,
            Role::GlobalLabel => self.global,
            Role::HierarchicalLabel | Role::BoxFile | Role::BoxPin => self.sheet,
            Role::Directive => self.value,
            Role::Body | Role::Pin => self.symbol,
            Role::PinName | Role::Reference | Role::Value | Role::BoxName => self.name,
            Role::PinNumber => self.number,
            Role::Field | Role::Box | Role::BoxField => self.field,
            Role::Note => self.note,
            Role::Frame => self.frame,
            Role::Area | Role::NotFitted => self.not_fitted,
        }
    }

    /// Grounds with colours of their own, for the same test.
    #[cfg(test)]
    pub fn on_coloured_grounds(&self) -> Vec<(Color32, Color32)> {
        let hues =
            [Color32::WHITE, Color32::YELLOW, Color32::from_rgb(255, 170, 20), Color32::from_rgb(60, 60, 250), Color32::BLACK];
        let grounds = hues.map(|hue| self.of(Role::Ground, Some(hue)));
        let inks = [self.name, self.number, self.label, self.symbol, self.note, self.value];
        let own = hues.map(|hue| self.of(Role::Body, Some(hue)));
        let all = inks.into_iter().chain(own);
        all.flat_map(|ink| grounds.map(|ground| (ink, ground))).filter(|_| self.is_dark()).collect()
    }

    /// Everything that is written on a sheet, for the test of the themes: what, its colour, and the grounds it stands on.
    #[cfg(test)]
    pub fn written(&self) -> Vec<(&'static str, Color32, Color32)> {
        let inks = [
            ("bus", self.bus),
            ("symbol", self.symbol),
            ("name", self.name),
            ("number", self.number),
            ("label", self.label),
            ("global", self.global),
            ("sheet", self.sheet),
            ("field", self.field),
            ("note", self.note),
            ("pick", self.pick),
            ("value", self.value),
            ("wrong", self.wrong),
        ];
        inks.into_iter().flat_map(|(what, ink)| [(what, ink, self.paper), (what, ink, self.fill)]).collect()
    }
}
