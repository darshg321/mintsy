//! What is wrong with a board: eight kinds that hold for every board, the parts and nets, one plain sentence and what was
//! measured. A finding says that something is wrong and shows it; the exact mistake and its repair are left to the reader.
use crate::state::{Core, show_amps, show_volts};
use crate::{Ns, Severity};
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
        self.evidence.push(Evidence { what: what.into(), shows: shows.into() });
        self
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
    /// One plain sentence for someone holding the board.
    pub message: String,
    pub evidence: Vec<Evidence>,
    pub first_ns: Ns,
    pub count: u64,
    /// Place in the list of the finding that explains this one: a dead supply explains the silent chips behind it.
    pub cause: Option<usize>,
    /// The name it had before there were kinds. It goes when every crate reports by kind.
    pub code: &'static str,
    pub refs: Vec<String>,
}

impl Finding {
    /// For checks that look at a design without running it.
    pub fn new(severity: Severity, topic: impl Into<Topic>, parts: &[&str], nets: &[&str], story: impl Into<Story>) -> Self {
        let (Topic { kind, code }, Story { sentence, evidence }) = (topic.into(), story.into());
        let list = |names: &[&str]| -> Vec<String> { names.iter().map(ToString::to_string).collect() };
        Self {
            kind,
            severity,
            parts: list(parts),
            nets: list(nets),
            message: sentence,
            evidence,
            first_ns: 0,
            count: 1,
            cause: None,
            code,
            refs: [list(parts), list(nets)].concat(),
        }
    }
    /// What is wrong where, in the fewest words: "conflict U1 U3 /SDA".
    pub fn brief(&self) -> String {
        let names = self.parts.iter().chain(&self.nets).map(String::as_str);
        std::iter::once(self.kind.name()).chain(names).collect::<Vec<_>>().join(" ")
    }
    /// The sentence and what was measured.
    pub fn text(&self) -> String {
        let shown: Vec<String> = self.evidence.iter().map(|e| format!("{}: {}", e.what, e.shows)).collect();
        if shown.is_empty() { self.message.clone() } else { format!("{} ({})", self.message, shown.join(", ")) }
    }
    pub fn is_about(&self, name: &str) -> bool {
        self.parts.iter().chain(&self.nets).any(|own| own == name)
    }
}

/// A kind, or one of the names that were in use before there were kinds.
#[derive(Debug, Clone, Copy)]
pub struct Topic {
    kind: Kind,
    code: &'static str,
}

impl From<Kind> for Topic {
    fn from(kind: Kind) -> Self {
        Self { kind, code: kind.name() }
    }
}
impl From<&'static str> for Topic {
    fn from(code: &'static str) -> Self {
        Self { kind: former(code), code }
    }
}

impl Topic {
    pub(crate) fn code(self) -> &'static str {
        self.code
    }
}

impl Core {
    /// Sorts what a finding refers to: parts and nets by their names, a pin label ("U2 pin 13 (SCLK)") by its part.
    pub(crate) fn finding(&self, severity: Severity, topic: Topic, refs: &[&str], story: Story) -> Finding {
        let is_part = |name: &str| self.part_info.iter().any(|part| part.reference == name);
        let (mut parts, mut nets): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
        for name in refs {
            let first = name.split(' ').next().unwrap_or(name);
            let (list, name) = match () {
                () if is_part(name) => (&mut parts, *name),
                () if self.nets.iter().any(|net| net.name == *name) => (&mut nets, *name),
                () if is_part(first) => (&mut parts, first),
                () => continue,
            };
            if !list.contains(&name) {
                list.push(name);
            }
        }
        let mut finding = Finding::new(severity, topic, &parts, &nets, story);
        finding.refs = refs.iter().map(ToString::to_string).collect();
        finding.first_ns = self.now;
        finding
    }
}

