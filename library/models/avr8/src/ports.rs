//! Ports: what the pads do, what they read, and the interrupts of single pins (sections "I/O-Ports" and "External Interrupts").
//!
//! The only code that drives the pads. A unit that takes a pad over (a timer, the USART) is asked here what it wants with it.
use crate::chip::Chip;
use crate::soc::Soc;
use avr::Cycles;
use board::{Fabric, Level, PartId, PinId};

/// Until the library entry says otherwise. Outputs: 0.5 V at 20 mA (DS40002061 figure 30-22 and the like). Pull-ups: 20k to 50k (table
/// 29-1).
const OUTPUT_OHMS: f64 = 25.0;
const PULL_OHMS: f64 = 36e3;

/// What a unit wants on a pad.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Output {
    Low,
    High,
    /// PWM too fast to be made of edges: the average, 0 to 1 of the supply.
    Average(f64),
    /// An input for the unit, whatever DDR says. The pull-up is up to PORT.
    Input,
    /// Open drain and not low: nothing, not even the pull-up.
    Released,
}

impl From<bool> for Output {
    fn from(high: bool) -> Self {
        if high { Self::High } else { Self::Low }
    }
}

/// Signals that units have at a pad.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signal {
    /// Timer and channel.
    Compare(u8, u8),
    /// The same with the opposite signal.
    Inverted(u8, u8),
    /// Counter input and capture input of a timer.
    Count(u8),
    Capture(u8),
    Transmit(u8),
    Receive(u8),
    /// Clock of a USART.
    UsartClock(u8),
    SpiClock,
    SpiOut,
    SpiIn,
    SpiSelect,
    TwiClock,
    TwiData,
    /// Of the USI: DI or SDA, DO, USCK or SCL.
    UsiData,
    UsiOut,
    UsiClock,
    /// Number of the interrupt pin.
    External(u8),
}

/// The names of the datasheets.
impl std::fmt::Display for Signal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let channel = |n: &u8| char::from(b'A' + n);
        match self {
            Self::Compare(timer, n) => write!(f, "OC{timer}{}", channel(n)),
            Self::Inverted(timer, n) => write!(f, "/OC{timer}{}", channel(n)),
            Self::Count(timer) => write!(f, "T{timer}"),
            Self::Capture(timer) => write!(f, "ICP{timer}"),
            Self::Transmit(n) => write!(f, "TXD{n}"),
            Self::Receive(n) => write!(f, "RXD{n}"),
            Self::UsartClock(n) => write!(f, "XCK{n}"),
            Self::SpiClock => f.write_str("SCK"),
            Self::SpiOut => f.write_str("MOSI"),
            Self::SpiIn => f.write_str("MISO"),
            Self::SpiSelect => f.write_str("SS"),
            Self::TwiClock => f.write_str("SCL"),
            Self::TwiData => f.write_str("SDA"),
            Self::UsiData => f.write_str("DI/SDA"),
            Self::UsiOut => f.write_str("DO"),
            Self::UsiClock => f.write_str("USCK/SCL"),
            Self::External(n) => write!(f, "INT{n}"),
        }
    }
}

#[derive(Debug, Clone)]
struct Pad {
    pin: Option<PinId>,
    signals: Vec<Signal>,
    /// Which bit of which PCMSK, and which flag.
    change: Option<(u16, u8, usize)>,
    /// What was put on the wire last, so that a write that changes nothing costs nothing.
    driven: Option<(f64, f64)>,
}

#[derive(Debug)]
pub(crate) struct Port {
    pub letter: char,
    /// Addresses of DDRx, PORTx.
    direction: u16,
    output: u16,
    pads: Vec<Pad>,
    /// Bits with a unit that may take them over.
    shared: u8,
    /// Levels now, those before the last change, and when that was: the program sees a change a cycle later (figure "Synchronization
    /// when Reading an Externally Applied Pin value").
    levels: u8,
    before: u8,
    changed: Cycles,
    /// Digital input buffers that DIDRx switches off, and pads that the oscillator or the reset have.
    off: u8,
    taken: u8,
}

/// INT0 to INT7.
#[derive(Debug, Clone, Copy)]
struct External {
    index: u8,
    /// Register and lowest of the two ISC bits.
    sense: Option<(u16, u8)>,
    source: Option<usize>,
    number: u8,
    place: Option<(usize, u8)>,
}

