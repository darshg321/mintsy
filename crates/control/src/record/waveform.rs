//! Turns board trace events into what a logic analyser would show: edges per net, plus the decoded bytes.
//!
//! The board moves SPI, I2C and UART traffic as whole bytes. The bits are drawn here, so that `PulseView` can
//! decode the VCD file like a real capture. When each byte is over is real. How fast its bits went is not
//! recorded, so SPI bytes share the time the chip was selected, up to 10 MHz.
use board::{BoardSpec, Clock, I2cKind, Level, Ns, SerialByte, TraceEvent};
use std::collections::{BTreeMap, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edge {
    pub ns: Ns,
    pub net: usize,
    pub level: Level,
}

/// A decoded byte, drawn on the net that carried it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub net: usize,
    pub start: Ns,
    pub end: Ns,
    pub text: String,
}

#[derive(Debug, Default)]
pub struct Waves {
    pub edges: Vec<Edge>,
    pub notes: Vec<Note>,
}

/// An SPI chip. A DMA block arrives as many bytes at the moment it is complete.
#[derive(Debug)]
struct Spi {
    select: Option<usize>,
    clock: Option<usize>,
    to_chip: Option<usize>,
    from_chip: Option<usize>,
    /// Nothing may be drawn before this: the chip was selected, or the last byte ended.
    free_from: Ns,
    /// MOSI and MISO of the bytes that ended at `block_ns`.
    block: Vec<(u8, u8)>,
    block_ns: Ns,
}

/// An I2C bus, and the byte that waits for the next one to show its length.
#[derive(Debug)]
struct I2c {
    clock: usize,
    data: usize,
    byte_ns: Ns,
    pending: Option<(Ns, I2cByte)>,
}
#[derive(Debug, Clone, Copy)]
struct I2cByte {
    kind: I2cKind,
    value: u8,
    answered: bool,
}

/// 8 bits at 10 MHz.
const SPI_BYTE_NS: Ns = 800;
/// Edges drawn of a clock that runs by itself. After that its wire is drawn as undefined: a minute of 30 MHz would be
/// a file of 30 GB.
const CLOCK_EDGES: u64 = 200_000;
/// 9 bits at 400 kHz.
const I2C_BYTE_NS: Ns = 22_500;

pub struct Decoder {
    /// By part index.
    spi: BTreeMap<usize, Spi>,
    /// Bus of each I2C part.
    i2c: HashMap<usize, usize>,
    i2c_buses: Vec<I2c>,
    levels: Vec<Level>,
    /// End of the last character drawn on each net.
    serial_end: HashMap<usize, Ns>,
    /// Running clocks by net, the number of their next edge and that of the last one to draw.
    clocks: BTreeMap<usize, (Clock, u64, u64)>,
    pub waves: Waves,
}

impl Decoder {
    pub fn new(spec: &BoardSpec, levels: Vec<Level>) -> Self {
        let nets: HashMap<&str, usize> = spec.nets.iter().enumerate().map(|(i, n)| (n.as_str(), i)).collect();
        let mut decoder = Self {
            spi: BTreeMap::new(),
            i2c: HashMap::new(),
            i2c_buses: Vec::new(),
            levels,
            serial_end: HashMap::new(),
            clocks: BTreeMap::new(),
            waves: Waves::default(),
        };
        for (index, part) in spec.parts.iter().enumerate().filter(|(_, p)| !spec.processors.contains(&p.reference)) {
            let net = |names: &[&str]| {
                let pin = part.pins.iter().find(|p| names.contains(&p.name.as_str()) && p.net.is_some())?;
                nets.get(pin.net.as_deref()?).copied()
            };
            let clock = net(&["SCLK", "SCK", "CLK"]);
            if clock.is_some() {
                let chip = Spi {
                    select: net(&["CS", "CSB"]),
                    clock,
                    to_chip: net(&["SDI", "DI", "SDIN", "MOSI"]),
                    from_chip: net(&["SDO", "DO", "SDOUT", "MISO"]),
                    free_from: 0,
                    block: Vec::new(),
                    block_ns: 0,
                };
                decoder.spi.insert(index, chip);
            }
            if let (Some(clock), Some(data)) = (net(&["SCL"]), net(&["SDA"])) {
                let known = decoder.i2c_buses.iter().position(|b| (b.clock, b.data) == (clock, data));
                let bus = known.unwrap_or_else(|| {
                    decoder.i2c_buses.push(I2c { clock, data, byte_ns: I2C_BYTE_NS, pending: None });
                    decoder.i2c_buses.len() - 1
                });
                decoder.i2c.insert(index, bus);
            }
        }
        decoder
    }

