//! What is wrong with a board: eight kinds that hold for every board, the parts and nets, one plain sentence and what was
//! measured. A finding says that something is wrong and shows it; the exact mistake and its repair are left to the reader.
use crate::state::{Core, show_amps, show_volts};
use crate::{Curve, Ns, Severity};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A part is not in the library, or only roughly known.
    Library,
    /// A supply is missing, out of the part's range, overloaded, or fed through a signal pin.
    Power,
    /// A voltage, current, power or clock beyond the rating of a pin or part.
    Limits,
    /// An input floats or sits between low and high where it matters.
    Level,
    /// Outputs drive against each other.
    Conflict,
    /// A part is addressed and does not answer, or is never usable: no supply, held in reset, not configured.
    Silent,
    /// What arrives is not what was sent, or cannot be understood: timing, mode, baud rate, malformed data.
    Signal,
    /// A program is missing, cannot run, crashed, hangs or resets again and again.
    Program,
}

impl Kind {
    pub const ALL: [Self; 8] =
        [Self::Library, Self::Power, Self::Limits, Self::Level, Self::Conflict, Self::Silent, Self::Signal, Self::Program];
    pub fn name(self) -> &'static str {
        match self {
            Self::Library => "library",
            Self::Power => "power",
            Self::Limits => "limits",
            Self::Level => "level",
            Self::Conflict => "conflict",
            Self::Silent => "silent",
            Self::Signal => "signal",
            Self::Program => "program",
        }
    }
}

/// Something measured or seen that shows what a finding says.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Evidence {
    /// A net, a pin or a quantity: "+3V3", "U2 pin 5 (SDI)", "address".
    pub what: String,
    /// "2.10 V", "on /MISO", "0x76"
    pub shows: String,
    /// The voltage over time that shows it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub curve: Option<Curve>,
}

/// A sentence and its evidence. A plain string is one without evidence.
#[derive(Debug, Clone, PartialEq)]
pub struct Story {
    pub sentence: String,
    pub evidence: Vec<Evidence>,
}

impl From<String> for Story {
    fn from(sentence: String) -> Self {
        Self { sentence, evidence: Vec::new() }
    }
}
impl From<&str> for Story {
    fn from(sentence: &str) -> Self {
        sentence.to_owned().into()
    }
}