#[derive(Debug)]
pub(crate) struct Ports {
    pub list: Vec<Port>,
    /// Where each signal is.
    places: Vec<(Signal, (usize, u8))>,
    external: Vec<External>,
    /// PUD: register and mask.
    pull_off: Option<(u16, u8)>,
    /// Digital input disable bits: register, mask, port, pin.
    disable: Vec<(u16, u8, usize, u8)>,
    /// Pads that belong to no port: reset, oscillator, analog.
    system: Vec<PinId>,
    pub vcc: f64,
    pub output_ohms: f64,
    pub pull_ohms: f64,
    /// The pads float: the chip is in reset or has no supply.
    pub floating: bool,
}

fn signal(text: &str) -> Option<Signal> {
    let (unit, what) = text.split_once('.')?;
    let number = |prefix: &str| unit.strip_prefix(prefix)?.parse::<u8>().ok();
    if let Some(n) = number("TC") {
        return match what {
            "OCA" => Some(Signal::Compare(n, 0)),
            "OCB" => Some(Signal::Compare(n, 1)),
            "OCC" | "OCD" => Some(Signal::Compare(n, 2)),
            "_OCA" => Some(Signal::Inverted(n, 0)),
            "_OCB" => Some(Signal::Inverted(n, 1)),
            "_OCD" => Some(Signal::Inverted(n, 2)),
            "T" => Some(Signal::Count(n)),
            "ICP" => Some(Signal::Capture(n)),
            _ => None,
        };
    }
    if let Some(n) = number("USART") {
        return match what {
            "TXD" => Some(Signal::Transmit(n)),
            "RXD" => Some(Signal::Receive(n)),
            "XCK" => Some(Signal::UsartClock(n)),
            _ => None,
        };
    }
    if let Some(n) = what.strip_prefix("INT").and_then(|n| n.parse().ok()) {
        return Some(Signal::External(n));
    }
    match text {
        "SPI.SCK" | "SPI.SCLK" => Some(Signal::SpiClock),
        "SPI.MOSI" => Some(Signal::SpiOut),
        "SPI.MISO" => Some(Signal::SpiIn),
        "SPI.SS" => Some(Signal::SpiSelect),
        "TWI.SCL" => Some(Signal::TwiClock),
        "TWI.SDA" => Some(Signal::TwiData),
        "USI.DI" => Some(Signal::UsiData),
        "USI.DO" => Some(Signal::UsiOut),
        "USI.USCK" => Some(Signal::UsiClock),
        _ => None,
    }
}