    pub fn feed(&mut self, event: &TraceEvent) {
        match event {
            TraceEvent::Level { ns, net, level } => {
                let net = net.0 as usize;
                for chip in self.spi.values_mut().filter(|c| c.select == Some(net)) {
                    chip.draw(&self.levels, &mut self.waves);
                    chip.free_from = chip.free_from.max(*ns);
                }
                if let Some(known) = self.levels.get_mut(net) {
                    *known = *level;
                }
                self.waves.edges.push(Edge { ns: *ns, net, level: *level });
            }
            TraceEvent::Spi { ns, part, mosi, miso } => {
                if let Some(chip) = self.spi.get_mut(&(part.0 as usize)) {
                    if chip.block_ns != *ns {
                        chip.draw(&self.levels, &mut self.waves);
                    }
                    chip.block_ns = *ns;
                    chip.block.push((*mosi, *miso));
                }
            }
            TraceEvent::I2c { ns, part, kind, byte } => {
                // An address nobody answered names no part: draw it when there is no doubt which bus it was.
                let index = part.and_then(|p| self.i2c.get(&(p.0 as usize)).copied());
                let index = index.or((self.i2c_buses.len() == 1).then_some(0));
                if let Some(bus) = index.and_then(|i| self.i2c_buses.get_mut(i)) {
                    let byte = I2cByte { kind: *kind, value: *byte, answered: part.is_some() };
                    bus.advance(Some((*ns, byte)), &mut self.waves);
                }
            }
            TraceEvent::Serial { ns, net, byte } => {
                let net = net.0 as usize;
                // The board hands a character over when its last bit is out.
                let start = ns.saturating_sub(byte.duration()).max(self.serial_end.get(&net).copied().unwrap_or(0));
                let end = draw_serial(*byte, net, start, &mut self.waves);
                self.serial_end.insert(net, end);
            }
            TraceEvent::Wave { net, wave, .. } => {
                let net = net.0 as usize;
                let edges = wave.edges.iter().map(|(at, high)| Edge { ns: wave.start + Ns::from(*at), net, level: logic(*high) });
                self.waves.edges.extend(edges);
                self.waves.edges.push(Edge { ns: wave.start + wave.length, net, level: logic(wave.idle_high) });
            }
            TraceEvent::Clock { ns, net, clock } => {
                let net = net.0 as usize;
                self.draw_running(ns.saturating_sub(1));
                self.clocks.remove(&net);
                if let Some(clock) = clock {
                    let text = format!("{:.3} MHz", clock.hz() / 1e6);
                    self.waves.notes.push(Note { net, start: clock.start, end: clock.edge(16), text });
                    self.waves.edges.push(Edge { ns: *ns, net, level: logic(clock.level_at(*ns)) });
                    let next = clock.edges_until(*ns);
                    self.clocks.insert(net, (*clock, next, next + CLOCK_EDGES));
                }
            }
        }
    }

    fn draw_running(&mut self, until: Ns) {
        for (net, (clock, next, last)) in &mut self.clocks {
            while next < last && clock.edge(*next) <= until {
                let ns = clock.edge(*next);
                *next += 1;
                let level = if next == last { Level::Floating } else { logic(clock.level_at(ns)) };
                self.waves.edges.push(Edge { ns, net: *net, level });
            }
        }
    }

    /// Draws what is complete when the recording has reached `now`.
    pub fn flush(&mut self, now: Ns) {
        self.draw_running(now);
        for chip in self.spi.values_mut().filter(|c| c.block_ns < now) {
            chip.draw(&self.levels, &mut self.waves);
        }
        for bus in &mut self.i2c_buses {
            if bus.pending.is_some_and(|(ns, _)| ns.saturating_add(bus.byte_ns) <= now) {
                bus.advance(None, &mut self.waves);
            }
        }
    }
}

