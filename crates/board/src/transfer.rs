//! Transfers that go over the wires in one piece, as the copper lets them through. How a clock, a byte or a character arrives is worked
//! out once for each kind of transfer (which pins, how fast, which mode) from the answers to single edges, and kept: which of its bits a
//! chip takes at each clock that it sees, and which of the chip's bits the other side takes. Then only the bits are put together anew.
use crate::copper::{Curve, Reply, changes, train};
use crate::finding::Story;
use crate::part::Ctx;
use crate::pulls::rise_allowed;
use crate::solver::{Mover, NONE};
use crate::state::Core;
use crate::{Clock, Fabric, Kind, Lanes, PartId, PinId, Rate, SerialByte, Severity, SpiTarget};
use serde_json::{Map, Value};
use std::rc::Rc;

/// What a chip needs around its clock, in seconds. `None`: its entry does not say.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Timing {
    /// Data have to be there for so long before the clock edge that takes them.
    pub setup: Option<f64>,
    /// So long after the other clock edge its own data are out.
    pub valid: Option<f64>,
}

impl Timing {
    /// Figures of the entry: `setup_ns` and `valid_ns`.
    pub fn of(params: &Map<String, Value>) -> Self {
        let figure = |key: &str| params.get(key).and_then(Value::as_f64).map(|ns| ns * 1e-9);
        Self { setup: figure("setup_ns"), valid: figure("valid_ns") }
    }
}

/// Without figures: a chip that is rated for a clock needs less than half a period of it from clock to data and back, or it could not be
/// used at this clock. Of that, its output takes 70 %, and data have to be there for 40 % before the edge.
const VALID_SHARE: f64 = 0.35;
const SETUP_SHARE: f64 = 0.2;
/// The master's side: from its clock to its data, and how long it needs data before it takes them. SPI of the STM32F405 (data sheet
/// page 123): 4.5 ns at most and 6.5 ns at least. Masters that are used faster take their data later.
const MASTER_VALID: f64 = 3e-9;
const MASTER_SETUP: f64 = 5e-9;
/// Whatever the figures say, the transfer would work on wires without delay. So much of a period is always left for the wires.
const LEFT: f64 = 0.15;
/// Data of an I2C master change so long after the clock went low, and have to be there so long before it goes high (UM10204, table 10).
const I2C_HOLD: f64 = 300e-9;
const I2C_SETUP: f64 = 100e-9;
/// A UART takes a bit in its middle; an edge that is late by more than this part of a bit is on the wrong side of it.
const MIDDLE: f64 = 0.45;

#[derive(Default)]
pub(crate) struct Transfers {
    spi: Vec<SpiWay>,
    serial: Vec<SerialWay>,
    i2c: Vec<I2cWay>,
    clocks: Vec<ClockWay>,
}

// Whatever decides about an answer belongs to the key that it is kept under, also how strongly the pins drive: firmware changes that at
// any time, and the first transfer often comes before the pins are set up.

/// How a clock that runs by itself arrives.
struct ClockWay {
    sender: PinId,
    listener: PinId,
    strength: f32,
    hertz: f64,
    /// How many periods arrive for one.
    count: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SpiKind {
    pub part: u32,
    pub sck: Option<PinId>,
    pub mosi: Option<PinId>,
    pub miso: Option<PinId>,
    /// `Core::output_strength` of clock and data of the master.
    pub strength: [f32; 2],
    pub hz: u32,
    pub mode: u8,
    /// Clocks for a byte.
    pub clocks: u8,
}

/// A bit of the byte that goes over; -1 is the last one of the byte before.
type Bit = i8;

struct SpiWay {
    kind: SpiKind,
    /// The chip's data output.
    output: PinId,
    /// Bytes since somebody looked, and the edges of their data in both directions.
    bytes: u64,
    sent: u64,
    heard: u64,
    /// `None`: as sent.
    bits: Option<Rc<SpiBent>>,
}
pub(crate) struct SpiBent {
    /// The bit that is on the wire at each clock that the chip sees.
    sent: Vec<Bit>,
    /// How many clocks the chip has seen when it puts out the bit that the master takes, for each bit.
    heard: Vec<Bit>,
}

/// Where a chip is when it does not see eight clocks for a byte.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Adrift {
    shift: u8,
    count: u8,
    last_in: u8,
    last_out: u8,
}

