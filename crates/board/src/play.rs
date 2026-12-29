//! Bytes, characters and bursts as single edges, for the pins that asked for them with `want_edges` or `want_bits`: an FPGA,
//! a shift register, a processor that polls a pin. Wires without such a pin never see any of this.
use crate::solver::{Drive, NONE};
use crate::state::{Core, PinInfo};
use crate::{Fabric, Level, Ns, PartId, PinId, SerialByte, Wave};
use std::collections::VecDeque;

/// Owner of the timers that play; the token is the sending pin.
pub(crate) const PLAY_TIMERS: PartId = PartId(u32::MAX - 3);
/// Output resistance of a pin that sends.
const OUTPUT_OHMS: f64 = 30.0;
/// Data on an I2C bus change this long after the clock went low, or after a quarter of a clock if that is less.
const I2C_HOLD: Ns = 300;

/// Speed of an I2C bus whose master did not name one.
pub(crate) const I2C_HERTZ: u32 = 400_000;

/// A pin whose characters, bursts or I2C bits are on their way over the wire.
pub(crate) struct Play {
    sender: PinId,
    signal: u32,
    /// What the pin does between characters, and the voltage of the other level.
    rest: Drive,
    other: f64,
    /// When the pin goes to rest (true) or leaves it. The play is over when none are left and the pin rests.
    edges: VecDeque<(Ns, bool)>,
}

/// What an I2C master does on the wires.
#[derive(Debug, Clone, Copy)]
pub(crate) enum I2cMove {
    Start,
    /// Eight bits and the acknowledge, whoever sends which.
    Byte {
        value: u8,
        taken: bool,
    },
    Stop,
}

fn strong(volts: f64) -> Drive {
    Drive { volts, siemens: 1.0 / OUTPUT_OHMS, ..Drive::default() }
}

impl Core {
    /// Counts the pins that want anything, so that boards without one pay a single comparison.
    pub fn set_wants(&mut self, pin: PinId, change: impl FnOnce(&mut PinInfo)) {
        let info = &mut self.pin_info[pin.0 as usize];
        let before = info.hears_bits();
        change(info);
        let after = info.hears_bits();
        let has_program = self.pins[pin.0 as usize].processor != NONE;
        let changed = |count: &mut u32| *count = *count + u32::from(after) - u32::from(before);
        changed(&mut self.edge_pins);
        let signal = self.paths.signal_of(self.home(pin));
        if let Some([all, parts]) = self.edge_pins_on.get_mut(signal as usize) {
            changed(all);
            if !has_program {
                changed(parts);
            }
        }
    }
    /// Once it is known who is on which signal.
    pub fn count_edge_pins(&mut self) {
        let hear = |signal: u32| {
            let pins = self.paths.signal_pins.of(signal).iter().filter(|pin| self.pin_info[**pin as usize].hears_bits());
            pins.fold([0; 2], |[all, parts], pin| [all + 1, parts + u32::from(self.pins[*pin as usize].processor == NONE)])
        };
        self.edge_pins_on = (0..self.nets.len() as u32).map(hear).collect();
    }
    /// Somebody on this wire, other than the sender, wants to hear characters and bursts as edges.
    pub fn edges_wanted(&self, signal: u32, sender: PinId) -> bool {
        self.has_edge_pin(signal, sender)
            && self.paths.signal_pins.of(signal).iter().any(|pin| *pin != sender.0 && self.pin_info[*pin as usize].wants_edges)
    }
    /// The same for the bytes of SPI and I2C.
    pub fn bits_wanted(&self, pins: [Option<PinId>; 2]) -> bool {
        self.edge_pins > 0 && pins.into_iter().flatten().any(|pin| self.has_edge_pin(self.signal(pin), pin))
    }
    /// Somebody takes the bits of this sender in pieces, perhaps behind a coupling capacitor, and neither a pin nor the trace
    /// wants edges.
    pub fn takes_stream(&self, sender: PinId) -> bool {
        let beyond = self.paths.link_of(self.net(sender));
        let takes = |pin: &u32| *pin != sender.0 && self.pin_info[*pin as usize].takes_stream;
        !self.trace.on
            && beyond != NONE
            && self.paths.link_pins.of(beyond).iter().any(takes)
            && !self.edges_wanted(self.signal(sender), sender)
    }
    /// Somebody on this wire, other than the sender, wants edges or bits.
    fn has_edge_pin(&self, signal: u32, sender: PinId) -> bool {
        let own = u32::from(self.pin_info[sender.0 as usize].hears_bits());
        self.edge_pins_on.get(signal as usize).is_some_and(|[all, _]| *all > own)
    }
    /// The edges on this wire belong to something that its other listeners get in one piece.
    pub fn is_played(&self, signal: u32) -> bool {
        !self.plays.is_empty() && self.plays.iter().any(|play| play.signal == signal)
    }
    /// A pin is driven or released by its owner. True if it plays and does just that at rest: the play goes on.
    pub fn keeps_playing(&mut self, pin: PinId, drive: Drive) -> bool {
        let Some(index) = self.plays.iter().position(|play| play.sender == pin) else { return false };
        let same = self.plays[index].rest == drive;
        if !same {
            self.plays.remove(index);
        }
        same
    }
}

