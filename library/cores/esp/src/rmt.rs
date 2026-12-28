//! RMT, four transmitters and four receivers of pulses (TRM chapter 37). Owner: espio.
//!
//! A pulse is a level and a duration, two of them in a word of the shared memory. A transmission is one `Wave` on the
//! board: sent when it begins if the memory has all of it, else when it ends, because the firmware is still writing the
//! rest. Events are the moments the firmware hears about: the threshold and the end. Receivers work on level changes, so a
//! transmitter whose pad somebody in the chip listens to (one-wire buses, tests of a port with itself) makes them one by one.
use crate::clock::{RC_FAST_HZ, TICK_HZ, Ticks, XTAL, ns};
use crate::events::{NEVER, slot};
use crate::gdma::dma_peripheral;
use crate::gpio::{Drive, signal};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::{Soc, Unit};
use board::Wave;
use std::collections::VecDeque;

const CHANNELS: usize = 4;
/// Words of memory per block, one block per channel.
const BLOCK: usize = 48;
const WORDS: usize = BLOCK * CHANNELS * 2;
const RAM: u32 = 0x800;

// RMT_CHnCONF0_REG
const TX_START: u32 = 1;
const MEM_RD_RST: u32 = 1 << 1;
const TX_CONTI_MODE: u32 = 1 << 3;
const MEM_TX_WRAP_EN: u32 = 1 << 4;
const IDLE_OUT_LV: u32 = 1 << 5;
const IDLE_OUT_EN: u32 = 1 << 6;
const TX_STOP: u32 = 1 << 7;
const CARRIER_EN: u32 = 1 << 21;
const CARRIER_OUT_LV: u32 = 1 << 22;
const TX_DMA: u32 = 1 << 25;
/// Bits that go back to zero by themselves: starts, resets and updates.
const TX_PULSES: u32 = TX_START | MEM_RD_RST | 1 << 2 | TX_STOP | 1 << 23 | 1 << 24;
// RMT_CHmCONF0_REG
const RX_DMA: u32 = 1 << 23;
const DEMODULATE: u32 = 1 << 28;
// RMT_CHmCONF1_REG
const RX_EN: u32 = 1;
const MEM_WR_RST: u32 = 1 << 1;
const MEM_OWNER: u32 = 1 << 3;
const RX_FILTER_EN: u32 = 1 << 4;
const MEM_RX_WRAP_EN: u32 = 1 << 13;
const RX_PULSES: u32 = MEM_WR_RST | 1 << 2 | 1 << 14 | 1 << 15;
// RMT_CHn_TX_LIM_REG
const LOOP_CNT_EN: u32 = 1 << 19;
const LOOP_COUNT_RESET: u32 = 1 << 20;
const LOOP_STOP_EN: u32 = 1 << 21;

// Interrupts, add the channel
const TX_END: u32 = 0;
const TX_ERR: u32 = 4;
const TX_THR: u32 = 8;
const TX_LOOP: u32 = 12;
const RX_END: u32 = 16;
const RX_ERR: u32 = 20;
const RX_THR: u32 = 24;