impl Spi {
    /// Draws the waiting bytes back to back, the last one ending at `block_ns`.
    fn draw(&mut self, levels: &[Level], waves: &mut Waves) {
        let bytes = std::mem::take(&mut self.block);
        if bytes.is_empty() {
            return;
        }
        let room = self.block_ns.saturating_sub(self.free_from);
        let length = (room / bytes.len() as Ns).clamp(16, SPI_BYTE_NS);
        let first = self.block_ns.saturating_sub(length * bytes.len() as Ns);
        for (index, (mosi, miso)) in bytes.into_iter().enumerate() {
            let start = first + index as Ns * length;
            let lines = [(self.to_chip, mosi), (self.from_chip, miso)];
            for (net, value) in lines {
                let Some(net) = net else { continue };
                draw_bits(net, u16::from(value), 8, start, length, waves);
                waves.notes.push(Note { net, start, end: start + length, text: format!("{value:02X}") });
            }
            if let Some(clock) = self.clock {
                draw_clock(clock, 8, start, length, waves);
            }
        }
        // Back to what the solver says about the resting lines.
        for net in [self.to_chip, self.from_chip, self.clock].into_iter().flatten() {
            let level = levels.get(net).copied().unwrap_or(Level::Floating);
            waves.edges.push(Edge { ns: self.block_ns, net, level });
        }
        self.free_from = self.block_ns;
    }
}

impl I2c {
    /// Draws the waiting byte now that the time until the next one is known.
    fn advance(&mut self, next: Option<(Ns, I2cByte)>, waves: &mut Waves) {
        let Some((start, byte)) = std::mem::replace(&mut self.pending, next) else { return };
        if let Some((now, _)) = next {
            let gap = now.saturating_sub(start);
            if gap > 0 {
                self.byte_ns = self.byte_ns.min(gap);
            }
        }
        let length = self.byte_ns.max(40);
        let step = length / 20;
        let mut edge = |ns, net, high| waves.edges.push(Edge { ns, net, level: logic(high) });
        // Data moves while the clock is high only for start and stop.
        if byte.kind == I2cKind::Stop {
            edge(start, self.data, false);
            edge(start + step, self.clock, true);
            edge(start + 2 * step, self.data, true);
            return;
        }
        let mut begin = start;
        if byte.kind == I2cKind::Start {
            edge(start, self.data, true);
            edge(start, self.clock, true);
            edge(start + step, self.data, false);
            begin += 2 * step;
        }
        // The ninth bit is the acknowledge: low when somebody answered.
        let bits = u16::from(byte.value) << 1 | u16::from(!byte.answered);
        draw_bits(self.data, bits, 9, begin, 18 * step, waves);
        draw_clock(self.clock, 9, begin, 18 * step, waves);
        waves.edges.push(Edge { ns: begin + 18 * step, net: self.clock, level: Level::Low });
        let text = if byte.kind == I2cKind::Start {
            let direction = if byte.value & 1 == 1 { "R" } else { "W" };
            format!("{direction} {:02X}{}", byte.value >> 1, if byte.answered { "" } else { " no answer" })
        } else {
            format!("{:02X}", byte.value)
        };
        waves.notes.push(Note { net: self.data, start, end: start + length, text });
    }
}

/// Highest bit first, each held for its share of `length`.
fn draw_bits(net: usize, value: u16, count: u32, start: Ns, length: Ns, waves: &mut Waves) {
    let edges = (0..count).map(|bit| Edge {
        ns: start + Ns::from(bit) * length / Ns::from(count),
        net,
        level: logic(value >> (count - 1 - bit) & 1 == 1),
    });
    waves.edges.extend(edges);
}

/// Rises in the middle of each bit and is still high when the last one ends. The caller brings it to rest: a
/// bus in SPI mode 3 rests high, and one more fall and rise would look like another bit.
fn draw_clock(net: usize, count: u32, start: Ns, length: Ns, waves: &mut Waves) {
    for half in 0..count * 2 {
        let ns = start + Ns::from(half) * length / Ns::from(count * 2);
        waves.edges.push(Edge { ns, net, level: logic(half % 2 == 1) });
    }
}

/// Start bit, eight data bits from the lowest, parity and stop bits. Returns when the character ends.
fn draw_serial(byte: SerialByte, net: usize, start: Ns, waves: &mut Waves) -> Ns {
    let mut bits = vec![false];
    bits.extend((0..8).map(|bit| byte.value >> bit & 1 == 1));
    if byte.even_parity {
        bits.push(byte.value.count_ones() % 2 == 1);
    }
    bits.extend(vec![true; if byte.two_stop_bits { 2 } else { 1 }]);
    let at = |bit: usize| start + bit as Ns * 1_000_000_000 / Ns::from(byte.baud.max(1));
    let mut last = true;
    for (index, bit) in bits.iter().enumerate() {
        if *bit != last {
            waves.edges.push(Edge { ns: at(index), net, level: logic(*bit != byte.inverted) });
            last = *bit;
        }
    }
    let text = match byte.value {
        printable @ 0x21..=0x7E => format!("{printable:02X} {}", printable as char),
        value => format!("{value:02X}"),
    };
    waves.notes.push(Note { net, start, end: at(bits.len()), text });
    at(bits.len())
}