struct SerialWay {
    sender: PinId,
    strength: f32,
    /// Who makes the ones of an open output.
    puller: Mover,
    baud: u32,
    /// Characters since somebody looked.
    count: u64,
    /// Listeners that get wrong bits: the ones come late (true) or the zeros.
    late: Vec<(PinId, bool)>,
}

struct I2cWay {
    lines: [PinId; 2],
    pullers: [Mover; 2],
    hz: u32,
    /// Whether somebody was there to hear it, so that it was judged.
    has_listener: bool,
    /// Bytes since somebody looked.
    count: u64,
    /// A one after a zero is still a zero when it is taken.
    late: bool,
}

impl Transfers {
    /// What does not arrive as it was sent is worked out once more, and told with that.
    pub fn tell_again(&mut self) {
        self.spi.retain(|way| way.bits.is_none());
        self.serial.retain(|way| way.late.is_empty());
        self.i2c.clear();
        self.clocks.clear();
    }
    /// A byte went over the wires of an SPI chip.
    #[inline]
    pub fn count_spi(&mut self, way: u32, sent: u8, heard: u8) {
        if let Some(way) = self.spi.get_mut(way as usize) {
            way.bytes += 1;
            way.sent += u64::from((sent ^ sent >> 1).count_ones());
            way.heard += u64::from((heard ^ heard >> 1).count_ones());
        }
    }
    pub fn count_serial(&mut self, sender: PinId, baud: u32) {
        if let Some(way) = self.serial.iter_mut().find(|way| way.sender == sender && way.baud == baud) {
            way.count += 1;
        }
    }
    pub fn count_i2c(&mut self, scl: PinId) {
        if let Some(way) = self.i2c.iter_mut().find(|way| way.lines[0] == scl) {
            way.count += 1;
        }
    }
    /// What went over in this time, as rates by the pin that sends, and starts to count anew.
    pub fn take_counts(&mut self, seconds: f64) -> Vec<(PinId, Rate)> {
        let mut found = Vec::new();
        for way in self.spi.iter_mut().filter(|way| way.bytes > 0) {
            let [bytes, sent, heard] = [&mut way.bytes, &mut way.sent, &mut way.heard].map(|count| std::mem::take(count) as f64);
            let hertz = f64::from(way.kind.hz.max(1));
            let share = (bytes * f64::from(way.kind.clocks) / hertz / seconds).min(1.0);
            found.extend(way.kind.sck.map(|pin| (pin, Rate::Clock { hertz, share })));
            found.extend(way.kind.mosi.map(|pin| (pin, Rate::Data { edges: sent / seconds })));
            found.extend(way.kind.miso.map(|_| (way.output, Rate::Data { edges: heard / seconds })));
        }
        // about half of the bits of a character are different from the one before
        for way in self.serial.iter_mut().filter(|way| way.count > 0) {
            found.push((way.sender, Rate::Data { edges: 5.0 * std::mem::take(&mut way.count) as f64 / seconds }));
        }
        for way in self.i2c.iter_mut().filter(|way| way.count > 0) {
            let bytes = std::mem::take(&mut way.count) as f64 / seconds;
            let share = (bytes * 9.0 / f64::from(way.hz.max(1))).min(1.0);
            found.push((way.lines[0], Rate::Clock { hertz: f64::from(way.hz), share }));
            found.push((way.lines[1], Rate::Data { edges: 5.0 * bytes }));
        }
        found
    }
}

/// When a pin sees a single edge that goes up or down: the first change and the last, in seconds after the middle of the edge.
fn seen(core: &Core, (reply, high): &(Rc<Reply>, f64), pin: PinId, up: bool) -> Option<(f64, f64)> {
    let arrival = reply.pins.iter().find(|arrival| arrival.pin == pin)?;
    let course = train(reply, &arrival.volts, (0.0, *high), !up, &[0.0]);
    let changes = core.input(pin).changes(reply.step, course.into_iter());
    let ideal = reply.rise / 2.0;
    Some((changes.first()?.0 - ideal, changes.last()?.0 - ideal))
}
/// When data that go either way are there for good.
fn settled(core: &Core, reply: &(Rc<Reply>, f64), pin: PinId) -> Option<f64> {
    Some(seen(core, reply, pin, true)?.1.max(seen(core, reply, pin, false)?.1).max(0.0))
}

