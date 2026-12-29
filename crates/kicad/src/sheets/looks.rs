//! What a project says about the looks of its schematic: widths, sizes, and net classes with their colours.
use super::{Colour, MIL};
use crate::sch::project::Project;
use serde_json::Value;
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Solid,
    /// Long and short pieces of a dashed line.
    Long,
    Short,
    LongShort,
    LongTwoShort,
}

impl Kind {
    pub fn of(name: &str) -> Option<Self> {
        Some(match name {
            "solid" => Self::Solid,
            "dash" => Self::Long,
            "dot" => Self::Short,
            "dash_dot" => Self::LongShort,
            "dash_dot_dot" => Self::LongTwoShort,
            _ => return None,
        })
    }

    fn numbered(number: u64) -> Self {
        [Self::Solid, Self::Long, Self::Short, Self::LongShort, Self::LongTwoShort]
            .get(number as usize)
            .copied()
            .unwrap_or_default()
    }
}

/// How the wires of a net are drawn, as far as somebody has said so.
#[derive(Debug, Clone, Default)]
pub struct Class {
    name: String,
    priority: i64,
    pub wire: Option<f64>,
    pub bus: Option<f64>,
    pub colour: Option<Colour>,
    pub dash: Option<Kind>,
}

/// Lengths are in millimetres, ratios in heights of the text.
#[derive(Debug, Clone)]
pub struct Looks {
    /// Of a line without a width of its own.
    pub line: f64,
    /// Size of the marks at a pin; without it they go by its texts.
    pub pin_mark: Option<f64>,
    pub text_offset: f64,
    /// Between the text of a global label and its frame.
    pub label_margin: f64,
    /// Length of a dash and a gap in widths of the line.
    pub dash: f64,
    pub gap: f64,
    /// 0 for none.
    pub junction: f64,
    pub references: Option<References>,
    default: Class,
    classes: Vec<Class>,
    /// Which nets have which class: a name with `*` and `?`, and the class.
    patterns: Vec<(String, String)>,
}

/// Global labels say on which other pages they are.
#[derive(Debug, Clone, Default)]
pub struct References {
    pub before: String,
    pub after: String,
    /// "1..5" instead of all pages.
    pub short: bool,
    pub own_page: bool,
}

/// `rgb(194, 0, 0)` or `rgba(194, 0, 0, 0.500)`. One that cannot be seen stands for none.
fn colour(text: &str) -> Option<Colour> {
    let numbers = text.split_once('(')?.1.trim_end_matches(')');
    let numbers: Vec<f64> = numbers.split(',').map_while(|number| number.trim().parse().ok()).collect();
    let [r, g, b, rest @ ..] = &numbers[..] else { return None };
    let alpha = rest.first().map_or(1.0, |alpha| *alpha);
    (alpha > 0.0).then(|| [*r as u8, *g as u8, *b as u8, (alpha * 255.0).round() as u8])
}

impl Class {
    fn of(value: &Value) -> Self {
        let width = |name: &str| value[name].as_f64().filter(|mils| *mils > 0.0).map(|mils| mils * MIL);
        Self {
            name: value["name"].as_str().unwrap_or_default().to_owned(),
            priority: value["priority"].as_i64().unwrap_or(0),
            wire: width("wire_width"),
            bus: width("bus_width"),
            colour: value["schematic_color"].as_str().and_then(colour),
            dash: value["line_style"].as_u64().filter(|style| *style > 0).map(Kind::numbered),
        }
    }

    /// What this one leaves open the other one says.
    fn or(self, other: &Self) -> Self {
        Self {
            wire: self.wire.or(other.wire),
            bus: self.bus.or(other.bus),
            colour: self.colour.or(other.colour),
            dash: self.dash.or(other.dash),
            ..self
        }
    }
}

impl Looks {
    pub fn of(project: &Project) -> Self {
        let drawing = &project.schematic["drawing"];
        let number =
            |name: &str, default: f64| drawing[name].as_f64().filter(|value| (0.0..1e4).contains(value)).unwrap_or(default);
        let nets = &project.nets;
        let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
        let mut classes: Vec<Class> = list(&nets["classes"]).iter().map(Class::of).collect();
        let default = classes.iter().position(|class| class.name == "Default").map(|index| classes.remove(index));
        classes.sort_by_key(|class| class.priority);
        let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let mut patterns: Vec<(String, String)> =
            list(&nets["netclass_patterns"]).iter().map(|one| (text(&one["pattern"]), text(&one["netclass"]))).collect();
        for (net, class) in nets["netclass_assignments"].as_object().into_iter().flatten() {
            let names = class.as_array().cloned().unwrap_or_else(|| vec![class.clone()]);
            patterns.extend(names.iter().map(|name| (net.clone(), text(name))));
        }
        let default = default.unwrap_or_default();
        let wire = default.wire.unwrap_or(6.0 * MIL);
        // the sizes to choose from are given in widths of a wire
        let junction = [0.0, 1.7, 4.0, 6.0, 9.0, 12.0].get(drawing["junction_size_choice"].as_u64().unwrap_or(3) as usize);
        Self {
            line: number("default_line_thickness", 6.0) * MIL,
            pin_mark: Some(number("pin_symbol_size", 25.0) * MIL).filter(|size| *size > 0.0),
            text_offset: number("text_offset_ratio", 0.15),
            label_margin: number("label_size_ratio", 0.375),
            dash: number("dashed_lines_dash_length_ratio", 12.0),
            gap: number("dashed_lines_gap_length_ratio", 3.0),
            junction: junction.unwrap_or(&6.0) * wire,
            references: (drawing["intersheets_ref_show"] == Value::Bool(true)).then(|| References {
                before: drawing["intersheets_ref_prefix"].as_str().unwrap_or("[").to_owned(),
                after: drawing["intersheets_ref_suffix"].as_str().unwrap_or("]").to_owned(),
                short: drawing["intersheets_ref_short"] == Value::Bool(true),
                own_page: drawing["intersheets_ref_own_page"] != Value::Bool(false),
            }),
            default,
            classes,
            patterns,
        }
    }