#[derive(Debug, Clone, Default)]
struct Transmitter {
    conf: u32,
    carrier: u32,
    limit: u32,
    sending: bool,
    /// Next word, from the start of the channel's memory, and words since the last threshold.
    at: usize,
    since_limit: u32,
    loops: u32,
    from: Ticks,
    /// Length of what has been read so far, in ticks, and its edges.
    length: Ticks,
    edges: Vec<(u32, bool)>,
    level: bool,
    /// The wave is on the wire already.
    announced: bool,
    /// The pad is watched from inside: no wave, but every edge at its time.
    by_edges: bool,
    steps: VecDeque<(Ticks, bool)>,
    /// What happens at `due`.
    next: Next,
    due: Ticks,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Next {
    #[default]
    Nothing,
    Threshold,
    End,
    /// The memory ended without an end marker.
    Overrun,
    /// Tied to other transmitters that have not been started yet.
    Together,
}

#[derive(Debug, Clone, Default)]
struct Receiver {
    conf: [u32; 2],
    demodulation: u32,
    limit: u32,
    /// The last edge, `None` while it waits for the first one.
    edge: Option<Ticks>,
    level: bool,
    /// Pulses stored since the start: two per word.
    pulses: usize,
    due: Ticks,
}

#[derive(Debug)]
pub(crate) struct Rmt {
    memory: [u32; WORDS],
    tx: [Transmitter; CHANNELS],
    rx: [Receiver; CHANNELS],
    raw: u32,
    ena: u32,
    sys_conf: u32,
    tx_sim: u32,
    /// Words written and read through the FIFO registers.
    fifo: [usize; CHANNELS * 2],
}

impl Default for Rmt {
    fn default() -> Self {
        let tx = Transmitter { conf: 0x71_0200, carrier: 0x40_0040, limit: 0x80, due: NEVER, ..Transmitter::default() };
        let rx = Receiver { conf: [0x317F_FF02, 0x1E8], limit: 0x80, due: NEVER, ..Receiver::default() };
        Self {
            memory: [0; WORDS],
            tx: std::array::from_fn(|_| tx.clone()),
            rx: std::array::from_fn(|_| rx.clone()),
            raw: 0,
            ena: 0,
            sys_conf: 1 << 26 | 1 << 24 | 1 << 4 | 1,
            tx_sim: 0,
            fifo: [0; CHANNELS * 2],
        }
    }
}

impl Rmt {
    /// Ticks that `cycles` of `rmt_sclk` take (TRM 37.3.2).
    fn source(&self, cycles: u64, apb: Ticks) -> Ticks {
        let conf = u64::from(self.sys_conf);
        let (a, b) = (conf >> 12 & 0x3F, (conf >> 18 & 0x3F).max(1));
        let clocks = cycles * (((conf >> 4 & 0xFF) + 1) * b + a);
        match conf >> 24 & 3 {
            1 => (clocks * apb).div_ceil(b),
            2 => (clocks * TICK_HZ).div_ceil(b * RC_FAST_HZ),
            _ => (clocks * XTAL).div_ceil(b),
        }
    }
    /// The same for the counter of a channel with the divider `div`, where 0 means 256.
    fn channel(&self, cycles: u32, div: u32, apb: Ticks) -> Ticks {
        let div = if div as u8 == 0 { 256 } else { div & 0xFF };
        self.source(u64::from(cycles) * u64::from(div), apb)
    }
    fn rx_ticks(&self, n: usize, cycles: u32, apb: Ticks) -> Ticks {
        self.channel(cycles, self.rx[n].conf[0], apb)
    }
    fn is_tied(&self, n: usize) -> bool {
        self.tx_sim >> 4 & 1 != 0 && self.tx_sim >> n & 1 != 0
    }
}

impl Transmitter {
    fn size(&self) -> usize {
        (self.conf >> 16 & 15).max(1) as usize * BLOCK
    }
    fn idle_level(&self) -> bool {
        if self.conf & IDLE_OUT_EN != 0 { self.conf & IDLE_OUT_LV != 0 } else { self.level }
    }
    /// Adds a pulse to the wave, chopped by the carrier if there is one (TRM 37.3.4.2).
    fn add(&mut self, high: bool, ticks: Ticks, carrier: Option<(Ticks, Ticks)>) {
        let start = self.length;
        let mut put = |at: Ticks, level: bool| {
            if self.level != level || self.edges.is_empty() {
                self.edges.push((ns(at) as u32, level));
                if self.by_edges {
                    self.steps.push_back((self.from + at, level));
                }
                self.level = level;
            }
        };
        if let Some((on, off)) = carrier.filter(|_| high == (self.conf & CARRIER_OUT_LV != 0)) {
            let mut at = 0;
            while at < ticks {
                put(start + at, true);
                if at + on < ticks {
                    put(start + at + on, false);
                }
                at += (on + off).max(1);
            }
        } else {
            put(start, high);
        }
        self.length += ticks;
    }
}

impl Soc {
    pub(crate) fn rmt_reset(&mut self, mem: &mut Memory) {
        let memory = self.rmt.memory; // not touched by the reset
        self.rmt = Rmt { memory, ..Rmt::default() };
        for n in 0..CHANNELS {
            self.gpio_drive(mem, signal::RMT + n, Some(Drive::Low));
        }
        self.rmt_schedule();
        self.pump(mem);
    }

