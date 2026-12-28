//! What a maker of boards can do, read from `library/makers/NAME.toml`. The format is described in the README there.
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Deserializer, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Maker {
    pub name: String,
    #[serde(default)]
    pub country: String,
    #[serde(rename = "page")]
    pub pages: Vec<Page>,
    #[serde(rename = "limit")]
    pub limits: Vec<Limit>,
    #[serde(rename = "process", default)]
    pub processes: Vec<Process>,
    #[serde(rename = "assembly", default)]
    pub assembly: Vec<Assembly>,
    pub fiducial: Option<Fiducial>,
    pub spacing: Option<Spacing>,
    #[serde(rename = "stackup", default)]
    pub stackups: Vec<Stackup>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub id: String,
    pub title: String,
    pub url: String,
    /// The day somebody read it.
    pub read: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    pub of: Of,
    #[serde(default)]
    pub when: When,
    pub least: Option<f64>,
    /// Between this and `least` boards are often made at the customer's risk.
    pub risky: Option<f64>,
    pub normal: Option<f64>,
    pub advised: Option<f64>,
    pub most: Option<f64>,
    pub normal_most: Option<f64>,
    pub one_of: Option<Vec<f64>>,
    #[serde(default, alias = "below")]
    pub beyond: Beyond,
    pub page: String,
    pub quote: String,
    /// Where the maker says what he does with a board beyond the limit.
    pub beyond_page: Option<String>,
    #[serde(default)]
    pub beyond_quote: String,
    #[serde(default)]
    pub note: String,
}

/// What the maker does with a board beyond the last limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Beyond {
    /// He does not make it, or what comes out does not work.
    #[default]
    Refused,
    /// He looks at it first: asks, or changes it by himself.
    Asks,
    /// It is made, but not well.
    Poor,
    /// It is chosen in the order; what the board file says does not decide it.
    Order,
}

/// What is limited. Each is measured in one way, described in the README of the makers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Of {
    Layers,
    BoardSideShort,
    BoardSideLong,
    Thickness,
    ThicknessForLayers,
    CopperOuter,
    CopperInner,
    Track,
    Gap,
    SmdGap,
    Edge,
    EdgeScored,
    Drill,
    DrillBare,
    Via,
    HoleRatio,
    RingVia,
    RingPad,
    RingBare,
    SlotPlated,
    SlotBare,
    SlotRatio,
    HolesVia,
    HolesPad,
    #[serde(rename = "holes_per_m2")]
    HolesPerM2,
    HoleCopperVia,
    HoleCopperPad,
    HoleCopperBare,
    CastellatedDrill,
    CastellatedGap,
    MaskWeb,
    MaskTrack,
    SilkLine,
    SilkHeight,
    SilkPad,
    BgaPad,
}

/// When a limit holds. What is left out holds always.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct When {
    pub layers: Option<Range>,
    pub copper: Option<Range>,
    pub side: Option<Position>,
    pub thickness: Option<Range>,
    pub drill: Option<Range>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Position {
    Inner,
    Outer,
}

/// `"2"`, `"1-2"`, `">=4"`, `"<0.3"`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Range {
    low: f64,
    high: f64,
    without_low: bool,
    without_high: bool,
}

impl Range {
    pub fn parse(text: &str) -> Option<Self> {
        let number = |text: &str| text.trim().parse::<f64>().ok();
        let open = |low: f64, high: f64| Self { low, high, without_low: false, without_high: false };
        let text = text.trim();
        Some(if let Some(rest) = text.strip_prefix(">=") {
            open(number(rest)?, f64::INFINITY)
        } else if let Some(rest) = text.strip_prefix("<=") {
            open(f64::NEG_INFINITY, number(rest)?)
        } else if let Some(rest) = text.strip_prefix('>') {
            Self { without_low: true, ..open(number(rest)?, f64::INFINITY) }
        } else if let Some(rest) = text.strip_prefix('<') {
            Self { without_high: true, ..open(f64::NEG_INFINITY, number(rest)?) }
        } else if let Some((low, high)) = text.split_once('-') {
            open(number(low)?, number(high)?)
        } else {
            open(number(text)?, number(text)?)
        })
    }