fn logic(high: bool) -> Level {
    if high { Level::High } else { Level::Low }
}

#[cfg(test)]
mod tests {
    use super::*;
    use board::{NetId, PartId, PartSpec, PinSpec, Wave};
    use std::rc::Rc;

    fn spec() -> BoardSpec {
        let pin = |name: &str, net: &str| PinSpec { number: name.into(), name: name.into(), net: Some(net.into()) };
        let part = |reference: &str, pins: Vec<PinSpec>| PartSpec { reference: reference.into(), pins, ..PartSpec::default() };
        BoardSpec {
            processors: vec!["U4".into()],
            nets: ["SCK", "MOSI", "MISO", "SCL", "SDA", "TX", "CS"].map(String::from).to_vec(),
            parts: vec![
                part("U4", vec![]),
                part("U2", vec![pin("SCLK", "SCK"), pin("SDI", "MOSI"), pin("SDO", "MISO"), pin("CS", "CS")]),
                part("MAG1", vec![pin("SCL", "SCL"), pin("SDA", "SDA")]),
            ],
            ..BoardSpec::default()
        }
    }

    /// Samples a net on every rising clock edge, as a protocol decoder does.
    fn sample(waves: &Waves, clock: usize, data: usize) -> Vec<bool> {
        let mut edges = waves.edges.clone();
        edges.sort_by_key(|e| e.ns);
        let (mut value, mut bits) = (false, Vec::new());
        let first = edges.iter().find(|e| e.net == clock).map(|e| e.level == Level::High);
        // The line rests at the opposite of its first edge.
        let mut clock_high = !first.unwrap_or(false);
        for edge in edges {
            let high = edge.level == Level::High;
            if edge.net == data {
                value = high;
            } else if edge.net == clock {
                if high && !clock_high {
                    bits.push(value);
                }
                clock_high = high;
            }
        }
        bits
    }
    fn byte(bits: &[bool]) -> u8 {
        bits.iter().fold(0, |value, bit| value << 1 | u8::from(*bit))
    }

    #[test]
    fn spi_bytes_become_clocked_bits() {
        let mut decoder = Decoder::new(&spec(), vec![Level::Low; 7]);
        decoder.feed(&TraceEvent::Level { ns: 1000, net: NetId(6), level: Level::Low });
        for (mosi, miso) in [(0xF5, 0x00), (0x00, 0x47)] {
            decoder.feed(&TraceEvent::Spi { ns: 1800, part: PartId(1), mosi, miso }); // one DMA block
        }
        decoder.feed(&TraceEvent::Level { ns: 1900, net: NetId(6), level: Level::High });
        let (mosi, miso) = (sample(&decoder.waves, 0, 1), sample(&decoder.waves, 0, 2));
        assert_eq!((byte(&mosi[..8]), byte(&mosi[8..16]), mosi.len()), (0xF5, 0x00, 16));
        assert_eq!((byte(&miso[..8]), byte(&miso[8..])), (0x00, 0x47));
        let notes: Vec<_> =
            decoder.waves.notes.iter().filter(|n| n.net == 2).map(|n| (n.start, n.end, n.text.as_str())).collect();
        assert_eq!(notes, [(1000, 1400, "00"), (1400, 1800, "47")], "the block fills the time since the select");
    }

    #[test]
    fn a_clock_that_rests_high_adds_no_edge() {
        // SPI mode 3, as Betaflight uses for the gyro: two single bytes, each with its own pause after it.
        let mut decoder = Decoder::new(&spec(), vec![Level::High; 7]);
        decoder.feed(&TraceEvent::Level { ns: 1000, net: NetId(6), level: Level::Low });
        decoder.feed(&TraceEvent::Spi { ns: 3000, part: PartId(1), mosi: 0xF5, miso: 0xFF });
        decoder.feed(&TraceEvent::Spi { ns: 6000, part: PartId(1), mosi: 0xFF, miso: 0x47 });
        decoder.flush(10_000);
        let bits = sample(&decoder.waves, 0, 2);
        assert_eq!((bits.len(), byte(&bits[bits.len() - 8..])), (16, 0x47));
    }

