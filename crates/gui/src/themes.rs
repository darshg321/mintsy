//! Themes: tables of colours in files like those in `themes/`, which come with the program. A user copies one into
//! `~/.config/boardsim/themes/` and changes it; it is read again as soon as it is saved. Whatever colours it has, what is
//! written can be read: a colour that is too close to its ground is made lighter or darker until it is not.
use crate::schematic::Inks;
use crate::theme::{Coat, Colours, coat_of, contrast, light, mix};
use eframe::egui::Color32;
use serde_json::Value;
use std::path::PathBuf;

const OWN: [&str; 12] = [
    include_str!("../themes/boardsim-dark.toml"),
    include_str!("../themes/boardsim-light.toml"),
    include_str!("../themes/high-contrast.toml"),
    include_str!("../themes/high-contrast-light.toml"),
    include_str!("../themes/catppuccin-mocha.toml"),
    include_str!("../themes/catppuccin-latte.toml"),
    include_str!("../themes/gruvbox-dark.toml"),
    include_str!("../themes/gruvbox-light.toml"),
    include_str!("../themes/nord.toml"),
    include_str!("../themes/solarized-dark.toml"),
    include_str!("../themes/solarized-light.toml"),
    include_str!("../themes/tokyo-night.toml"),
];
/// As the guidelines for accessible pages ask of text.
const READABLE: f32 = 4.5;

#[derive(Debug, Clone)]
pub struct Theme {
    pub name: String,
    pub dark: bool,
    pub colours: Colours,
    /// A board that is matched to it, or whose file says no colours.
    pub board: Coat,
    /// Of the user, if it is not one of ours.
    pub file: Option<PathBuf>,
    text: String,
}

/// "#1c2024"
fn hex(value: &Value) -> Option<Color32> {
    let digits = value.as_str()?.strip_prefix('#')?;
    let number = u32::from_str_radix(digits, 16).ok().filter(|_| digits.len() == 6)?;
    Some(Color32::from_rgb((number >> 16) as u8, (number >> 8) as u8, number as u8))
}
/// This colour, or the nearest one to it that can be read on all these grounds.
fn on(colour: Color32, grounds: &[Color32], dark: bool) -> Color32 {
    let away = if dark { Color32::WHITE } else { Color32::BLACK };
    let shares = (0..=20).map(|step| step as f32 / 20.0);
    let mut colours = shares.map(|share| mix(colour, away, share));
    colours.find(|colour| grounds.iter().all(|ground| contrast(*colour, *ground) >= READABLE)).unwrap_or(away)
}

impl Theme {
    /// What a file leaves out is as in our own theme.
    pub fn read(text: &str) -> Result<Self, String> {
        let table: Value = toml::from_str(text).map_err(|error| error.message().to_owned())?;
        let dark = table["dark"].as_bool().ok_or("it needs dark = true or dark = false")?;
        let name = table["name"].as_str().filter(|name| !name.trim().is_empty()).ok_or("it needs a name")?.to_owned();
        let usual: Value = toml::from_str(OWN[usize::from(!dark)]).map_err(|error| error.to_string())?;
        let colour = |group: &str, key: &str| match &table[group][key] {
            Value::Null => hex(&usual[group][key]).ok_or_else(|| format!("no colour {key}")),
            own => hex(own).ok_or_else(|| format!("{group}.{key} has to be a colour like \"#1c2024\", not {own}")),
        };
        let own = |key: &str| colour("colours", key);
        let (ground, panel, field, hover, chosen) = (own("ground")?, own("panel")?, own("field")?, own("hover")?, own("chosen")?);
        let grounds = [ground, panel, field, hover];
        let text_colour = |key: &str| own(key).map(|colour| on(colour, &grounds, light(panel) < 0.18));
        let ink = on(own("ink")?, &[ground, panel, field, hover, chosen], light(panel) < 0.18);
        let (dim, warning) = (text_colour("dim")?, text_colour("warning")?);
        let of_sheet = |key: &str| match &table["sheet"][key] {
            Value::Null => Ok(None),
            _ => colour("sheet", key).map(Some),
        };
        let colours = Colours {
            ground,
            panel,
            field,
            hover,
            chosen,
            line: own("line")?,
            ink,
            dim,
            accent: text_colour("accent")?,
            error: text_colour("error")?,
            warning,
            sheet: Inks::new(&of_sheet, [ground, panel, ink, dim, warning])?,
        };
        let board = coat_of(colour("board", "mask")?, Some(colour("board", "silk")?), Some(colour("board", "pad")?));
        Ok(Self { name, dark, colours, board, file: None, text: text.to_owned() })
    }
    /// The same under another name, as a file to change.
    pub fn copy(&self, name: &str) -> String {
        let name = Value::from(name).to_string();
        let lines =
            self.text.lines().map(|line| if line.starts_with("name = ") { format!("name = {name}") } else { line.to_owned() });
        lines.collect::<Vec<_>>().join("\n") + "\n"
    }
}

