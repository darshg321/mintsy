//! The colours of a sheet. Everybody who uses `KiCad` knows wires as green, buses as blue and symbols as dark red, so these are the
//! hues, unless a theme has a table `[sheet]` with its own; how light they are goes by the ground.
use crate::theme::{contrast, light, mix};
use eframe::egui::Color32;
use kicad::sheets::Role;

/// What a theme may say about sheets: the name in its file, and the hue without it, on a light and on a dark ground.
const HUES: [(&str, u32, u32); 13] = [
    ("wire", 0x00_8a_00, 0x62_c0_70),
    ("bus", 0x00_00_9a, 0x7c_9c_f2),
    ("symbol", 0x84_00_00, 0xd4_90_7a),
    ("fill", 0xff_ff_c2, 0x2c_30_2d),
    ("name", 0x00_64_64, 0x80_c8_c8),
    ("number", 0xa9_00_00, 0xd8_82_82),
    ("label", 0x0f_0f_0f, 0xe4_e4_e4),
    ("global", 0x84_00_00, 0xe0_9a_80),
    ("sheet", 0x72_56_00, 0xd8_b4_5c),
    ("field", 0x84_00_84, 0xc8_98_d4),
    ("note", 0x00_00_c2, 0x8c_a6_f0),
    ("not_fitted", 0xdc_09_0d, 0xe0_60_60),
    ("pick", 0xc0_30_90, 0x7c_d8_f5),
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
        let find = |name: &str, least: f32| hue(name).map(|colour| against(colour, &grounds, least));
        Ok(Self {
            desk: if dark { mix(paper, Color32::BLACK, 0.25) } else { mix(paper, panel, 0.6) },
            paper,
            wire: find("wire", SEEN)?,
            bus: find("bus", READABLE)?,
            symbol: find("symbol", READABLE)?,
            fill,
            name: find("name", READABLE)?,
            number: find("number", READABLE)?,
            label: find("label", READABLE)?,
            global: find("global", READABLE)?,
            sheet: find("sheet", READABLE)?,
            field: find("field", READABLE)?,
            note: find("note", READABLE)?,
            not_fitted: find("not_fitted", SEEN)?,
            pick: find("pick", READABLE)?,
            frame: mix(paper, dim, 0.6),
            value: against(mix(dim, ink, 0.5), &grounds, READABLE),
            wrong: against(warning, &grounds, READABLE),
        })
    }

    /// The colour of something, or the one its file gives it, made to stand out if it is a line on another ground than it was made for.
    pub fn of(&self, role: Role, own: Option<Color32>) -> Color32 {
        if let Some(own) = own {
            // what is filled or written with colours of its own was chosen together with its ground
            let is_line =
                matches!(role, Role::Wire | Role::Bus | Role::Junction | Role::Note | Role::Box | Role::Area | Role::Label);
            return if is_line { against(own, &[self.paper], SEEN) } else { own };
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
            Role::Area => self.not_fitted,
            Role::Frame => self.frame,
            Role::NotFitted => self.not_fitted,
        }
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
