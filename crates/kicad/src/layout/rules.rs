//! Design rules and net classes of a project, as `KiCad` checks them.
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
    /// There are rules of its own beside the project (`.kicad_dru`). They are not read.
    pub has_custom_rules: bool,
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
        let has_custom_rules = custom.lines().any(|line| line.trim_start().starts_with("(rule"));
        Ok(Self { has_custom_rules, ..Self::parse(&text)? })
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
            has_custom_rules: false,
        })
    }

    pub fn default_class(&self) -> Option<&NetClass> {
        self.classes.iter().find(|class| class.name == "Default").or(self.classes.first())
    }
}