/// The kinds of the names that were in use before there were kinds.
fn former(code: &str) -> Kind {
    match code {
        "no-model"
        | "part-data"
        | "part-pins-missing"
        | "symbol-pinout"
        | "imu-not-simulated"
        | "usb-mode-not-simulated"
        | "usb-isochronous"
        | "mcu-unmodelled"
        | "mcu-radio"
        | "mcu-bootloader"
        | "processor-missing"
        | "fpga-unsupported"
        | "fpga-pll-external" => Kind::Library,
        "supply-short"
        | "supply-unconnected"
        | "supply-too-weak"
        | "undervoltage-lockout"
        | "ldo-dropout"
        | "buck-range"
        | "buck-feedback"
        | "buck-low-input"
        | "buck-dropout"
        | "boost-feedback"
        | "boost-input-high"
        | "charger-resistor"
        | "charger-temperature"
        | "usb-cc"
        | "back-powered"
        | "mcu-undervoltage"
        | "mcu-vcap"
        | "mcu-enable-delay"
        | "fuse-tripped"
        | "supply-breaks-down"
        | "display-no-panel-voltage" => Kind::Power,
        "supply-too-high"
        | "mcu-overvoltage"
        | "over-voltage"
        | "over-voltage-weak"
        | "output-overload"
        | "capacitor-voltage"
        | "gate-voltage"
        | "gate-overvoltage"
        | "clamp-conducts"
        | "relay-coil"
        | "overcurrent"
        | "spi-too-fast"
        | "adc-too-fast"
        | "mcu-flash-latency"
        | "mcu-bus-clock"
        | "mcu-pll-vco"
        | "mcu-pll-input"
        | "fpga-pll-range"
        | "analog-input-range"
        | "monitor-overdriven"
        | "dc-through-speaker"
        | "fuse-near-trip"
        | "fuse-voltage"
        | "speaker-overload"
        | "gas-sensor-conditioned-too-long" => Kind::Limits,
        "logic-input-floating"
        | "logic-level"
        | "spi-select-floating"
        | "analog-input-floating"
        | "i2c-address-floating"
        | "baro-address-floating"
        | "imu-address-floating"
        | "osd-reset-floating"
        | "flash-hold-floating"
        | "display-dc-floating"
        | "mcu-boot0-floating"
        | "mcu-enable-floating"
        | "enable-floating"
        | "enable-undefined"
        | "gate-floating"
        | "gate-weak"
        | "transistor-half-on"
        | "i2c-bus-low"
        | "amplifier-enable-floating"
        | "amplifier-input-dc"
        | "charger-enable-floating"
        | "microphone-side-floating"
        | "open-drain-no-pull-up" => Kind::Level,
        "output-conflict"
        | "outputs-joined"
        | "signal-stuck"
        | "spi-contention"
        | "uart-two-transmitters"
        | "uart-collision"
        | "i2c-address-clash"
        | "i2c-push-pull"
        | "copper-short"
        | "imu-reserved-pin"
        | "sound-contention"
        | "do-not-connect" => Kind::Conflict,
        "chip-unpowered"
        | "module-unpowered"
        | "chip-held-in-reset"
        | "chip-not-started"
        | "chip-in-spi-mode"
        | "baro-not-started"
        | "baro-locked-to-spi"
        | "imu-not-started"
        | "osd-not-started"
        | "osd-no-clock"
        | "usb-no-clock"
        | "usb-swapped"
        | "mcu-held-in-reset"
        | "mcu-disabled"
        | "mcu-no-crystal"
        | "supervisor-holds-reset"
        | "card-start"
        | "card-high-capacity"
        | "monitor-no-signal"
        | "monitor-no-sync"
        | "spi-no-clock"
        | "spi-no-mosi"
        | "spi-no-miso"
        | "spi-swapped"
        | "spi-half-duplex"
        | "i2c-swapped"
        | "i2c-no-answer"
        | "dac-muted"
        | "i2s-clock"
        | "i2s-rate"
        | "pdm-clock"
        | "compass-held-in-reset" => Kind::Silent,
        "mcu-lockup"
        | "mcu-empty"
        | "mcu-boot-mode"
        | "mcu-download-mode"
        | "mcu-vdd-spi"
        | "mcu-restart-loop"
        | "mcu-cache-error"
        | "mcu-clock-off"
        | "mcu-reset-held"
        | "mcu-dma-setup"
        | "usb-clock"
        | "usb-fifo-layout"
        | "program-not-loaded"
        | "program-not-stored"
        | "program-unused"
        | "no-processor"
        | "flash-image"
        | "card-contents"
        | "fpga-unknown-switch"
        | "fpga-column-buffer"
        | "fpga-contention"
        | "fpga-pll-delay"
        | "fpga-early-clock"
        | "model-broken"
        | "unstable" => Kind::Program,
        _ => Kind::Signal,
    }
}