    pub fn holds(&self, value: f64) -> bool {
        // sizes are written with three digits at most
        const SAME: f64 = 1e-6;
        let above = if self.without_low { value > self.low + SAME } else { value >= self.low - SAME };
        let below = if self.without_high { value < self.high - SAME } else { value <= self.high + SAME };
        above && below
    }
}

impl<'de> Deserialize<'de> for Range {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = String::deserialize(from)?;
        Self::parse(&text).ok_or_else(|| serde::de::Error::custom(format!("'{text}' is no range like \"2\", \"1-2\" or \">=4\"")))
    }
}

/// The board and the place for which a limit is asked.
#[derive(Debug, Clone, Copy, Default)]
pub struct Case {
    pub layers: usize,
    /// Of the layer in question, in ounces.
    pub copper: f64,
    pub is_inner: bool,
    pub thickness: f64,
    /// Of the hole in question.
    pub drill: f64,
}

impl When {
    fn holds(&self, case: &Case) -> bool {
        let fits = |range: Option<Range>, value: f64| range.is_none_or(|range| range.holds(value));
        fits(self.layers, case.layers as f64)
            && fits(self.copper, case.copper)
            && fits(self.thickness, case.thickness)
            && fits(self.drill, case.drill)
            && self.side.is_none_or(|side| (side == Position::Inner) == case.is_inner)
    }
}

/// How something stands to a maker's limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    Fine,
    /// Made without a word, but closer than the maker advises, or within a tenth of the limit.
    Near,
    /// Made, but not well.
    Poor,
    /// Offered in other sizes, and chosen in the order.
    Order,
    /// Beyond what the maker states, but without harm here.
    Passes,
    Extra,
    /// The maker asks first, or changes it by himself.
    Asks,
    /// Less than the maker states, but only a little. Such boards are often made; nobody promises it.
    Risky,
    Refused,
}

/// Makers give the width of what they deliver with ±20 %, so a drawing that is this much below the limit ends up as others do
/// that are at it.
const RESERVE: f64 = 0.2;

/// Rounding in the file must not decide.
const SLACK: f64 = 0.0005;

/// Part of a limit by which a drawing may miss it: of copper, and of holes, edges and rings. Etching varies by a fifth of the width, and a drill
/// or a mill wanders by 0.075 mm and more, so 0.194 mm come out as 0.2 mm do.
const WITHIN: (f64, f64) = (0.05, 0.1);