/// Ours, then those of the user. `files`: path and contents. A file that cannot be used is told of and left out.
pub fn all(files: Vec<(PathBuf, String)>) -> (Vec<Theme>, Vec<String>) {
    let mut themes: Vec<Theme> = OWN.iter().filter_map(|text| Theme::read(text).ok()).collect();
    let mut trouble = Vec::new();
    for (file, text) in files {
        match Theme::read(&text) {
            Ok(theme) => {
                // one with the name of ours takes its place
                themes.retain(|other| other.name != theme.name);
                themes.push(Theme { file: Some(file), ..theme });
            }
            Err(why) => trouble.push(format!("{}: {why}", file.file_name().unwrap_or_default().to_string_lossy())),
        }
    }
    (themes, trouble)
}
/// The one with this name that is as dark as wanted, or our own.
pub fn choose<'a>(themes: &'a [Theme], name: &str, dark: bool) -> Option<&'a Theme> {
    let mut fitting = themes.iter().filter(|theme| theme.dark == dark);
    fitting.clone().find(|theme| theme.name == name).or_else(|| fitting.next())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_can_be_read_in_every_theme() {
        let (themes, _) = all(Vec::new());
        assert_eq!(themes.len(), OWN.len(), "every file of ours can be read");
        for theme in &themes {
            let c = &theme.colours;
            assert_eq!(theme.dark, light(c.panel) < 0.18, "{}", theme.name);
            for (what, ink) in [("ink", c.ink), ("dim", c.dim), ("accent", c.accent), ("error", c.error), ("warning", c.warning)]
            {
                for (place, ground) in [("ground", c.ground), ("panel", c.panel), ("field", c.field), ("hover", c.hover)] {
                    let ratio = contrast(ink, ground);
                    assert!(ratio >= READABLE, "{}: {what} on {place} is {ratio:.1}", theme.name);
                }
            }
            assert!(contrast(c.ink, c.chosen) >= READABLE, "{}", theme.name);
            // problems are told apart by their shape as well, but they should not look like links either
            assert!(c.error != c.accent && c.warning != c.accent && c.error != c.warning, "{}", theme.name);
            for (what, ink, ground) in c.sheet.written() {
                let ratio = contrast(ink, ground);
                assert!(ratio >= READABLE, "{}: {what} on a sheet is {ratio:.1}", theme.name);
            }
            for (ink, ground) in c.sheet.on_coloured_grounds() {
                let ratio = contrast(ink, ground);
                assert!(ratio >= 3.0, "{}: {ink:?} on {ground:?} of a file is {ratio:.1}", theme.name);
            }
            let board = &theme.board;
            for (what, ink, least) in
                [("pads", board.pad, 3.0), ("what is chosen", board.pick, 3.0), ("silkscreen", board.silk, 1.8)]
            {
                let ratio = contrast(ink, board.zone);
                assert!(ratio >= least, "{}: {what} on the board is {ratio:.1}", theme.name);
            }
        }
    }

    #[test]
    fn our_own_themes_are_shown_as_they_are_written() {
        for text in &OWN[..4] {
            let (theme, table) = (Theme::read(text).unwrap(), toml::from_str::<Value>(text).unwrap());
            let c = &theme.colours;
            for (key, shown) in [("ink", c.ink), ("dim", c.dim), ("accent", c.accent), ("error", c.error), ("warning", c.warning)]
            {
                assert_eq!(hex(&table["colours"][key]), Some(shown), "{}: {key} had to be changed to be readable", theme.name);
            }
        }
    }

    #[test]
    fn a_theme_of_a_user_only_says_what_is_different() {
        let theme = Theme::read("name = \"Mine\"\ndark = true\n[colours]\naccent = \"#ff66ff\"\ndim = \"#303030\"\n").unwrap();
        assert_eq!(
            (theme.colours.accent, theme.colours.panel),
            (Color32::from_rgb(255, 0x66, 255), Theme::read(OWN[0]).unwrap().colours.panel)
        );
        assert!(contrast(theme.colours.dim, theme.colours.panel) >= READABLE, "too dark to read, so it is made lighter");
        for (text, why) in [
            ("dark = true", "a name"),
            ("name = \"x\"", "dark = true or"),
            ("name = \"x\"\ndark = true\n[colours]\nink = \"red\"", "colours.ink has to be a colour like"),
        ] {
            let error = Theme::read(text).unwrap_err();
            assert!(error.contains(why), "{error}");
        }
        let copy = Theme::read(&theme.copy("Mine \"too\"")).unwrap();
        assert_eq!((copy.name.as_str(), copy.colours.accent), ("Mine \"too\"", theme.colours.accent));
        // it is found by its name, and one of ours stands in for one that is gone
        let (themes, trouble) = all(vec![("a/mine.toml".into(), theme.copy("Mine")), ("a/bad.toml".into(), "name".into())]);
        assert_eq!(choose(&themes, "Mine", true).unwrap().file.as_deref(), Some(std::path::Path::new("a/mine.toml")));
        assert_eq!(choose(&themes, "Gone", false).unwrap().name, "Boardsim light");
        assert!(trouble.len() == 1 && trouble[0].starts_with("bad.toml: "), "{trouble:?}");
    }
}