    fn rmt_schedule(&mut self) {
        let r = &self.rmt;
        let edges = r.tx.iter().map(|t| t.steps.front().map_or(NEVER, |(at, _)| *at));
        let at = r.tx.iter().map(|t| t.due).chain(r.rx.iter().map(|r| r.due)).chain(edges).fold(NEVER, Ticks::min);
        self.events.set(slot::RMT, at);
        self.set_source(source::RMT, self.rmt.raw & self.rmt.ena != 0);
    }

    /// Level of a transmitter that does nothing.
    fn rmt_idle(&mut self, mem: &mut Memory, n: usize) {
        let high = self.rmt.tx[n].idle_level();
        self.gpio_drive(mem, signal::RMT + n, Some(Drive::from(high)));
    }

    fn rmt_start(&mut self, mem: &mut Memory, n: usize) {
        let t = &mut self.rmt.tx[n];
        t.level = t.conf & IDLE_OUT_EN != 0 && t.conf & IDLE_OUT_LV != 0;
        t.sending = true;
        t.loops = 0;
        self.rmt_begin(n);
        self.rmt_read_ahead(mem, n);
        self.rmt_schedule();
    }
    /// A new wave starts now.
    fn rmt_begin(&mut self, n: usize) {
        let by_edges = self.gpio.is_watched(signal::RMT + n);
        let t = &mut self.rmt.tx[n];
        t.by_edges = by_edges;
        (t.from, t.length, t.announced) = (self.now, 0, false);
        t.edges.clear();
    }

    /// Reads pulses until something happens that the firmware can notice.
    fn rmt_read_ahead(&mut self, mem: &mut Memory, n: usize) {
        let apb = self.clocks.apb;
        let (conf, duty) = (self.rmt.tx[n].conf, self.rmt.tx[n].carrier);
        let (div, size) = (conf >> 8, self.rmt.tx[n].size());
        let carrier = (conf & CARRIER_EN != 0).then(|| {
            // counted in cycles of rmt_sclk
            (self.rmt.source(u64::from(duty >> 16) + 1, apb), self.rmt.source(u64::from(duty & 0xFFFF) + 1, apb))
        });
        let limit = (self.rmt.tx[n].limit & 0x1FF).max(1);
        let next = 'read: loop {
            let word = if conf & TX_DMA != 0 && n == 3 {
                let mut bytes = [0; 4];
                self.gdma_take(mem, dma_peripheral::RMT, &mut bytes);
                u32::from_le_bytes(bytes)
            } else {
                if self.rmt.tx[n].at >= size {
                    if conf & MEM_TX_WRAP_EN == 0 {
                        break Next::Overrun;
                    }
                    self.rmt.tx[n].at = 0;
                }
                self.rmt.memory[(n * BLOCK + self.rmt.tx[n].at) % WORDS]
            };
            for half in [word & 0xFFFF, word >> 16] {
                let duration = half & 0x7FFF;
                let ticks = self.rmt.channel(duration, div, apb);
                let t = &mut self.rmt.tx[n];
                if duration == 0 {
                    // the level of the end marker is the one afterwards
                    t.add(half >> 15 != 0, 0, None);
                    break 'read Next::End;
                }
                t.add(half >> 15 != 0, ticks, carrier);
            }
            let t = &mut self.rmt.tx[n];
            t.at += 1;
            t.since_limit += 1;
            if t.since_limit == limit {
                t.since_limit = 0;
                break Next::Threshold;
            }
        };
        let t = &mut self.rmt.tx[n];
        (t.next, t.due) = (next, t.from + t.length);
        if next != Next::Threshold && t.from == self.now {
            self.rmt_send(mem, n); // all of it is known now
        }
    }