/// Seconds from 0.3 to 0.7 of where it ends.
fn rise(volts: &[f32], step: f64) -> Option<f64> {
    let last = volts.last().copied()?;
    let at = |share: f32| volts.iter().position(|volts| *volts >= share * last).map(|n| n as f64 * step);
    Some(at(0.7)? - at(0.3)?)
}

impl Core {
    /// How a transfer of this kind arrives, by its number; `None` if as sent.
    pub fn spi_way(&mut self, kind: SpiKind, pins: [PinId; 4], max_hz: u32) -> (u32, Option<Rc<SpiBent>>) {
        let known = self.wires.transfers.spi.iter().position(|way| way.kind == kind);
        let index = known.unwrap_or_else(|| {
            let bits = self.work_out_spi(kind, pins, max_hz).map(Rc::new);
            self.wires.transfers.spi.push(SpiWay { kind, output: pins[3], bytes: 0, sent: 0, heard: 0, bits });
            self.wires.transfers.spi.len() - 1
        });
        (index as u32, self.wires.transfers.spi[index].bits.clone())
    }
    /// Whether bytes of this way arrive as others than were sent.
    pub fn is_bent(&self, index: u32) -> bool {
        self.wires.transfers.spi.get(index as usize).is_some_and(|way| way.bits.is_some())
    }
    /// The kept answer, if it is still for this kind.
    pub fn same_spi(&self, index: u32, kind: &SpiKind) -> Option<&Option<Rc<SpiBent>>> {
        self.wires.transfers.spi.get(index as usize).filter(|way| way.kind == *kind).map(|way| &way.bits)
    }

    fn work_out_spi(&mut self, kind: SpiKind, pins: [PinId; 4], max_hz: u32) -> Option<SpiBent> {
        let sck = kind.sck.filter(|_| kind.hz > 0)?;
        let (period, clocks) = (1.0 / f64::from(kind.hz), usize::from(kind.clocks));
        let half = period / 2.0;
        let (rests_high, late) = (kind.mode & 2 != 0, kind.mode & 1 != 0);
        let clock = self.output_reply(sck)?;
        let arrival = clock.0.pins.iter().find(|arrival| arrival.pin == pins[1])?;
        // the first edge launches a bit in modes 1 and 3 and takes one in modes 0 and 2
        let first = if late { 0.0 } else { half };
        let edges: Vec<f64> = (0..2 * clocks).map(|edge| first + edge as f64 * half).collect();
        let changes = changes(self.input(pins[1]), &clock.0, &arrival.volts, (0.0, clock.1), rests_high, &edges);
        let takes = |high: bool| high == (rests_high == late);
        let ideal = clock.0.rise / 2.0;

        let timing = self.part_info[kind.part as usize].timing;
        let shortest = 1.0 / f64::from(max_hz.max(1));
        let fits = |needs: f64| needs.min(half - LEFT * period);
        let mosi = kind.mosi.and_then(|pin| self.output_reply(pin)).and_then(|reply| settled(self, &reply, pins[2]));
        let sent_after = fits(MASTER_VALID + timing.setup.unwrap_or(SETUP_SHARE * shortest)) + mosi.unwrap_or(0.0);
        let miso = kind.miso.and_then(|pin| {
            let reply = self.output_reply(pins[3])?;
            settled(self, &reply, pin)
        });
        let heard_after = fits(MASTER_SETUP + timing.valid.unwrap_or(VALID_SHARE * shortest)) + miso.unwrap_or(0.0);

        let mut sent: Vec<Bit> = Vec::new();
        // when the chip changes its output, and how many clocks it has taken by then
        let mut launches: Vec<(f64, Bit)> = vec![(f64::NEG_INFINITY, if late { -1 } else { 0 })];
        for (at, high) in &changes {
            let at = at - ideal;
            if takes(*high) {
                sent.push((((at - sent_after) / period).floor() as i64).clamp(-1, clocks as i64 - 1) as Bit);
            } else {
                launches.push((at, sent.len().min(usize::from(Bit::MAX as u8)) as Bit));
            }
        }
        let heard: Vec<Bit> = (0..clocks)
            .map(|bit| {
                let taken = (bit as f64 + 0.5) * period - heard_after;
                launches.iter().rev().find(|(at, _)| *at <= taken + 1e-12).map_or(-1, |(_, count)| *count)
            })
            .collect();
        let right = |bits: &[Bit]| bits.len() == clocks && bits.iter().enumerate().all(|(n, bit)| usize::try_from(*bit) == Ok(n));
        if right(&sent) && right(&heard) {
            return None;
        }
        let (part, net) = (self.part_info[kind.part as usize].reference.clone(), self.net_name(self.net(pins[1])).to_owned());
        let course = train(&clock.0, &arrival.volts, (0.0, clock.1), rests_high, &edges[..2]);
        let curve = Curve::new(self.label(pins[1]), clock.0.step * 1e9, &course.iter().map(|v| *v as f32).collect::<Vec<_>>());
        let edges = sent.len();
        self.report(Severity::Error, Kind::Signal, &[&part, &net], || {
            let speed = format!("{:.1} MHz", f64::from(kind.hz) / 1e6);
            let what = if edges == clocks {
                format!("data between {part} and its master come too late for the clock, because of the wires")
            } else {
                format!("{part} sees {edges} clocks where {clocks} were sent, because of what the wires do to the edges")
            };
            Story::new(what).shows("clock", speed).curve(curve)
        });
        Some(SpiBent { sent, heard })
    }