impl Fabric {
    /// SPI and I2C bytes at this pin arrive bit by bit, as level changes. `want_edges` includes this.
    pub fn want_bits(&mut self, pin: PinId, on: bool) {
        self.core.set_wants(pin, |info| info.wants_bits = on);
    }

    /// Speed of the I2C bus whose master has its clock at this pin, for those who follow it edge by edge.
    pub fn i2c_rate(&mut self, scl: Option<PinId>, hz: u32) {
        let Some(scl) = scl.filter(|_| hz > 0) else { return };
        match self.i2c_rates.iter_mut().find(|(clock, _)| *clock == scl) {
            Some((_, old)) => *old = hz,
            None => self.i2c_rates.push((scl, hz)),
        }
    }

    // ---- characters, bursts and I2C, in their own time ------------------------------------------------------
    pub(crate) fn play_serial(&mut self, sender: PinId, byte: SerialByte) {
        let time = |start: Ns, bit: u32| start + Ns::from(bit) * 1_000_000_000 / u64::from(byte.baud.max(1));
        let (frame, bits) = byte.frame();
        // a one is the resting level
        self.play(sender, byte.inverted, |start| {
            let data = (0..=bits).map(move |bit| (time(start, bit), frame >> bit & 1 == 1 || bit == bits));
            data.chain([(start + byte.duration(), true)])
        });
    }
    pub(crate) fn play_wave(&mut self, sender: PinId, wave: &Wave) {
        let edges = wave.edges.iter().map(|(offset, high)| (wave.start + Ns::from(*offset), *high == wave.idle_high));
        self.play(sender, !wave.idle_high, |_| edges.chain([(wave.start + wave.length, true)]));
    }
    /// True while the clock of a transaction is held low between two calls.
    pub(crate) fn plays_i2c(&self, scl: PinId) -> bool {
        self.core.plays.iter().any(|play| play.sender == scl)
    }
    pub(crate) fn play_i2c(&mut self, scl: PinId, sda: PinId, what: I2cMove) {
        let again = self.plays_i2c(scl);
        if !again && !self.core.bits_wanted([Some(scl), Some(sda)]) {
            return;
        }
        let start = self.core.plays.iter().filter(|play| [scl, sda].contains(&play.sender)).filter_map(|play| play.edges.back());
        let start = start.map(|(at, _)| *at).fold(self.core.now, Ns::max);
        let hz = self.i2c_hz(scl);
        let (at, hold) = (|half: u64| start + half * 500_000_000 / u64::from(hz), I2C_HOLD.min(250_000_000 / u64::from(hz)));
        // the clock line plays from before the first edge of the data line until after its last, see `is_played`
        let (clock, data) = match what {
            I2cMove::Start if again => (vec![(at(1), true), (at(3), false)], vec![(at(0), true), (at(2), false)]),
            I2cMove::Start => (vec![(at(0), true), (at(2), false)], vec![(at(1), false)]),
            I2cMove::Byte { value, taken } => {
                let bit = |n: u64| if n < 8 { value << n & 0x80 != 0 } else { !taken };
                let clock = (0..9).flat_map(|n| [(at(2 * n + 1), true), (at(2 * n + 2), false)]).collect();
                (clock, (0..9).map(|n| (at(2 * n) + hold, bit(n))).chain([(at(18) + hold, true)]).collect())
            }
            I2cMove::Stop => (vec![(at(1), true), (at(3), true)], vec![(at(0), false), (at(2), true)]),
        };
        self.play(scl, false, |_| clock.into_iter());
        self.play(sda, false, |_| data.into_iter());
    }
    /// Queues what a pin sends. `high` is the level it has when it does not rest, and `edges` gets the first moment at which
    /// it is free.
    fn play<E: Iterator<Item = (Ns, bool)>>(&mut self, sender: PinId, high: bool, edges: impl FnOnce(Ns) -> E) {
        let index = self.core.plays.iter().position(|play| play.sender == sender).unwrap_or_else(|| {
            let (rest, signal) = (self.core.solver.asked(sender.0 as usize), self.core.signal(sender));
            let other = if high { self.core.info(sender).io_volts } else { 0.0 };
            self.core.plays.push(Play { sender, signal, rest, other, edges: VecDeque::new() });
            self.core.plays.len() - 1
        });
        let queue = &mut self.core.plays[index].edges;
        let end = queue.back().map(|(at, _)| *at);
        queue.extend(edges(end.unwrap_or(0).max(self.core.at)));
        if end.is_none() {
            self.play_due(sender);
        }
    }
    /// Makes the edges that are due and plans the next one. More than one is due when the sender is a processor that
    /// catches up with another; each still carries its own time.
    pub(crate) fn play_due(&mut self, sender: PinId) {
        let stamp = self.core.at;
        while let Some(index) = self.core.plays.iter().position(|play| play.sender == sender) {
            let play = &mut self.core.plays[index];
            let Some((at, rests)) = play.edges.front().copied() else { break };
            if at > self.core.now {
                self.core.schedule(at, PLAY_TIMERS, sender.0);
                break;
            }
            play.edges.pop_front();
            let drive = if rests { play.rest } else { strong(play.other) };
            if rests && play.edges.is_empty() {
                self.core.plays.remove(index);
            }
            self.core.at = at;
            self.core.solver.set_drive(sender.0 as usize, drive);
            self.settle();
        }
        self.core.at = stamp;
    }