    /// Puts the wave on the board.
    fn rmt_send(&mut self, mem: &mut Memory, n: usize) {
        let t = &mut self.rmt.tx[n];
        if std::mem::replace(&mut t.announced, true) || t.length == 0 || t.by_edges {
            return;
        }
        let edges = std::mem::take(&mut t.edges);
        let idle_high = t.idle_level();
        let wave = Wave { start: ns(t.from), length: ns(t.length), idle_high, edges };
        self.gpio_send_wave(mem, signal::RMT + n, &wave);
        self.rmt.tx[n].edges = wave.edges; // keep the storage
    }

    pub(crate) fn rmt_event(&mut self, mem: &mut Memory) {
        for n in 0..CHANNELS {
            while let Some((_, high)) = self.rmt.tx[n].steps.pop_front_if(|(at, _)| *at <= self.now) {
                self.gpio_drive(mem, signal::RMT + n, Some(Drive::from(high)));
            }
            if self.rmt.tx[n].due <= self.now {
                self.rmt.tx[n].due = NEVER;
                match self.rmt.tx[n].next {
                    Next::Nothing | Next::Together => {}
                    Next::Threshold => {
                        self.rmt.raw |= 1 << (TX_THR + n as u32);
                        self.rmt_read_ahead(mem, n);
                    }
                    Next::End | Next::Overrun => self.rmt_finished(mem, n),
                }
            }
            if self.rmt.rx[n].due <= self.now {
                self.rmt.rx[n].due = NEVER;
                self.rmt_received(mem, n);
            }
        }
        self.rmt_schedule();
        self.pump(mem);
    }

    fn rmt_finished(&mut self, mem: &mut Memory, n: usize) {
        self.rmt_send(mem, n);
        let bit = n as u32;
        let t = &mut self.rmt.tx[n];
        t.at = 0;
        if t.conf & TX_CONTI_MODE != 0 && t.sending {
            t.loops += 1;
            let mut goes_on = t.length > 0;
            if t.limit & LOOP_CNT_EN != 0 && t.loops >= (t.limit >> 9 & 0x3FF).max(1) {
                t.loops = 0;
                goes_on &= t.limit & LOOP_STOP_EN == 0;
                self.rmt.raw |= 1 << (TX_LOOP + bit);
            }
            if goes_on {
                self.rmt_begin(n);
                self.rmt_read_ahead(mem, n);
                return;
            }
        }
        let t = &mut self.rmt.tx[n];
        t.sending = false;
        self.rmt.raw |= if t.next == Next::Overrun { 1 << (TX_ERR + bit) } else { 1 << (TX_END + bit) };
        self.rmt_idle(mem, n);
    }

    /// The input of receiver `n` moved.
    pub(crate) fn rmt_input(&mut self, mem: &mut Memory, n: usize, high: bool) {
        let apb = self.clocks.apb;
        let conf = self.rmt.rx[n].conf;
        if conf[1] & RX_EN == 0 {
            return;
        }
        let filter = if conf[1] & RX_FILTER_EN != 0 { u64::from(conf[1] >> 5 & 0xFF) } else { 0 };
        let shortest = self.rmt.source(filter, apb);
        let idle = self.rmt.rx_ticks(n, conf[0] >> 8 & 0x7FFF, apb);
        let unit = self.rmt.rx_ticks(n, 1, apb).max(1);
        if let Some(from) = self.rmt.rx[n].edge {
            if self.now - from < shortest {
                return;
            }
            let level = self.rmt.rx[n].level;
            let cycles = ((self.now - from + unit / 2) / unit).clamp(1, 0x7FFF) as u32;
            self.rmt_store(mem, n, cycles | u32::from(level) << 15);
        }
        let r = &mut self.rmt.rx[n];
        (r.edge, r.level) = (Some(self.now), high);
        r.due = self.now + idle;
        self.rmt_schedule();
    }