impl Limit {
    /// How a measured number stands, and the number of the limit that decides it.
    pub fn judge(&self, value: f64) -> (Standing, Option<f64>) {
        let last = match self.beyond {
            Beyond::Refused => Standing::Refused,
            Beyond::Asks => Standing::Asks,
            Beyond::Poor => Standing::Poor,
            Beyond::Order => Standing::Order,
        };
        if let Some(offered) = &self.one_of {
            let nearest = offered.iter().copied().min_by(|a, b| (a - value).abs().total_cmp(&(b - value).abs()));
            // the sheets of a stackup add up to more or less than the thickness it is sold by; makers deliver within a tenth
            let room = |nearest: f64| if self.of == Of::Thickness { (0.1 * nearest).max(0.1) } else { 0.05 * nearest };
            let is_offered = nearest.is_some_and(|nearest| (nearest - value).abs() <= room(nearest) + SLACK);
            // more copper than was asked for does no harm; a board thinner or thicker than all that are offered cannot be ordered
            let is_within =
                offered.iter().any(|own| *own > value) && (self.of != Of::Thickness || offered.iter().any(|own| *own < value));
            let last = if last == Standing::Order && !is_within { Standing::Refused } else { last };
            return (if is_offered { Standing::Fine } else { last }, nearest);
        }
        let under = |limit: Option<f64>| limit.filter(|limit| value < limit - SLACK);
        let over = |limit: Option<f64>| limit.filter(|limit| value > limit + SLACK);
        if let Some(limit) = under(self.least).or(over(self.most)) {
            if value < limit
                && last != Standing::Poor
                && limit - value
                    <= limit * if matches!(self.of, Of::Track | Of::Gap | Of::Drill | Of::Via) { WITHIN.0 } else { WITHIN.1 }
                        + SLACK
            {
                return (Standing::Near, Some(limit));
            }
            let floor = self.risky.filter(|_| value < limit);
            let is_little = floor.map_or((value - limit).abs() <= RESERVE * limit + SLACK, |floor| value >= floor - SLACK);
            let standing = match last {
                Standing::Refused if is_little => Standing::Risky,
                Standing::Asks if floor.is_some() && !is_little => Standing::Refused,
                other => other,
            };
            return (standing, Some(limit));
        }
        if let Some(limit) = under(self.normal).or(over(self.normal_most)) {
            return (Standing::Extra, Some(limit));
        }
        if let Some(limit) = under(self.advised) {
            return (Standing::Near, Some(limit));
        }
        let floor = self.advised.or(self.normal).or(self.least);
        let ceiling = self.normal_most.or(self.most);
        (Standing::Fine, ceiling.or(floor))
    }