impl Ports {
    pub fn new(chip: &Chip, fabric: &Fabric, part: PartId) -> Self {
        let mut letters: Vec<char> =
            chip.pads.iter().filter_map(|pad| Chip::place(&pad.name)).map(|(letter, _)| letter).collect();
        letters.dedup();
        let tiny = chip.register("GIMSK").is_some();
        let list: Vec<Port> = letters
            .iter()
            .map(|&letter| {
                let mut pads = vec![Pad { pin: None, signals: Vec::new(), change: None, driven: None }; 8];
                let mut shared = 0;
                for pad in &chip.pads {
                    let Some((_, n)) = Chip::place(&pad.name).filter(|(l, _)| *l == letter) else { continue };
                    let entry = &mut pads[usize::from(n)];
                    // some modules have a pin of the chip in two places
                    let places = fabric.pins_of(part, &pad.name);
                    entry.pin = places.iter().find(|pin| fabric.net_of(**pin).is_some()).or(places.first()).copied();
                    entry.signals = pad.signals.iter().filter_map(|text| signal(text)).collect();
                    let units = entry
                        .signals
                        .iter()
                        .filter(|s| !matches!(s, Signal::External(_) | Signal::Count(_) | Signal::Capture(_)));
                    shared |= u8::from(units.count() > 0) << n;
                    entry.change = pad.signals.iter().find_map(|text| {
                        let number: u8 = text.strip_prefix("EXINT.PCINT")?.parse().ok()?;
                        let mask = if tiny { chip.address("PCMSK") } else { chip.address(&format!("PCMSK{}", number / 8)) };
                        let interrupt = chip.interrupt(&[format!("PCINT{}", number / 8).as_str()])?;
                        let index = crate::map::sources(chip).iter().position(|source| source.number == interrupt)?;
                        Some((mask, 1 << (number % 8), index))
                    });
                }
                Port {
                    letter,
                    direction: chip.address(&format!("DDR{letter}")),
                    output: chip.address(&format!("PORT{letter}")),
                    pads,
                    shared,
                    levels: 0,
                    before: 0,
                    changed: 0,
                    off: 0,
                    taken: 0,
                }
            })
            .collect();
        let place = |(letter, pin): (char, u8)| Some((letters.iter().position(|l| *l == letter)?, pin));
        let all = crate::map::sources(chip);
        let external = (0..8)
            .filter_map(|n| {
                let interrupt = chip.interrupt(&[format!("INT{n}").as_str()])?;
                let (address, mask) = chip.field(&["EICRA", "EICRB", "MCUCR"], &format!("ISC{n}"))?;
                Some(External {
                    index: n,
                    sense: Some((address, mask.trailing_zeros() as u8)),
                    source: all.iter().position(|source| source.number == interrupt),
                    number: interrupt,
                    place: chip.pad(&format!("EXINT.INT{n}")).and_then(place),
                })
            })
            .collect();
        let disable = chip
            .registers
            .iter()
            .filter(|register| register.name.starts_with("DIDR"))
            .flat_map(|register| {
                let analog = (0..16).map(|n| (format!("ADC{n}D"), format!("ADC.ADC{n}")));
                let comparator = (0..2).map(|n| (format!("AIN{n}D"), format!("AC.AIN{n}")));
                analog.chain(comparator).filter_map(|(bit, signal)| {
                    let (port, pin) = place(chip.pad(&signal)?)?;
                    Some((register.address, register.field(&bit), port, pin)).filter(|(_, mask, ..)| *mask != 0)
                })
            })
            .collect();
        let pads = list.iter().enumerate().flat_map(|(n, port)| (0..).zip(&port.pads).map(move |(bit, pad)| ((n, bit), pad)));
        let places = pads.flat_map(|(place, pad)| pad.signals.iter().map(move |signal| (*signal, place))).collect();
        let own: Vec<PinId> = list.iter().flat_map(|port| port.pads.iter().filter_map(|pad| pad.pin)).collect();
        Self {
            system: fabric.pins(part).map(|(pin, _)| pin).filter(|pin| !own.contains(pin)).collect(),
            list,
            places,
            external,
            pull_off: chip.field(&["MCUCR"], "PUD"),
            disable,
            vcc: 0.0,
            output_ohms: OUTPUT_OHMS,
            pull_ohms: PULL_OHMS,
            floating: true,
        }
    }
    pub fn letters(&self) -> Vec<char> {
        self.list.iter().map(|port| port.letter).collect()
    }
    /// (port, bit) of a pin.
    fn locate(&self, pin: PinId) -> Option<(usize, u8)> {
        self.list.iter().enumerate().find_map(|(n, port)| Some((n, port.pads.iter().position(|pad| pad.pin == Some(pin))? as u8)))
    }
    /// The pad with this signal.
    pub fn find(&self, signal: Signal) -> Option<(usize, u8)> {
        self.places.iter().find(|(known, _)| *known == signal).map(|(_, place)| *place)
    }
    pub fn pin(&self, (port, bit): (usize, u8)) -> Option<PinId> {
        self.list[port].pads[usize::from(bit)].pin
    }
    pub fn pin_with(&self, signal: Signal) -> Option<PinId> {
        self.find(signal).and_then(|place| self.pin(place))
    }
    /// All pads that are on ports.
    pub fn pins(&self) -> Vec<PinId> {
        self.list.iter().flat_map(|port| port.pads.iter().filter_map(|pad| pad.pin)).collect()
    }
    pub fn is_system(&self, pin: PinId) -> bool {
        self.system.contains(&pin) || self.locate(pin).is_some_and(|(port, bit)| self.list[port].taken >> bit & 1 != 0)
    }
    /// The oscillator or the reset has this pad: it is no pin of a port.
    pub fn take(&mut self, (letter, bit): (char, u8), taken: bool) {
        if let Some(port) = self.list.iter_mut().find(|port| port.letter == letter) {
            port.taken = port.taken & !(1 << bit) | u8::from(taken) << bit;
        }
    }
    pub fn level_of(&self, (port, bit): (usize, u8)) -> bool {
        self.list[port].levels >> bit & 1 != 0
    }
}

impl Soc {
    fn is_output(&self, port: usize, bit: u8) -> bool {
        self.reg(self.ports.list[port].direction) >> bit & 1 != 0
    }
    /// Whether the unit with this signal finds its pad set to output.
    pub fn signal_is_output(&self, signal: Signal) -> bool {
        self.ports.find(signal).is_some_and(|(port, bit)| self.is_output(port, bit))
    }