    /// No edge for `IDLE_THRES` cycles: the end, marked by a pulse without length (TRM 37.3.5).
    fn rmt_received(&mut self, mem: &mut Memory, n: usize) {
        let level = self.rmt.rx[n].level;
        self.rmt_store(mem, n, u32::from(level) << 15);
        self.rmt.rx[n].edge = None;
        self.rmt.raw |= 1 << (RX_END + n as u32);
        if self.rmt.rx[n].conf[0] & RX_DMA != 0 && n == 3 {
            self.gdma_give(mem, dma_peripheral::RMT, &[], true);
        }
    }

    fn rmt_store(&mut self, mem: &mut Memory, n: usize, pulse: u32) {
        let block = (self.chip.rmt_receivers + n) * BLOCK;
        let r = &mut self.rmt.rx[n];
        let size = (r.conf[0] >> 24 & 15).max(1) as usize * BLOCK;
        let dma = r.conf[0] & RX_DMA != 0 && n == 3;
        let word = r.pulses / 2;
        if word >= size && r.conf[1] & MEM_RX_WRAP_EN == 0 && !dma {
            self.rmt.raw |= 1 << (RX_ERR + n as u32);
            return;
        }
        let entry = &mut self.rmt.memory[(block + word % size) % WORDS];
        let first = r.pulses.is_multiple_of(2);
        *entry = if first { pulse } else { *entry | pulse << 16 };
        let entry = *entry;
        r.pulses += 1;
        if first && pulse & 0x7FFF != 0 {
            return; // the other half is to come
        }
        if dma {
            self.gdma_give(mem, dma_peripheral::RMT, &entry.to_le_bytes(), false);
        } else if (r.pulses as u32).div_ceil(2).is_multiple_of((r.limit & 0x1FF).max(1)) {
            self.rmt.raw |= 1 << (RX_THR + n as u32);
        }
    }