    /// Everything from here on is fine. Nothing beyond it needs to be measured exactly.
    pub fn is_fine_from(&self) -> f64 {
        [self.least, self.normal, self.advised].into_iter().flatten().fold(0.0, f64::max)
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Process {
    pub of: Special,
    #[serde(default)]
    pub when: When,
    pub cost: Cost,
    pub least_side: Option<f64>,
    pub least_thickness: Option<f64>,
    pub page: String,
    pub quote: String,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Special {
    ViaInPad,
    BlindVias,
    Castellated,
    PlatedEdge,
    Impedance,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cost {
    /// Part of the usual price.
    None,
    Extra,
    /// Not offered.
    No,
}

/// A service that solders the parts.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assembly {
    pub name: String,
    pub page: String,
    pub layers: [usize; 2],
    pub sides: usize,
    pub thickness: Option<[f64; 2]>,
    pub board_least: [f64; 2],
    pub board_most: [f64; 2],
    pub panel_most: Option<[f64; 2]>,
    /// Imperial size of the smallest chip part: "0402".
    pub smallest_chip: String,
    pub pin_pitch: f64,
    pub bga_pitch: f64,
    #[serde(default)]
    pub castellated: bool,
    #[serde(default)]
    pub blind_vias: bool,
    #[serde(default)]
    pub needs_rails: bool,
    #[serde(default)]
    pub needs_fiducials: bool,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fiducial {
    pub page: String,
    pub copper: f64,
    pub opening: f64,
    pub edge: Option<f64>,
    pub count: usize,
    pub quote: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spacing {
    pub page: String,
    pub quote: String,
    /// Sizes of chips and kinds of packages, the order of rows and columns.
    pub kinds: Vec<String>,
    pub rows: Vec<Vec<f64>>,
}

impl Spacing {
    pub fn between(&self, one: &str, other: &str) -> Option<f64> {
        let index = |kind: &str| self.kinds.iter().position(|own| own == kind);
        self.rows.get(index(one)?)?.get(index(other)?).copied()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stackup {
    pub name: String,
    pub page: String,
    pub layers: usize,
    pub thickness: f64,
    pub copper: Vec<f64>,
    pub dielectrics: Vec<Sheet>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sheet {
    pub mm: f64,
    pub er: f64,
    pub kind: String,
}

impl Maker {
    pub fn parse(text: &str) -> Result<Self> {
        let maker: Self = toml::from_str(text)?;
        let pages: Vec<&str> = maker.pages.iter().map(|page| page.id.as_str()).collect();
        let used = maker.limits.iter().map(|limit| &limit.page).chain(maker.processes.iter().map(|process| &process.page));
        let used = used.chain(maker.limits.iter().filter_map(|limit| limit.beyond_page.as_ref()));
        let used =
            used.chain(maker.assembly.iter().map(|service| &service.page)).chain(maker.stackups.iter().map(|own| &own.page));
        for page in used.chain(maker.fiducial.iter().map(|own| &own.page)).chain(maker.spacing.iter().map(|own| &own.page)) {
            if !pages.contains(&page.as_str()) {
                bail!("there is no [[page]] with the id '{page}'");
            }
        }
        for limit in &maker.limits {
            let numbers = [limit.least, limit.normal, limit.advised, limit.most, limit.normal_most];
            if numbers.iter().all(Option::is_none) && limit.one_of.as_ref().is_none_or(Vec::is_empty) {
                bail!("the limit of {:?} has no number", limit.of);
            }
            let rises = |low: Option<f64>, high: Option<f64>| low.zip(high).is_none_or(|(low, high)| low <= high);
            if !rises(limit.risky, limit.least)
                || !rises(limit.least, limit.normal)
                || !rises(limit.normal, limit.advised)
                || !rises(limit.normal_most, limit.most)
            {
                bail!("the numbers of the limit of {:?} are in the wrong order", limit.of);
            }
        }
        if let Some(spacing) = &maker.spacing
            && spacing.rows.iter().map(Vec::len).chain([spacing.rows.len()]).any(|count| count != spacing.kinds.len())
        {
            bail!("the table of distances between parts must have a row and a column for each kind");
        }
        for stackup in &maker.stackups {
            if stackup.copper.len() != stackup.layers {
                bail!("the stackup '{}' has {} layers and {} of copper", stackup.name, stackup.layers, stackup.copper.len());
            }
        }
        Ok(maker)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = host::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("{} is not right", path.display()))
    }

    /// The first limit that holds in this case.
    pub fn limit(&self, of: Of, case: &Case) -> Option<&Limit> {
        self.limits.iter().find(|limit| limit.of == of && limit.when.holds(case))
    }

    pub fn process(&self, of: Special, case: &Case) -> Option<&Process> {
        self.processes.iter().find(|process| process.of == of && process.when.holds(case))
    }

    /// "JLCPCB, Rigid PCB Capabilities (2026-12-28)".
    pub fn source(&self, page: &str) -> String {
        let page = self.pages.iter().find(|own| own.id == page);
        page.map_or_else(|| self.name.clone(), |page| format!("{}, {} ({})", self.name, page.title, page.read))
    }
}

/// Files of makers in these folders, by the name that commands use. The first folder wins.
pub fn known(folders: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let mut found: Vec<(String, PathBuf)> = Vec::new();
    for folder in folders {
        let files = host::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path());
        let mut files: Vec<PathBuf> = files.filter(|path| path.extension().is_some_and(|end| end == "toml")).collect();
        files.sort();
        for path in files {
            let Some(name) = path.file_stem().and_then(|name| name.to_str()) else { continue };
            if !found.iter().any(|(own, _)| own.eq_ignore_ascii_case(name)) {
                found.push((name.to_owned(), path.clone()));
            }
        }
    }
    found
}

/// The maker of this name, or the one in this file.
pub fn find(name: &str, folders: &[PathBuf]) -> Result<Maker> {
    if Path::new(name).extension().is_some_and(|end| end == "toml") {
        return Maker::load(Path::new(name));
    }
    let known = known(folders);
    let Some((_, path)) = known.iter().find(|(own, _)| own.eq_ignore_ascii_case(name)) else {
        let names: Vec<&str> = known.iter().map(|(name, _)| name.as_str()).collect();
        bail!("no maker '{name}' is known. There are: {}. A file of your own is given by its path", names.join(", "));
    };
    Maker::load(path)
}