    /// How characters arrive at a listener: `Some(true)` when ones are late by a bit, `Some(false)` when zeros are.
    pub fn serial_way(&mut self, sender: PinId, listener: PinId, baud: u32) -> Option<bool> {
        let strength = self.output_strength(sender);
        let puller = if strength > 0.0 { Mover::default() } else { self.puller(sender) };
        let find = |way: &SerialWay| way.sender == sender && way.baud == baud && way.strength == strength && way.puller == puller;
        if !self.wires.transfers.serial.iter().any(find) {
            let late = self.work_out_serial(sender, puller, baud);
            self.wires.transfers.serial.push(SerialWay { sender, strength, puller, baud, count: 0, late });
        }
        let way = self.wires.transfers.serial.iter().find(|way| find(way))?;
        way.late.iter().find(|(pin, _)| *pin == listener).map(|(_, ones)| *ones)
    }
    fn work_out_serial(&mut self, sender: PinId, puller: Mover, baud: u32) -> Vec<(PinId, bool)> {
        let reply = if puller.pin == NONE { self.output_reply(sender) } else { self.pull_reply(puller) };
        let (Some(up), Some(down)) = (reply, self.output_reply(sender)) else { return Vec::new() };
        let bit = 1.0 / f64::from(baud.max(1));
        let mut late = Vec::new();
        for pin in up.0.pins.iter().map(|arrival| arrival.pin).filter(|pin| *pin != sender) {
            let (Some((_, rises)), Some((_, falls))) = (seen(self, &up, pin, true), seen(self, &down, pin, false)) else {
                continue;
            };
            if (rises - falls).abs() > MIDDLE * bit {
                late.push((pin, rises > falls));
                let (at, net) = (self.label(pin), self.net_name(self.net(pin)).to_owned());
                let slow = rises.max(falls) * 1e6;
                self.report(Severity::Error, Kind::Signal, &[&at, &net, "characters"], || {
                    Story::new(format!("the edges on {net} are too slow for characters at {baud} baud"))
                        .shows(at.clone(), format!("{slow:.2} µs until an edge is seen"))
                        .shows("a bit", format!("{:.2} µs", bit * 1e6))
                });
            }
        }
        late
    }