    pub(crate) fn rmt_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        let r = &mut self.rmt;
        let n = (offset / 4 % 4) as usize;
        match offset {
            RAM.. => r.memory.get((offset - RAM) as usize / 4).copied().unwrap_or(0),
            0x00..0x20 => {
                let channel = offset as usize / 4;
                let word = r.memory[(channel * BLOCK + r.fifo[channel]) % WORDS];
                r.fifo[channel] += 1;
                word
            }
            0x20..0x30 => r.tx[n].conf,
            0x30..0x50 => r.rx[(offset - 0x30) as usize / 8].conf[offset as usize / 4 % 2],
            // the memory is addressed from its beginning, not from that of the channel
            0x50..0x60 => {
                let t = &r.tx[n];
                (n * BLOCK + t.at % t.size()) as u32 | ((n * BLOCK + r.fifo[n]) as u32) << 11 | u32::from(t.sending) << 22
            }
            0x60..0x70 => {
                let receiver = &r.rx[n];
                let base = (self.chip.rmt_receivers + n) * BLOCK;
                let size = (receiver.conf[0] >> 24 & 15).max(1) as usize * BLOCK;
                (base + receiver.pulses.div_ceil(2) % (size + 1)) as u32
                    | ((base + r.fifo[CHANNELS + n]) as u32) << 11
                    | u32::from(receiver.edge.is_some()) << 22
            }
            0x70 => r.raw,
            0x74 => r.raw & r.ena,
            0x78 => r.ena,
            0x80..0x90 => r.tx[n].carrier,
            0x90..0xA0 => r.rx[n].demodulation,
            0xA0..0xB0 => r.tx[n].limit,
            0xB0..0xC0 => r.rx[n].limit,
            0xC0 => r.sys_conf,
            0xC4 => r.tx_sim,
            0xCC => 0x210_1181,
            _ => 0,
        }
    }

    pub(crate) fn rmt_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let r = &mut self.rmt;
        let n = (offset / 4 % 4) as usize;
        match offset {
            RAM.. => {
                if let Some(word) = r.memory.get_mut((offset - RAM) as usize / 4) {
                    *word = value;
                }
            }
            0x00..0x20 => {
                let channel = offset as usize / 4;
                r.memory[(channel * BLOCK + r.fifo[channel]) % WORDS] = value;
                r.fifo[channel] += 1;
            }
            0x20..0x30 => self.rmt_write_tx(mem, n, value),
            0x30..0x50 => self.rmt_write_rx(mem, (offset - 0x30) as usize / 8, offset as usize / 4 % 2, value),
            0x78 => {
                r.ena = value & 0x3FFF_FFFF;
                self.rmt_schedule();
            }
            0x7C => {
                r.raw &= !value;
                self.rmt_schedule();
            }
            0x80..0x90 => r.tx[n].carrier = value,
            0x90..0xA0 => r.rx[n].demodulation = value,
            0xA0..0xB0 => {
                r.tx[n].limit = value & !LOOP_COUNT_RESET;
                if value & LOOP_COUNT_RESET != 0 {
                    r.tx[n].loops = 0;
                }
            }
            0xB0..0xC0 => r.rx[n].limit = value,
            0xC0 => r.sys_conf = value,
            0xC4 => {
                r.tx_sim = value;
                self.rmt_start_together(mem);
                self.pump(mem);
            }
            _ => {}
        }
    }

    fn rmt_write_tx(&mut self, mem: &mut Memory, n: usize, value: u32) {
        let t = &mut self.rmt.tx[n];
        t.conf = value & !TX_PULSES;
        if value & MEM_RD_RST != 0 {
            (t.at, t.since_limit) = (0, 0);
        }
        if value & TX_STOP != 0 {
            (t.sending, t.due, t.next) = (false, NEVER, Next::Nothing);
            t.steps.clear();
            self.rmt_schedule();
        }
        if value & 1 << 2 != 0 {
            self.rmt.fifo[n] = 0;
        }
        if !self.rmt.tx[n].sending {
            self.rmt_idle(mem, n);
        }
        if value & TX_START != 0 {
            if self.rmt.is_tied(n) {
                self.rmt.tx[n].next = Next::Together;
                self.rmt_start_together(mem);
            } else {
                self.rmt_start(mem, n);
            }
        }
        self.pump(mem);
    }

    /// Transmitters that are tied together start when the last of them is started (TRM 37.3.4.5).
    fn rmt_start_together(&mut self, mem: &mut Memory) {
        if (0..CHANNELS).any(|n| self.rmt.is_tied(n) && self.rmt.tx[n].next != Next::Together) {
            return;
        }
        for n in 0..CHANNELS {
            if self.rmt.is_tied(n) {
                self.rmt_start(mem, n);
            }
        }
    }

    fn rmt_write_rx(&mut self, mem: &mut Memory, n: usize, register: usize, value: u32) {
        let r = &mut self.rmt.rx[n];
        if register == 0 {
            r.conf[0] = value;
            return;
        }
        let started = value & !r.conf[1] & RX_EN != 0;
        r.conf[1] = value & !RX_PULSES;
        if value & MEM_WR_RST != 0 {
            r.pulses = 0;
        }
        if value & RX_EN == 0 || started {
            (r.edge, r.due) = (None, NEVER);
        }
        if started {
            r.conf[1] |= MEM_OWNER;
            if r.conf[0] & DEMODULATE != 0 {
                self.report_feature(Unit::Rmt, "removing a carrier from the input");
            }
            if let Some(pin) = self.gpio.input_pad(signal::RMT + n) {
                self.fabric.want_edges(pin, true); // of bursts as well, not only plain levels
                self.pump(mem);
            }
        }
        if value & 1 << 2 != 0 {
            self.rmt.fifo[CHANNELS + n] = 0;
        }
        self.rmt_schedule();
    }
}
