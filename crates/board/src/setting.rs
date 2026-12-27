//! What can be changed about a part from outside, said so that a page can offer it without knowing the part.
use serde::Serialize;

/// A `key` of `Part::set` that is worth a control. Its present value is in `Part::describe` under the same key.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Setting {
    pub key: &'static str,
    /// What to write next to the control: "Air temperature".
    pub name: &'static str,
    #[serde(flatten)]
    pub kind: SettingKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SettingKind {
    /// `true` or `false`: a plug, a button, a phone on the antenna.
    Switch,
    /// A number. The range is the one worth offering; `set` may take more.
    Number {
        min: f64,
        max: f64,
        /// Smallest change that matters.
        step: f64,
        unit: &'static str,
    },
    /// `[x, y, z]` in the axes of the part.
    Vector { min: f64, max: f64, step: f64, unit: &'static str },
    /// `[red, green, blue]`, each 0 to 1.
    Color,
    /// A text that is used once, such as keys to type. It has no present value.
    Text,
}

impl Setting {
    pub const fn switch(key: &'static str, name: &'static str) -> Self {
        Self { key, name, kind: SettingKind::Switch }
    }
    pub const fn number(key: &'static str, name: &'static str, [min, max]: [f64; 2], step: f64, unit: &'static str) -> Self {
        Self { key, name, kind: SettingKind::Number { min, max, step, unit } }
    }
    pub const fn vector(key: &'static str, name: &'static str, limit: f64, step: f64, unit: &'static str) -> Self {
        Self { key, name, kind: SettingKind::Vector { min: -limit, max: limit, step, unit } }
    }
    pub const fn color(key: &'static str, name: &'static str) -> Self {
        Self { key, name, kind: SettingKind::Color }
    }
    pub const fn text(key: &'static str, name: &'static str) -> Self {
        Self { key, name, kind: SettingKind::Text }
    }
}