    /// What a pad does to its wire: volts and ohms, `None` when it floats.
    fn pad_drive(&self, port: usize, bit: u8) -> Option<(f64, f64)> {
        let p = &self.ports.list[port];
        if self.ports.floating || p.taken >> bit & 1 != 0 {
            return None;
        }
        let high = self.reg(p.output) >> bit & 1 != 0;
        let mut output = if self.is_output(port, bit) { Output::from(high) } else { Output::Input };
        if p.shared >> bit & 1 != 0 {
            for signal in &p.pads[usize::from(bit)].signals {
                if let Some(wanted) = self.signal_output(*signal, self.is_output(port, bit), high) {
                    output = wanted;
                    break;
                }
            }
        }
        let ohms = self.ports.output_ohms;
        match output {
            Output::Low => Some((0.0, ohms)),
            Output::High => Some((self.ports.vcc, ohms)),
            Output::Average(share) => Some((self.ports.vcc * share, ohms)),
            Output::Released => None,
            Output::Input => {
                let allowed = self.ports.pull_off.is_none_or(|(address, mask)| self.reg(address) & mask == 0);
                (high && allowed).then_some((self.ports.vcc, self.ports.pull_ohms))
            }
        }
    }
    /// What a unit wants with its pad right now, `None` if it is not using it. `output`: DDR makes it one, and
    /// `high` is its bit in PORT.
    fn signal_output(&self, signal: Signal, output: bool, high: bool) -> Option<Output> {
        match signal {
            Signal::Compare(timer, channel) => self.timer_output(timer, channel, false).filter(|_| output),
            Signal::Inverted(timer, channel) => self.timer_output(timer, channel, true).filter(|_| output),
            Signal::Transmit(n) => self.usart_output(n),
            Signal::Receive(n) => self.usart_receives(n).then_some(Output::Input),
            Signal::UsartClock(_) | Signal::Count(_) | Signal::Capture(_) | Signal::External(_) => None,
            Signal::SpiClock | Signal::SpiOut | Signal::SpiIn | Signal::SpiSelect => self.spi_output(signal, output),
            Signal::UsiData | Signal::UsiOut | Signal::UsiClock => self.usi_output(signal, output, high),
            Signal::TwiClock | Signal::TwiData => self.twi_is_on().then_some(Output::Input),
        }
    }

    pub fn pad_apply(&mut self, port: usize, bit: u8) {
        let drive = self.pad_drive(port, bit);
        let pad = &mut self.ports.list[port].pads[usize::from(bit)];
        let Some(pin) = pad.pin.filter(|_| pad.driven != drive) else { return };
        pad.driven = drive;
        self.fabric.advance_to(self.clock.ns(self.now));
        match drive {
            Some((volts, ohms)) => self.fabric.drive(pin, volts, ohms),
            None => self.fabric.release(pin),
        }
    }
    /// DDR or PORT was written. Afterwards the levels are those that the pads have now.
    pub fn port_apply(&mut self, port: usize) {
        (0..8).for_each(|bit| self.pad_apply(port, bit));
        self.pump();
    }
    pub fn ports_apply(&mut self) {
        for port in 0..self.ports.list.len() {
            (0..8).for_each(|bit| self.pad_apply(port, bit));
        }
        self.pump();
    }
    /// A unit has changed its mind about the pad with this signal.
    pub fn signal_apply(&mut self, signal: Signal) {
        if let Some((port, bit)) = self.ports.find(signal) {
            self.pad_apply(port, bit);
            self.pump();
        }
    }
    pub fn set_vcc(&mut self, vcc: f64) {
        if (vcc - self.ports.vcc).abs() > 0.01 {
            self.ports.vcc = vcc;
            for pin in self.ports.pins() {
                // VIL and VIH as shares of the supply, DS40002061 table 29-1
                self.fabric.set_thresholds(pin, 0.3 * vcc, 0.6 * vcc);
            }
            self.ports_apply();
        }
    }
    /// What the pads read right now, taken over without edges: after a reset and at power-on.
    pub fn ports_look(&mut self) {
        for n in 0..self.ports.list.len() {
            let mut levels = self.ports.list[n].levels;
            for bit in 0..8 {
                let level = self.ports.pin((n, bit)).map_or(Level::Low, |pin| self.fabric.level(pin));
                if level != Level::Floating {
                    levels = levels & !(1 << bit) | u8::from(level == Level::High) << bit;
                }
            }
            (self.ports.list[n].levels, self.ports.list[n].before) = (levels, levels);
        }
    }