    /// Whether ones on this I2C bus rise too late to be taken as ones. Without a listener there is nothing to say about it.
    pub fn i2c_way(&mut self, scl: PinId, sda: PinId, hz: u32, has_listener: bool) -> bool {
        let pullers = [self.puller(scl), self.puller(sda)];
        let known =
            |way: &&I2cWay| way.lines == [scl, sda] && way.pullers == pullers && way.hz == hz && way.has_listener == has_listener;
        if let Some(way) = self.wires.transfers.i2c.iter().find(known) {
            return way.late;
        }
        let late = self.work_out_i2c(pullers, hz, has_listener).unwrap_or(false);
        self.wires.transfers.i2c.push(I2cWay { lines: [scl, sda], pullers, hz, has_listener, count: 0, late });
        late
    }
    fn work_out_i2c(&mut self, [scl, sda]: [Mover; 2], hz: u32, has_listener: bool) -> Option<bool> {
        let half = 0.5 / f64::from(hz.max(1));
        let slowest = |core: &mut Self, line: Mover| {
            let reply = core.pull_reply(line)?;
            let rises = reply.0.pins.iter().filter_map(|arrival| Some((seen(core, &reply, arrival.pin, true)?.1, arrival.pin)));
            let slowest = rises.max_by(|a, b| a.0.total_cmp(&b.0))?;
            Some((slowest.0, slowest.1, reply))
        };
        let (clock, ..) = slowest(self, scl)?;
        let (data, pin, reply) = slowest(self, sda)?;
        // masters wait until the clock is really high, so a slow clock only makes the bus slower
        let late = I2C_HOLD.min(half / 2.0) + data > half + clock - I2C_SETUP.min(half / 4.0);
        let arrival = reply.0.pins.iter().find(|arrival| arrival.pin == pin)?;
        let rise = rise(&arrival.volts, reply.0.step)?;
        let allowed = rise_allowed(hz);
        // a board without resistors of its own gets a finding that says so
        if (late || rise > allowed) && has_listener && self.has_pull_ups([scl, sda].map(|line| PinId(line.pin))) {
            let (at, net) = (self.label(pin), self.net_name(self.net(pin)).to_owned());
            let severity = if late { Severity::Error } else { Severity::Warning };
            let curve =
                Curve::new(at.clone(), reply.0.step * 1e9, &arrival.volts.iter().map(|v| v * reply.1 as f32).collect::<Vec<_>>());
            self.report(severity, Kind::Signal, &[&at, &net, "rise"], || {
                Story::new(format!("{net} rises too slowly for an I2C bus at {} kHz", hz / 1000))
                    .shows("rise", format!("{:.0} ns", rise * 1e9))
                    .shows("allowed", format!("{:.0} ns", allowed * 1e9))
                    .curve(curve)
            });
        }
        Some(late)
    }

    /// Seconds that the slowest pin on a line needs from 0.3 to 0.7 of the supply once everybody has let go of it. Only with copper.
    pub fn rise_after_pull(&mut self, line: PinId) -> Option<f64> {
        if !self.wires.is_on() {
            return None;
        }
        let puller = self.puller(line);
        let reply = self.pull_reply(puller)?.0;
        reply.pins.iter().filter_map(|arrival| rise(&arrival.volts, reply.step)).max_by(f64::total_cmp)
    }

    /// A clock as a listener gets it: with twice the frequency if every edge rings, not at all if it never gets to the threshold.
    pub fn clock_as_heard(&mut self, sender: PinId, listener: PinId, clock: Clock) -> Option<Clock> {
        if !self.wires.is_on() || clock.hz() <= 0.0 {
            return Some(clock);
        }
        let (strength, hertz) = (self.output_strength(sender), clock.hz());
        let is_it =
            |way: &&ClockWay| (way.sender, way.listener) == (sender, listener) && way.hertz == hertz && way.strength == strength;
        let count = self.wires.transfers.clocks.iter().find(is_it).map(|way| way.count);
        let count = count.unwrap_or_else(|| {
            let count = self.count_periods(sender, listener, clock).unwrap_or(1);
            self.wires.transfers.clocks.push(ClockWay { sender, listener, strength, hertz, count });
            count
        });
        (count > 0).then_some(Clock { hertz: clock.hertz.saturating_mul(count), ..clock })
    }
    fn count_periods(&mut self, sender: PinId, listener: PinId, clock: Clock) -> Option<u32> {
        const PERIODS: usize = 16;
        let reply = self.output_reply(sender)?;
        let arrival = reply.0.pins.iter().find(|arrival| arrival.pin == listener)?;
        let half = 0.5 / clock.hz();
        let edges: Vec<f64> = (0..2 * PERIODS).map(|n| n as f64 * half).collect();
        let changes = changes(self.input(listener), &reply.0, &arrival.volts, (0.0, reply.1), !clock.rising, &edges);
        let count = (changes.len() / 2).div_ceil(PERIODS) as u32;
        if count == 1 && changes.len() >= PERIODS {
            return Some(count);
        }
        let (at, net) = (self.label(listener), self.net_name(self.net(listener)).to_owned());
        let course = train(&reply.0, &arrival.volts, (0.0, reply.1), !clock.rising, &edges[..4]);
        let curve = Curve::new(at.clone(), reply.0.step * 1e9, &course.iter().map(|v| *v as f32).collect::<Vec<_>>());
        self.report(Severity::Error, Kind::Signal, &[&at, &net], || {
            let seen = changes.len() / 2;
            Story::new(format!(
                "{at} sees {seen} periods where the clock has {PERIODS}, because of what the wire does to the edges"
            ))
            .shows("clock", format!("{:.2} MHz", clock.hz() / 1e6))
            .curve(curve)
        });
        Some(count)
    }
}