    /// Somebody on the wires of an SPI master follows single edges, so its bytes should come one by one and not in heaps.
    pub fn spi_by_edges(&self, sck: Option<PinId>, mosi: Option<PinId>) -> bool {
        self.core.bits_wanted([sck, mosi])
    }

    // ---- SPI, at once --------------------------------------------------------------------------------------
    /// Clocks a byte over the wires bit by bit, for those who want that, and returns what arrived at `miso`. It all happens
    /// within the call, because the caller needs the answer; the edges are stamped with the times they belong to, beginning
    /// with the time of the call. Bytes that are handed over faster than they travel follow each other without a gap.
    pub(crate) fn play_spi(&mut self, pins: [Option<PinId>; 3], value: u8, hz: u32, mode: u8) -> Option<u8> {
        let [sck, mosi, miso] = pins;
        let sck = sck?;
        let (stamp, signal) = (self.core.at, self.core.signal(sck));
        let start = self.after_spi(sck).unwrap_or(stamp);
        let time = |half: u64| start + half * 500_000_000 / u64::from(hz.max(1));
        let resting = [Some(sck), mosi].map(|pin| pin.map(|pin| (pin, self.core.solver.asked(pin.0 as usize))));
        let volts = self.core.info(sck).io_volts;
        let drive = |high: bool| strong(if high { volts } else { 0.0 });
        let (idle, late) = (mode & 2 != 0, mode & 1 != 0);
        self.expanding = signal;
        let mut answer = 0;
        for bit in 0..8 {
            if late {
                self.play_edge(time(2 * bit), sck, drive(!idle));
            }
            if let Some(mosi) = mosi {
                self.play_edge(time(2 * bit), mosi, drive(value << bit & 0x80 != 0));
            }
            // each side takes a bit just before the edge that may change it
            let high = miso.is_none_or(|pin| self.core.level(pin) != Level::Low);
            answer = answer << 1 | u8::from(high);
            self.play_edge(time(2 * bit + 1), sck, drive(late == idle));
            if !late {
                self.play_edge(time(2 * bit + 2), sck, drive(idle));
            }
        }
        for (pin, drive) in resting.into_iter().flatten() {
            self.play_edge(time(16), pin, drive);
        }
        self.expanding = NONE;
        let part = self.core.pins[sck.0 as usize].part;
        self.spi_free.retain(|(chip, _)| *chip != part);
        self.spi_free.push((part, time(16)));
        self.core.at = stamp;
        Some(answer)
    }
    /// When the bytes that the chip of this pin is sending are over, if that lies ahead. Masters hand over a byte when it
    /// ends, and several at once, so its edges last longer than the call. What else the chip does, like raising a chip
    /// select, comes after them.
    pub(crate) fn after_spi(&mut self, pin: PinId) -> Option<Ns> {
        if self.spi_free.is_empty() {
            return None;
        }
        let (at, part) = (self.core.at, self.core.pins[pin.0 as usize].part);
        self.spi_free.retain(|(_, end)| *end > at);
        self.spi_free.iter().filter(|(chip, _)| *chip == part).map(|(_, end)| *end).max()
    }
    fn play_edge(&mut self, at: Ns, pin: PinId, drive: Drive) {
        self.core.at = at;
        if self.core.solver.set_drive(pin.0 as usize, drive) {
            self.settle();
        }
    }
}