    /// The looks of a net. `said` are the classes that labels on it name.
    pub fn class(&self, net: Option<&str>, said: &[String]) -> Class {
        let by_name = |class: &&Class| {
            let patterns = self.patterns.iter().filter(|(_, own)| *own == class.name);
            said.contains(&class.name) || net.is_some_and(|net| patterns.clone().any(|(pattern, _)| matches(pattern, net)))
        };
        let own = self.classes.iter().filter(by_name).fold(Class::default(), Class::or);
        own.or(&self.default)
    }

    /// Whether any net looks different from the others.
    pub fn has_classes(&self) -> bool {
        !self.classes.is_empty()
    }
}

/// The classes of the nets on a sheet, each worked out once.
pub struct Classes<'a> {
    looks: &'a Looks,
    said: &'a HashMap<usize, Vec<String>>,
    known: HashMap<Option<usize>, Class>,
}

impl<'a> Classes<'a> {
    pub fn new(looks: &'a Looks, said: &'a HashMap<usize, Vec<String>>) -> Self {
        Self { looks, said, known: HashMap::new() }
    }

    pub fn of(&mut self, net: Option<usize>, nets: &[String]) -> Class {
        let net = net.filter(|_| self.looks.has_classes());
        let said = net.and_then(|net| self.said.get(&net)).map_or(&[][..], Vec::as_slice);
        self.known
            .entry(net)
            .or_insert_with(|| self.looks.class(net.and_then(|net| nets.get(net)).map(String::as_str), said))
            .clone()
    }
}

/// `*` stands for any letters, `?` for one.
fn matches(pattern: &str, name: &str) -> bool {
    let (pattern, name): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut p, mut n) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if pattern.get(p) == Some(&'*') {
            star = Some((p, n));
            p += 1;
        } else if pattern.get(p).is_some_and(|own| *own == '?' || *own == name[n]) {
            (p, n) = (p + 1, n + 1);
        } else if let Some((at, from)) = star {
            // the star takes one letter more
            star = Some((at, from + 1));
            (p, n) = (at + 1, from + 1);
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|rest| *rest == '*')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stars_and_question_marks() {
        for (pattern, name, fits) in [
            ("*", "", true),
            ("/USB*", "/USB_D+", true),
            ("*D?", "/USB_D+", true),
            ("*D?", "/USB_D+x", false),
            ("a*b*c", "aXbYbZc", true),
            ("+3V3", "+3V3", true),
            ("+3V3", "+3V30", false),
        ] {
            assert_eq!(matches(pattern, name), fits, "{pattern} {name}");
        }
    }

    #[test]
    fn classes_add_up() {
        let project = Project {
            nets: json!({"classes": [
                {"name": "Default", "wire_width": 6, "bus_width": 12, "schematic_color": "rgba(0, 0, 0, 0.000)", "line_style": 0},
                {"name": "wide", "wire_width": 12, "priority": 1},
                {"name": "red", "schematic_color": "rgb(194, 0, 0)", "wire_width": 0, "line_style": 1, "priority": 0}],
                "netclass_patterns": [{"pattern": "+*", "netclass": "red"}],
                "netclass_assignments": {"+5V": ["wide"]}}),
            ..Project::default()
        };
        let looks = Looks::of(&project);
        let of = |net: &str, said: &[String]| {
            let class = looks.class(Some(net), said);
            (class.wire.map(|width| (width / MIL).round()), class.colour, class.dash)
        };
        assert_eq!(of("GND", &[]), (Some(6.0), None, None));
        assert_eq!(of("+5V", &[]), (Some(12.0), Some([194, 0, 0, 255]), Some(Kind::Long)));
        assert_eq!(of("GND", &["wide".to_owned()]).0, Some(12.0));
        assert!((looks.junction - 36.0 * MIL).abs() < 1e-9);
    }
}