/// A one that follows a zero is still a zero, or the other way round. `before` is the bit before the byte.
pub(crate) fn lagging(value: u8, bits: u32, before: bool, ones_late: bool, first_is_high_bit: bool) -> u8 {
    let mut last = before;
    let mut out = 0;
    for n in 0..bits {
        let place = if first_is_high_bit { bits - 1 - n } else { n };
        let bit = value >> place & 1 == 1;
        let taken = if bit != last && bit == ones_late { last } else { bit };
        out |= u8::from(taken) << place;
        last = bit;
    }
    out
}

impl SerialByte {
    pub(crate) fn lagging(self, ones_late: bool) -> Self {
        let ones_late = ones_late != self.inverted;
        Self { value: lagging(self.value, 8, false, ones_late, false), ..self }
    }
}

impl Fabric {
    /// A byte through wires that lose, double or delay some of it. The chip gets a byte for every eight bits that it sees.
    pub(crate) fn exchange_bent(
        core: &mut Core,
        target: &mut dyn SpiTarget,
        part: PartId,
        adrift: &mut Adrift,
        way: &SpiBent,
        value: u8,
    ) -> (u8, u32) {
        let Lanes { count: width, reads } = target.lanes();
        let width = width.clamp(1, 8);
        let mask = if width >= 8 { 0xFF } else { (1_u8 << width) - 1 };
        let group = |byte: u8, at: u8| byte >> (8 - width).saturating_sub(at) & mask;
        let mut bytes = 0;
        let mut out = target.next_out(&Ctx { core: &mut *core, part });
        let mut stream = vec![group(out, adrift.count)];
        for bit in &way.sent {
            let taken = u8::try_from(*bit).map_or(adrift.last_in, |bit| group(value, bit * width));
            adrift.shift = if width >= 8 { taken } else { adrift.shift << width | taken };
            adrift.count += width;
            if adrift.count >= 8 {
                adrift.count = 0;
                bytes += 1;
                target.exchange(&mut Ctx { core: &mut *core, part }, if reads { adrift.shift } else { 0xFF });
                out = target.next_out(&Ctx { core: &mut *core, part });
            }
            stream.push(group(out, adrift.count));
        }
        let mut answer = 0;
        for bit in &way.heard {
            let taken = usize::try_from(*bit).ok().and_then(|bit| stream.get(bit).copied()).unwrap_or(adrift.last_out);
            answer = if width >= 8 { taken } else { answer << width | taken };
        }
        adrift.last_in = group(value, 8 - width);
        adrift.last_out = stream[stream.len().saturating_sub(2)];
        (answer, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_ones_are_zeros_after_zeros() {
        assert_eq!(lagging(0b1010_0110, 8, false, true, true), 0b0000_0010);
        assert_eq!(lagging(0b1111_0000, 8, true, true, true), 0b1111_0000);
        assert_eq!(lagging(0b1100_1111, 8, true, false, true), 0b1110_1111);
        // a character starts with a zero and its lowest bit
        assert_eq!(SerialByte::new(0x55, 9600).lagging(true).value, 0);
    }
}