    #[test]
    fn single_spi_bytes_are_not_stretched() {
        let mut decoder = Decoder::new(&spec(), vec![Level::Low; 7]);
        decoder.feed(&TraceEvent::Spi { ns: 1_000_000, part: PartId(1), mosi: 1, miso: 2 });
        decoder.flush(1_000_000);
        assert!(decoder.waves.notes.is_empty(), "more bytes may follow at the same moment");
        decoder.flush(1_000_001);
        assert_eq!((decoder.waves.notes[0].start, decoder.waves.notes[0].end), (999_200, 1_000_000));
    }

    #[test]
    fn i2c_address_and_acknowledge() {
        let mut decoder = Decoder::new(&spec(), vec![Level::High; 7]);
        let event = |ns, part, kind, byte| TraceEvent::I2c { ns, part, kind, byte };
        decoder.feed(&event(0, Some(PartId(2)), I2cKind::Start, 0x1A));
        decoder.feed(&event(30_000, None, I2cKind::Start, 0x58));
        decoder.feed(&event(60_000, None, I2cKind::Stop, 0));
        decoder.flush(1_000_000);
        let texts: Vec<&str> = decoder.waves.notes.iter().map(|n| n.text.as_str()).collect();
        assert_eq!(texts, ["W 0D", "W 2C no answer"]);
        let bits = sample(&decoder.waves, 3, 4);
        // Every start condition raises the clock once more before the address.
        let first = bits.len() - 9 - 1 - 9 - 1;
        assert_eq!(byte(&bits[first..first + 8]), 0x1A);
        assert!(!bits[first + 8], "acknowledged");
    }

    #[test]
    fn serial_characters_have_start_and_stop_bits() {
        let mut decoder = Decoder::new(&spec(), vec![Level::High; 7]);
        decoder.feed(&TraceEvent::Serial { ns: 15_000, net: NetId(5), byte: SerialByte::new(b'U', 1_000_000) });
        // 0x55 alternates, so every bit is an edge: start, eight data bits, stop.
        assert_eq!(decoder.waves.edges.len(), 10);
        assert_eq!(decoder.waves.edges[0], Edge { ns: 5000, net: 5, level: Level::Low });
        assert_eq!(decoder.waves.edges[9], Edge { ns: 14_000, net: 5, level: Level::High });
        assert_eq!(decoder.waves.notes[0], Note { net: 5, start: 5000, end: 15_000, text: "55 U".into() });
    }

    #[test]
    fn waves_expand_to_edges() {
        let mut decoder = Decoder::new(&spec(), vec![Level::Low; 7]);
        let wave = Rc::new(Wave { start: 100, length: 50, idle_high: false, edges: vec![(0, true), (20, false)] });
        decoder.feed(&TraceEvent::Wave { ns: 100, net: NetId(5), wave });
        assert_eq!(decoder.waves.edges.iter().map(|e| e.ns).collect::<Vec<_>>(), [100, 120, 150]);
    }

    #[test]
    fn a_running_clock_is_drawn_until_it_ends_or_gets_too_long() {
        let clock = Clock { start: 1000, rising: true, hertz: 1_000_000, divider: 1 };
        let mut decoder = Decoder::new(&spec(), vec![Level::Low; 7]);
        decoder.feed(&TraceEvent::Clock { ns: 1000, net: NetId(0), clock: Some(clock) });
        decoder.flush(3200);
        decoder.feed(&TraceEvent::Clock { ns: 4100, net: NetId(0), clock: None });
        decoder.flush(9000);
        let edges: Vec<_> = decoder.waves.edges.iter().map(|e| (e.ns, e.level == Level::High)).collect();
        let half = |n: u64| (1000 + n * 500, n % 2 == 0);
        assert_eq!(edges, (0..7).map(half).collect::<Vec<_>>());
        assert_eq!(decoder.waves.notes[0].text, "1.000 MHz");
        decoder.waves = Waves::default();
        decoder.feed(&TraceEvent::Clock { ns: 10_000, net: NetId(0), clock: Some(Clock { start: 10_000, ..clock }) });
        decoder.flush(1_000_000_000);
        assert_eq!(decoder.waves.edges.len() as u64, CLOCK_EDGES + 1);
        assert_eq!(decoder.waves.edges.last().map(|e| e.level), Some(Level::Floating));
    }
}
