//! Design rules and net classes of a project, as `KiCad` checks them.
use crate::sexpr::{self, Node};
use anyhow::{Context, Result};
use serde_json::Value;
use std::path::Path;

/// What the project asks of its board. `None` where the file does not say it. Lengths in millimetres.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rules {
    /// False for a board without a `.kicad_pro`.
    pub is_known: bool,
    pub min_clearance: Option<f64>,
    pub min_track: Option<f64>,
    pub min_via: Option<f64>,
    pub min_ring: Option<f64>,
    pub min_drill: Option<f64>,
    pub min_microvia: Option<f64>,
    pub min_microvia_drill: Option<f64>,
    pub hole_to_hole: Option<f64>,
    pub hole_clearance: Option<f64>,
    pub edge_clearance: Option<f64>,
    pub silk_clearance: Option<f64>,
    pub min_text_height: Option<f64>,
    pub min_text_thickness: Option<f64>,
    pub classes: Vec<NetClass>,
    /// Name patterns with the class they give, and nets assigned by name.
    pub patterns: Vec<(String, String)>,
    /// Checks the designer has switched off, by their names in `KiCad`.
    pub ignored: Vec<String>,
    /// Rules of its own beside the project (`.kicad_dru`).
    pub custom: Vec<CustomRule>,
}

/// A rule of a `.kicad_dru`: smallest values for some things on the board.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CustomRule {
    pub name: String,
    /// For what it holds, in `KiCad`'s words. Empty for everything.
    pub condition: String,
    /// Kind of constraint (`clearance`, `track_width`...) and its smallest value in millimetres.
    pub least: Vec<(String, f64)>,
}

/// "0.127mm", "5mil", "0.01in".
fn length(text: &str) -> Option<f64> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let factor = match &text[digits.len()..] {
        "" | "mm" => 1.0,
        "mil" => 0.0254,
        "in" => 25.4,
        "um" => 1e-3,
        _ => return None,
    };
    Some(digits.trim().parse::<f64>().ok()? * factor)
}

/// The rules of a `.kicad_dru`. What cannot be read is left out: `KiCad` itself refuses such a file.
fn custom(text: &str) -> Vec<CustomRule> {
    let lines = text.lines().filter(|line| !line.trim_start().starts_with('#'));
    // several brackets side by side; the reader wants one
    let whole = format!("(rules {})", lines.collect::<Vec<_>>().join("\n"));
    let Ok(tree) = sexpr::parse(&whole) else { return Vec::new() };
    let read = |rule: Node| {
        let least = rule.children("constraint").filter_map(|own| Some((own.arg(0)?.to_owned(), length(own.text("min")?)?)));
        let layer = rule.text("layer").map(|layer| format!("on layer {layer}"));
        let condition = [layer.as_deref(), rule.text("condition")].into_iter().flatten().collect::<Vec<_>>().join(", ");
        CustomRule { name: rule.arg(0).unwrap_or_default().to_owned(), condition, least: least.collect() }
    };
    tree.root().children("rule").map(read).collect()
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct NetClass {
    pub name: String,
    pub clearance: Option<f64>,
    pub track: Option<f64>,
    pub via: Option<f64>,
    pub via_drill: Option<f64>,
    pub pair_width: Option<f64>,
    pub pair_gap: Option<f64>,
}

impl Rules {
    pub fn load(project: &Path) -> Result<Self> {
        let text = host::fs::read_to_string(project).with_context(|| format!("cannot read {}", project.display()))?;
        let custom = host::fs::read_to_string(project.with_extension("kicad_dru")).unwrap_or_default();
        Ok(Self { custom: self::custom(&custom), ..Self::parse(&text)? })
    }

    pub fn parse(text: &str) -> Result<Self> {
        let project: Value = serde_json::from_str(text).context("not a KiCad project")?;
        let settings = &project["board"]["design_settings"];
        let rule = |name: &str| settings["rules"][name].as_f64();
        let classes = project["net_settings"]["classes"].as_array().into_iter().flatten().map(|class| NetClass {
            name: class["name"].as_str().unwrap_or_default().to_owned(),
            clearance: class["clearance"].as_f64(),
            track: class["track_width"].as_f64(),
            via: class["via_diameter"].as_f64(),
            via_drill: class["via_drill"].as_f64(),
            pair_width: class["diff_pair_width"].as_f64(),
            pair_gap: class["diff_pair_gap"].as_f64(),
        });
        let word = |value: &Value| value.as_str().unwrap_or_default().to_owned();
        let patterns = project["net_settings"]["netclass_patterns"].as_array().into_iter().flatten();
        let mut patterns: Vec<_> = patterns.map(|entry| (word(&entry["pattern"]), word(&entry["netclass"]))).collect();
        // one class up to KiCad 8, a list from 9 on
        for (net, class) in project["net_settings"]["netclass_assignments"].as_object().into_iter().flatten() {
            let first = class.as_array().and_then(|classes| classes.first()).unwrap_or(class);
            patterns.push((net.clone(), word(first)));
        }
        let severities = settings["rule_severities"].as_object().into_iter().flatten();
        Ok(Self {
            is_known: true,
            min_clearance: rule("min_clearance"),
            min_track: rule("min_track_width"),
            min_via: rule("min_via_diameter"),
            min_ring: rule("min_via_annular_width"),
            min_drill: rule("min_through_hole_diameter"),
            min_microvia: rule("min_microvia_diameter"),
            min_microvia_drill: rule("min_microvia_drill"),
            hole_to_hole: rule("min_hole_to_hole"),
            hole_clearance: rule("min_hole_clearance"),
            edge_clearance: rule("min_copper_edge_clearance"),
            silk_clearance: rule("min_silk_clearance"),
            min_text_height: rule("min_text_height"),
            min_text_thickness: rule("min_text_thickness"),
            classes: classes.collect(),
            patterns,
            ignored: severities.filter(|(_, how)| *how == "ignore").map(|(name, _)| name.clone()).collect(),
            custom: Vec::new(),
        })
    }

    pub fn default_class(&self) -> Option<&NetClass> {
        self.classes.iter().find(|class| class.name == "Default").or(self.classes.first())
    }
}