impl Story {
    pub fn new(sentence: impl Into<String>) -> Self {
        sentence.into().into()
    }
    #[must_use]
    pub fn shows(mut self, what: impl Into<String>, shows: impl Into<String>) -> Self {
        self.evidence.push(Evidence { what: what.into(), shows: shows.into(), curve: None });
        self
    }
    /// What an oscilloscope would show there.
    #[must_use]
    pub fn curve(mut self, curve: Curve) -> Self {
        let (low, high) =
            curve.volts.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(low, high), v| (low.min(*v), high.max(*v)));
        let time = curve.step_ns * curve.volts.len() as f64;
        let shows = format!("{low:.1} to {high:.1} V within {time:.0} ns");
        self.evidence.push(Evidence { what: curve.at.clone(), shows, curve: Some(curve) });
        self
    }
    #[must_use]
    pub(crate) fn curves(self, curve: Option<Curve>) -> Self {
        match curve {
            Some(curve) => self.curve(curve),
            None => self,
        }
    }
    /// `None` floats.
    #[must_use]
    pub fn volts(self, what: impl Into<String>, volts: Option<f64>) -> Self {
        self.shows(what, show_volts(volts))
    }
    #[must_use]
    pub fn amps(self, what: impl Into<String>, amps: f64) -> Self {
        self.shows(what, show_amps(amps))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Finding {
    pub kind: Kind,
    pub severity: Severity,
    /// References of the parts it is about.
    pub parts: Vec<String>,
    pub nets: Vec<String>,
    /// Single pins, like "U2 pin 5 (SDI)", when it is about these and not about the whole part.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<String>,
    /// What tells it apart from others of its kind about the same parts and nets, like "clock" or an address. The sentence says it in words.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// One plain sentence for someone holding the board.
    pub message: String,
    pub evidence: Vec<Evidence>,
    pub first_ns: Ns,
    /// When it showed itself the last time.
    pub last_ns: Ns,
    /// It was so until then: something was changed, and it has not come back since. `None` while it is so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub over_ns: Option<Ns>,
    pub count: u64,
    /// Place in the list of the finding that explains this one: a dead supply explains the silent chips behind it.
    pub cause: Option<usize>,
}

impl Finding {
    /// For checks that look at a design without running it.
    pub fn new(severity: Severity, kind: Kind, parts: &[&str], nets: &[&str], story: impl Into<Story>) -> Self {
        let Story { sentence, evidence } = story.into();
        let list = |names: &[&str]| -> Vec<String> { names.iter().map(ToString::to_string).collect() };
        Self {
            kind,
            severity,
            parts: list(parts),
            nets: list(nets),
            pins: Vec::new(),
            about: None,
            message: sentence,
            evidence,
            first_ns: 0,
            last_ns: 0,
            over_ns: None,
            count: 1,
            cause: None,
        }
    }
    /// What is wrong where, in the fewest words: "conflict U1 U3 /SDA", "limits U2 clock".
    pub fn brief(&self) -> String {
        let names = self.parts.iter().chain(&self.nets).chain(&self.about).map(String::as_str);
        std::iter::once(self.kind.name()).chain(names).collect::<Vec<_>>().join(" ")
    }
    /// It is about the same trouble, though perhaps told in other words, or at another pin of the part.
    pub fn is_same(&self, other: &Self) -> bool {
        (self.kind, &self.parts, &self.nets, &self.about) == (other.kind, &other.parts, &other.nets, &other.about)
    }
    /// The sentence and what was measured.
    pub fn text(&self) -> String {
        let shown: Vec<String> = self.evidence.iter().map(|e| format!("{}: {}", e.what, e.shows)).collect();
        if shown.is_empty() { self.message.clone() } else { format!("{} ({})", self.message, shown.join(", ")) }
    }
    /// It is so now, as far as anybody knows.
    pub fn is_open(&self) -> bool {
        self.over_ns.is_none()
    }
    /// The firmware has met something that boardsim cannot do. That says nothing about the board.
    pub fn is_limit(&self) -> bool {
        self.kind == Kind::Library && self.severity == Severity::Info && self.first_ns > 0
    }
    pub fn is_about(&self, name: &str) -> bool {
        self.parts.iter().chain(&self.nets).any(|own| own == name)
    }
}

impl Core {
    /// Sorts what a finding refers to: parts and nets by their names, a pin label ("U2 pin 13 (SCLK)") by its part. Any other word is what
    /// it is about.
    pub(crate) fn finding(&self, severity: Severity, kind: Kind, refs: &[&str], story: Story) -> Finding {
        let is_part = |name: &str| self.part_info.iter().any(|part| part.reference == name);
        let (mut parts, mut nets, mut about): (Vec<&str>, Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new(), Vec::new());
        for name in refs {
            let first = name.split(' ').next().unwrap_or(name);
            let (list, name) = match () {
                () if is_part(name) => (&mut parts, *name),
                () if self.nets.iter().any(|net| net.name == *name) => (&mut nets, *name),
                () if is_part(first) => (&mut parts, first),
                () if name.is_empty() => continue,
                () => (&mut about, *name),
            };
            if !list.contains(&name) {
                list.push(name);
            }
        }
        let mut finding = Finding::new(severity, kind, &parts, &nets, story);
        let is_pin = |name: &&&str| name.split_once(" pin ").is_some_and(|(part, _)| is_part(part));
        finding.about = (!about.is_empty()).then(|| about.join(" "));
        finding.pins = refs.iter().filter(is_pin).map(|name| (*name).to_owned()).collect();
        (finding.first_ns, finding.last_ns) = (self.now, self.now);
        finding
    }
}