    // ---- registers ---------------------------------------------------------------------------------------
    pub fn port_read(&self, port: usize) -> u8 {
        let p = &self.ports.list[port];
        // out, nop, in: a change shows at the second instruction after it
        let levels = if self.now < p.changed + 1 { p.before } else { p.levels };
        let exist =
            (0..8).filter(|n| !p.pads[*n].signals.is_empty() || p.pads[*n].pin.is_some()).fold(0, |mask, n| mask | 1 << n);
        levels & !p.off & !p.taken & exist
    }
    pub fn port_is_settled(&self, port: usize, now: Cycles) -> bool {
        now > self.ports.list[port].changed + 1
    }
    /// Writing ones to PINx toggles bits of PORTx.
    pub fn port_toggle(&mut self, port: usize, ones: u8) {
        let output = self.ports.list[port].output;
        self.set_reg(output, self.reg(output) ^ ones);
        self.port_apply(port);
    }
    /// DIDRx was written.
    pub fn ports_digital(&mut self) {
        self.ports.list.iter_mut().for_each(|port| port.off = 0);
        for n in 0..self.ports.disable.len() {
            let (address, mask, port, bit) = self.ports.disable[n];
            self.ports.list[port].off |= u8::from(self.reg(address) & mask != 0) << bit;
        }
    }

    // ---- edges -------------------------------------------------------------------------------------------
    pub fn pin_level(&mut self, pin: PinId, level: Level) {
        let Some((n, bit)) = self.ports.locate(pin) else {
            self.stop = true; // reset or supply: `machine` looks at it
            return;
        };
        if self.ports.list[n].taken >> bit & 1 != 0 {
            self.stop = true;
            return;
        }
        let high = match level {
            Level::High => true,
            Level::Low => false,
            Level::Floating => return, // a Schmitt trigger keeps what it had
        };
        let port = &mut self.ports.list[n];
        if (port.levels >> bit & 1 != 0) == high {
            return;
        }
        if port.changed != self.now {
            port.before = port.levels;
        }
        port.changed = self.now;
        port.levels ^= 1 << bit;
        if port.off >> bit & 1 != 0 {
            return;
        }
        let change = port.pads[usize::from(bit)].change;
        if let Some((mask, bit, source)) = change
            && self.reg(mask) & bit != 0
        {
            self.raise(Some(source));
        }
        for index in 0..self.ports.list[n].pads[usize::from(bit)].signals.len() {
            match self.ports.list[n].pads[usize::from(bit)].signals[index] {
                Signal::External(number) => self.external_edge(number, high),
                Signal::Count(timer) => self.timer_edge(timer, high),
                Signal::Capture(timer) => self.timer_capture(timer, high),
                Signal::SpiSelect => self.spi_selected(high),
                Signal::SpiClock => self.spi_clocked(high),
                Signal::UsiClock => self.usi_clocked(high),
                Signal::UsiData => self.usi_data_edge(high),
                _ => {}
            }
        }
    }
    fn external_mode(&self, external: &External) -> u8 {
        external.sense.map_or(0, |(address, shift)| self.reg(address) >> shift & 3)
    }
    fn external_edge(&mut self, number: u8, high: bool) {
        let Some(external) = self.ports.external.iter().copied().find(|external| external.index == number) else { return };
        match self.external_mode(&external) {
            0 => self.ports_enable(),
            1 => self.raise(external.source),
            2 if !high => self.raise(external.source),
            3 if high => self.raise(external.source),
            _ => {}
        }
    }
    /// Interrupts that last as long as their pin is low have no flag.
    pub fn ports_enable(&mut self) {
        for n in 0..self.ports.external.len() {
            let external = self.ports.external[n];
            if self.external_mode(&external) == 0 {
                let low = external.place.is_some_and(|place| !self.ports.level_of(place));
                let enabled = external.source.is_some_and(|source| self.is_enabled(source));
                self.set_line(external.number, low && enabled && !self.ports.floating);
            } else if let Some(source) = external.source {
                self.refresh_source(source);
            }
        }
    }

    /// `{pad: what it does}` of every pad that is more than an input.
    pub fn describe_pads(&self) -> serde_json::Value {
        let mut pins = serde_json::Map::new();
        for port in &self.ports.list {
            for bit in 0..8_u8 {
                let pad = &port.pads[usize::from(bit)];
                let output = self.reg(port.direction) >> bit & 1 != 0;
                let unit = pad.signals.iter().find(|signal| self.signal_output(**signal, output, true).is_some());
                let text = match unit {
                    Some(signal) => signal.to_string(),
                    None if output => "output".to_owned(),
                    None if self.reg(port.output) >> bit & 1 != 0 => "input with pull-up".to_owned(),
                    None => continue,
                };
                if pad.pin.is_some() && port.taken >> bit & 1 == 0 {
                    pins.insert(format!("P{}{bit}", port.letter), text.into());
                }
            }
        }
        pins.into()
    }
}
