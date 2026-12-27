//! I2S0 and I2S1 as masters (TRM chapter 28): stereo frames out and in, and PDM microphones. Owner: espio.
//!
//! Samples travel in runs: one event per DMA buffer, or every five milliseconds, whichever is shorter. The wires carry
//! whole frames or the bits of a microphone. More than two channels per frame, slave mode, PDM output and A-law have no
//! model.
use crate::clock::{TICK_HZ, Ticks};
use crate::events::{NEVER, slot};
use crate::gdma::dma_peripheral;
use crate::gpio::{Drive, signal};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::pdm;
use crate::soc::{Soc, Unit};
use board::{Clock, I2sFrame, PinId};

// Interrupts
const RX_DONE: u32 = 1;
const TX_DONE: u32 = 1 << 1;

// I2S_RX_CONF_REG and I2S_TX_CONF_REG, which have most bits in common
const RESET: u32 = 1;
const FIFO_RESET: u32 = 1 << 1;
const START: u32 = 1 << 2;
const SLAVE_MOD: u32 = 1 << 3;
const CHAN_EQUAL: u32 = 1 << 6;
const BIG_ENDIAN: u32 = 1 << 7;
const UPDATE: u32 = 1 << 8;
const PCM_BYPASS: u32 = 1 << 12;
const TX_STOP_EN: u32 = 1 << 13;
const LEFT_ALIGN: u32 = 1 << 15;
const FILL_24: u32 = 1 << 16;
const WS_IDLE_POL: u32 = 1 << 17;
const BIT_ORDER: u32 = 1 << 18;
const PDM_EN: u32 = 1 << 20;
const PDM2PCM_EN: u32 = 1 << 21;
const PDM_SINC_DSR_16_EN: u32 = 1 << 22;
const SIG_LOOPBACK: u32 = 1 << 27;
// CONF1, CLKM_CONF, TDM_CTRL
const MSB_SHIFT: u32 = 1 << 29;
const CLK_ACTIVE: u32 = 1 << 26;
const MCLK_SEL: u32 = 1 << 29;
const TDM_SKIP_MSK_EN: u32 = 1 << 20;

// Offsets for the receiver; the transmitter's are 4 higher
const CONF: usize = 0x20;
const CONF1: usize = 0x28;
const CLKM: usize = 0x30;
const DIV: usize = 0x38;
const TDM: usize = 0x50;

const EOF_NUM: usize = 0x64;
const SINGLE_DATA: usize = 0x68;

/// Longest run of samples in one event.
const RUN: Ticks = TICK_HZ / 200;
const RX: usize = 0;
const TX: usize = 1;

/// One direction while it runs.
#[derive(Debug, Clone)]
struct Stream {
    running: bool,
    /// Frame 0 began then. The end of a run is computed from it, so that nothing drifts.
    from: Ticks,
    done: u64,
    /// Frames of the present run, and when it ends.
    run: u64,
    at: Ticks,
}

const STOPPED: Stream = Stream { running: false, from: 0, done: 0, run: 0, at: NEVER };

#[derive(Debug)]
pub(crate) struct I2s {
    regs: [u32; 0x84 / 4],
    raw: u32,
    ena: u32,
    streams: [Stream; 2],
    /// Bytes received since the last frame ended for the DMA.
    in_frame: u32,
    /// The last frame sent, which goes on when there is nothing new.
    last: [i32; 2],
    /// The last bits of the two microphones.
    windows: [[u8; pdm::WINDOW]; 2],
    /// Storage that is used again.
    frames: Vec<I2sFrame>,
    answers: Vec<[i32; 2]>,
    bytes: Vec<u8>,
}

impl Default for I2s {
    fn default() -> Self {
        let mut regs = [0; 0x84 / 4];
        let conf1 = 1 << 29 | 0xF << 24 | 0xF << 18 | 0xF << 13 | 6 << 7;
        for (offset, value) in [
            (0x20, 1 << 15 | 1 << 12 | 1 << 10 | 1 << 9),
            (0x24, 1 << 15 | 1 << 13 | 1 << 12 | 1 << 9),
            (0x28, conf1),
            (0x2C, conf1 | 1 << 30),
            (0x30, 2),
            (0x34, 2),
            (0x40, 2 << 1),
            (0x44, 480 << 10 | 0x3C0),
            (0x50, 0xFFFF),
            (0x54, 0xFFFF),
            (0x60, 1 << 11 | 0x10),
            (0x64, 0x40),
            (0x80, 0x200_3070),
        ] {
            regs[offset / 4] = value;
        }
        Self {
            regs,
            raw: 0,
            ena: 0,
            streams: [STOPPED; 2],
            in_frame: 0,
            last: [0; 2],
            windows: [[0x55; pdm::WINDOW]; 2],
            frames: Vec::new(),
            answers: Vec::new(),
            bytes: Vec::new(),
        }
    }
}

/// How samples lie in memory and on the wire, for one direction (TRM 28.9.1 and 28.10.2).
#[derive(Debug, Clone, Copy)]
struct Format {
    /// Significant bits, bytes in memory, and clocks per slot.
    bits: u32,
    bytes: usize,
    slot: u32,
    left_align: bool,
    big_endian: bool,
    lsb_first: bool,
}

impl Format {
    /// Clocks before the first bit when the sample is at the end of its slot.
    fn gap(self) -> u32 {
        if self.left_align { 0 } else { self.slot.saturating_sub(self.bits) }
    }
    /// Place in memory of byte `n`, counted from the lowest.
    fn place(self, n: usize) -> usize {
        if self.big_endian { (self.bits / 8) as usize - 1 - n } else { n }
    }
    /// A sample from memory as it goes over the wire: the first bit on top.
    fn load(self, data: &[u8]) -> i32 {
        let value = (0..(self.bits / 8) as usize).fold(0, |sum, n| sum | u32::from(data[self.place(n)]) << (n * 8));
        let wire = if self.lsb_first { value.reverse_bits() } else { value << (32 - self.bits) };
        (wire >> self.gap()) as i32
    }
    fn store(self, wire: i32, out: &mut Vec<u8>) {
        let wire = (wire as u32) << self.gap();
        let ones = u32::MAX >> (32 - self.bits);
        let value = if self.lsb_first { wire.reverse_bits() & ones } else { wire >> (32 - self.bits) };
        let start = out.len();
        out.resize(start + self.bytes, 0);
        for n in 0..(self.bits / 8) as usize {
            out[start + self.place(n)] = (value >> (n * 8)) as u8;
        }
    }
}

impl I2s {
    fn reg(&self, offset: usize, direction: usize) -> u32 {
        self.regs[offset / 4 + direction]
    }
    /// Period of the master clock (`I2Sn_TX/RX_CLK`) in ticks: numerator and denominator (TRM 28.6). `None` while it is
    /// off.
    fn master_clock(&self, direction: usize) -> Option<(u64, u64)> {
        let (conf, div) = (self.reg(CLKM, direction), u64::from(self.reg(DIV, direction)));
        if conf & CLK_ACTIVE == 0 {
            return None;
        }
        // XTAL_CLK, PLL_D2_CLK (240 MHz), PLL_F160M_CLK; 3 is a clock from outside
        let source = [12, 2, 3].get((conf >> 27 & 3) as usize).copied()?;
        let whole = match u64::from(conf & 0xFF) {
            0 => 256,
            1 => 2,
            n => n,
        };
        let (x, y, z) = (div >> 18 & 0x1FF, div >> 9 & 0x1FF, div & 0x1FF);
        if z == 0 {
            return Some((source * whole, 1));
        }
        let denominator = z * (x + 1) + y;
        let numerator = if div >> 27 & 1 != 0 { denominator - z } else { z };
        Some((source * (whole * denominator + numerator), denominator))
    }
    /// Ticks per frame, or per sample of a microphone, as a fraction.
    fn frame_time(&self, direction: usize) -> Option<(u64, u64)> {
        let (ticks, denominator) = self.master_clock(direction)?;
        let conf1 = u64::from(self.reg(CONF1, direction));
        // a period of WS has HALF_SAMPLE_BITS twice; a microphone gets WS as its clock, two of BCK each
        let clocks = if direction == RX && self.is_pdm() { self.pdm_bytes() as u64 * 16 } else { (conf1 >> 18 & 0x3F) * 2 + 2 };
        Some((ticks * ((conf1 >> 7 & 0x3F) + 1) * clocks, denominator))
    }
    fn format(&self, direction: usize) -> Format {
        let (conf, conf1) = (self.reg(CONF, direction), self.reg(CONF1, direction));
        let bits = ((conf1 >> 13 & 0x1F) + 1).next_multiple_of(8);
        Format {
            bits,
            bytes: if bits == 24 && conf & FILL_24 != 0 { 4 } else { (bits / 8) as usize },
            slot: (conf1 >> 24 & 0x1F) + 1,
            left_align: conf & LEFT_ALIGN != 0,
            big_endian: conf & BIG_ENDIAN != 0,
            lsb_first: conf & BIT_ORDER != 0,
        }
    }
    /// The receiver listens to microphones with one-bit outputs.
    fn is_pdm(&self) -> bool {
        self.reg(CONF, RX) & PDM_EN != 0
    }
    /// Bytes of such a bit stream per sample.
    fn pdm_bytes(&self) -> usize {
        if self.reg(CONF, RX) & PDM_SINC_DSR_16_EN != 0 { 16 } else { 8 }
    }
    /// Channels with data of their own.
    fn channels(&self, direction: usize) -> [bool; 2] {
        let control = self.reg(TDM, direction);
        let second = control >> 16 & 15 > 0 || direction == RX && self.is_pdm();
        [control & 1 != 0, control & 2 != 0 && second]
    }
    /// Channels that take a place in memory. Skipped ones do.
    fn stored(&self, direction: usize) -> [bool; 2] {
        let skips = direction == TX && self.reg(TDM, TX) & TDM_SKIP_MSK_EN != 0;
        if skips { [true; 2] } else { self.channels(direction) }
    }
    fn frame_bytes(&self, direction: usize) -> usize {
        self.stored(direction).iter().filter(|on| **on).count() * self.format(direction).bytes
    }
    /// The receiver works on the clock and select of the transmitter: both happen at once.
    fn is_duplex(&self) -> bool {
        self.reg(CONF, TX) & SIG_LOOPBACK != 0 && self.streams[TX].running && self.streams[RX].running && !self.is_pdm()
    }
    fn rate(&self, direction: usize) -> u32 {
        self.frame_time(direction).map_or(0, |(ticks, denominator)| ((TICK_HZ * denominator + ticks / 2) / ticks) as u32)
    }
    /// A frame of silence in the format of a direction.
    fn blank(&self, direction: usize) -> I2sFrame {
        let format = self.format(direction);
        let delayed = self.reg(CONF1, direction) & MSB_SHIFT != 0;
        let (bits, slot) = (format.bits as u8, format.slot as u8);
        I2sFrame { left: 0, right: 0, rate: self.rate(direction), bits, slot, delayed }
    }
    /// The first channel goes out while WS rests. That is the left one, low, unless told otherwise.
    fn order(&self, direction: usize, channels: [i32; 2]) -> [i32; 2] {
        let [first, second] = channels;
        if self.reg(CONF, direction) & WS_IDLE_POL != 0 { [second, first] } else { channels }
    }
}

impl Soc {
    pub(crate) fn i2s_reset(&mut self, mem: &mut Memory, n: usize) {
        self.i2s[n] = I2s::default();
        self.i2s_master_clock(mem, n);
        self.i2s_schedule(n);
        self.pump(mem);
    }

    fn i2s_schedule(&mut self, n: usize) {
        let i = &self.i2s[n];
        self.events.set(slot::I2S + n, i.streams[RX].at.min(i.streams[TX].at));
        self.set_source(source::I2S + n, self.i2s[n].raw & self.i2s[n].ena != 0);
    }

    /// `MCLK` runs by itself while its source is on.
    fn i2s_master_clock(&mut self, mem: &mut Memory, n: usize) {
        let direction = if self.i2s[n].reg(CLKM, RX) & MCLK_SEL != 0 { RX } else { TX };
        let drive = self.i2s[n].master_clock(direction).map_or(Drive::Low, |(ticks, denominator)| {
            // in 32nds of a hertz, which fits and is closer than any crystal
            let hertz = (TICK_HZ * denominator * 32 + ticks / 2) / ticks;
            Drive::Clock(Clock { start: self.ns(), rising: true, hertz: hertz as u32, divider: 32 })
        });
        self.gpio_drive(mem, signal::I2S_MCLK[n], Some(drive));
    }

    fn i2s_start(&mut self, mem: &mut Memory, n: usize, direction: usize) {
        let unit = Unit::I2s(n as u8);
        let conf = self.i2s[n].reg(CONF, direction);
        let shares = direction == RX && self.i2s[n].reg(CONF, TX) & SIG_LOOPBACK != 0;
        if conf & SLAVE_MOD != 0 && !shares {
            let side = ["the receiver", "the transmitter"][direction];
            self.report_feature(unit, &format!("{side} as a slave of another clock"));
            return;
        }
        let microphone = direction == RX && conf & PDM_EN != 0;
        for (used, what) in [
            (direction == TX && conf & PDM_EN != 0, "PDM output"),
            (microphone && conf & PDM2PCM_EN == 0, "PDM input without the conversion to samples"),
            (!microphone && self.i2s[n].reg(TDM, direction) >> 16 & 15 > 1, "more than two channels per frame"),
            (conf & PCM_BYPASS == 0, "A-law and u-law"),
        ] {
            if used {
                self.report_feature(unit, what);
            }
        }
        self.i2s[n].streams[direction] = Stream { running: true, from: self.now, ..STOPPED };
        self.i2s_next(mem, n, direction);
    }

    /// Plans the next run of a direction: until its DMA buffer is done, but not too long.
    fn i2s_next(&mut self, mem: &mut Memory, n: usize, direction: usize) {
        let left = self.gdma_until_done(mem, dma_peripheral::I2S + n, direction == TX);
        let i = &mut self.i2s[n];
        i.streams[direction].at = NEVER;
        let follows = direction == RX && i.is_duplex();
        let time = i.frame_time(direction).filter(|_| i.streams[direction].running && !follows);
        let Some((ticks, denominator)) = time else { return };
        if left == 0 && direction == TX && i.reg(CONF, TX) & TX_STOP_EN != 0 {
            i.raw |= TX_DONE; // clock and data stand still until there is something to send
            return;
        }
        let left = if direction == RX { left.min((i.regs[EOF_NUM / 4].max(1) - i.in_frame) as usize) } else { left };
        let longest = (RUN * denominator / ticks).max(1);
        let frame = i.frame_bytes(direction).max(1);
        let stream = &mut i.streams[direction];
        stream.run = if left == 0 { longest } else { longest.min((left / frame).max(1) as u64) };
        stream.at = stream.from + ((stream.done + stream.run) * ticks).div_ceil(denominator);
    }

    /// The DMA has got new buffers for a direction.
    pub(crate) fn i2s_dma_ready(&mut self, mem: &mut Memory, n: usize, direction: usize) {
        let stream = &mut self.i2s[n].streams[direction];
        if stream.running && stream.at == NEVER {
            (stream.from, stream.done) = (self.now, 0);
            self.i2s_next(mem, n, direction);
            self.i2s_schedule(n);
        }
    }

    pub(crate) fn i2s_event(&mut self, mem: &mut Memory, n: usize) {
        self.fabric.advance_to(self.ns());
        for direction in [TX, RX] {
            let stream = &mut self.i2s[n].streams[direction];
            if stream.at > self.now {
                continue;
            }
            stream.done += stream.run;
            let count = stream.run as usize;
            match direction {
                TX => self.i2s_send(mem, n, count),
                _ if self.i2s[n].is_pdm() => self.i2s_microphone(mem, n, count),
                _ => self.i2s_listen(mem, n, count),
            }
            self.i2s_next(mem, n, direction);
        }
        self.pump(mem);
        self.i2s_schedule(n);
    }

    fn i2s_send(&mut self, mem: &mut Memory, n: usize, count: usize) {
        let i = &mut self.i2s[n];
        let (format, size) = (i.format(TX), i.frame_bytes(TX));
        let (enabled, stored, blank) = (i.channels(TX), i.stored(TX), i.blank(TX));
        let (equal, single) = (i.reg(CONF, TX) & CHAN_EQUAL != 0, i.regs[SINGLE_DATA / 4] as i32);
        let (mut bytes, mut frames) = (std::mem::take(&mut i.bytes), std::mem::take(&mut i.frames));
        bytes.resize(count * size, 0);
        frames.clear();
        let got = self.gdma_take(mem, dma_peripheral::I2S + n, &mut bytes);
        let i = &mut self.i2s[n];
        for frame in 0..count {
            if size > 0 && (frame + 1) * size <= got {
                let mut samples = bytes[frame * size..][..size].chunks_exact(format.bytes);
                let mut wire = [single; 2];
                for channel in 0..2 {
                    let sample = if stored[channel] { samples.next() } else { None };
                    if let Some(sample) = sample.filter(|_| enabled[channel]) {
                        wire[channel] = format.load(sample);
                    } else if equal && channel > 0 {
                        wire[channel] = wire[channel - 1];
                    }
                }
                i.last = i.order(TX, wire);
            }
            frames.push(I2sFrame { left: i.last[0], right: i.last[1], ..blank });
        }
        let duplex = i.is_duplex();
        let pins = signal::I2S_TX[n].map(|s| self.gpio.output_pad(s));
        let input = self.gpio.input_pad(signal::I2S_RX_SD[n]).filter(|_| duplex);
        self.i2s_wires(mem, n, pins, input, &frames, duplex);
        (self.i2s[n].bytes, self.i2s[n].frames) = (bytes, frames);
    }

    /// Frames without data of our own, for a chip that sends.
    fn i2s_listen(&mut self, mem: &mut Memory, n: usize, count: usize) {
        let mut frames = std::mem::take(&mut self.i2s[n].frames);
        frames.clear();
        frames.resize(count, self.i2s[n].blank(RX));
        let [clock, select] = signal::I2S_RX[n].map(|s| self.gpio.output_pad(s));
        let input = self.gpio.input_pad(signal::I2S_RX_SD[n]);
        self.i2s_wires(mem, n, [clock, select, None], input, &frames, true);
        self.i2s[n].frames = frames;
    }

    /// Puts frames on the wires, and what comes back into memory if somebody `keeps` it.
    fn i2s_wires(
        &mut self,
        mem: &mut Memory,
        n: usize,
        pins: [Option<PinId>; 3],
        input: Option<PinId>,
        frames: &[I2sFrame],
        keeps: bool,
    ) {
        let i = &mut self.i2s[n];
        let (mut answers, mut bytes) = (std::mem::take(&mut i.answers), Vec::new());
        answers.clear();
        answers.resize(frames.len(), [0; 2]);
        self.board_i2s(n, pins, input, frames, &mut answers);
        if keeps {
            let i = &self.i2s[n];
            let (format, enabled) = (i.format(RX), i.channels(RX));
            for answer in &answers {
                let wire = i.order(RX, *answer);
                (0..2).filter(|c| enabled[*c]).for_each(|c| format.store(wire[c], &mut bytes));
            }
            self.i2s_give(mem, n, &bytes);
        }
        self.i2s[n].answers = answers;
    }

    /// Hands received bytes to the DMA, in frames of `RX_EOF_NUM` bytes.
    fn i2s_give(&mut self, mem: &mut Memory, n: usize, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            let i = &mut self.i2s[n];
            let length = i.regs[EOF_NUM / 4].max(1);
            let (now, later) = bytes.split_at(bytes.len().min((length - i.in_frame) as usize));
            i.in_frame += now.len() as u32;
            let last = i.in_frame >= length;
            if last {
                i.in_frame = 0;
                i.raw |= RX_DONE;
            }
            self.gdma_give(mem, dma_peripheral::I2S + n, now, last);
            bytes = later;
        }
    }

    /// Samples from one-bit microphones. Their clock comes out on the pad of WS (TRM 28.10.1.2).
    fn i2s_microphone(&mut self, mem: &mut Memory, n: usize, count: usize) {
        let i = &self.i2s[n];
        let (enabled, size) = (i.channels(RX), i.pdm_bytes());
        let format = Format { left_align: true, ..i.format(RX) };
        let hz = i.rate(RX) * size as u32 * 8;
        let clock = self.gpio.output_pad(signal::I2S_RX[n][1]);
        let data = self.gpio.input_pad(signal::I2S_RX_SD[n]);
        let (mut samples, mut bits) = (vec![[0; 2]; count], vec![0; count * size]);
        for channel in (0..2).filter(|c| enabled[*c]) {
            // channel 0 takes the microphone whose select pin is high, which sends on the rising edge (`i2s_types.h`)
            self.board_pdm(n, clock, data, hz, channel == 0, &mut bits);
            let window = &mut self.i2s[n].windows[channel];
            for (sample, bits) in samples.iter_mut().zip(bits.chunks_exact(size)) {
                sample[channel] = pdm::sample(window, bits);
            }
        }
        let mut bytes = Vec::with_capacity(count * 2 * format.bytes);
        for sample in &samples {
            (0..2).filter(|c| enabled[*c]).for_each(|c| format.store(sample[c], &mut bytes));
        }
        self.i2s_give(mem, n, &bytes);
    }

    /// Stands in for `Fabric::i2s_frames` until the board has it.
    #[allow(clippy::needless_pass_by_ref_mut)]
    fn board_i2s(&mut self, n: usize, _: [Option<PinId>; 3], _: Option<PinId>, frames: &[I2sFrame], answers: &mut [[i32; 2]]) {
        #[cfg(test)]
        crate::tests::i2s::carry(frames, answers);
        let _ = (frames, answers);
        self.report_feature(Unit::I2s(n as u8), "sound on the wires");
    }
    /// Stands in for `Fabric::pdm_bits`.
    fn board_pdm(&mut self, n: usize, _: Option<PinId>, _: Option<PinId>, hz: u32, rising: bool, bits: &mut [u8]) {
        bits.fill(0x55);
        #[cfg(test)]
        crate::tests::i2s::microphone(hz, rising, bits);
        let _ = (hz, rising);
        self.report_feature(Unit::I2s(n as u8), "sound on the wires");
    }

    pub(crate) fn i2s_read(&mut self, _mem: &mut Memory, n: usize, offset: u32) -> u32 {
        let i = &self.i2s[n];
        match offset {
            0x0C => i.raw,
            0x10 => i.raw & i.ena,
            0x14 => i.ena,
            0x6C => u32::from(i.streams[TX].at == NEVER),
            _ => i.regs.get(offset as usize / 4).copied().unwrap_or(0),
        }
    }

    pub(crate) fn i2s_write(&mut self, mem: &mut Memory, n: usize, offset: u32, value: u32) {
        let i = &mut self.i2s[n];
        match offset {
            0x14 => i.ena = value & 15,
            0x18 => i.raw &= !value,
            0x0C | 0x10 | 0x6C | 0x80 => return,
            0x20 | 0x24 => {
                let direction = offset as usize / 4 % 2;
                let before = std::mem::replace(&mut i.regs[offset as usize / 4], value & !UPDATE);
                if value & (RESET | FIFO_RESET) != 0 && direction == RX {
                    i.in_frame = 0;
                }
                if (before ^ value) & START == 0 {
                    return;
                }
                if value & START == 0 {
                    i.streams[direction] = STOPPED;
                } else {
                    self.i2s_start(mem, n, direction);
                }
                // the other direction may have to make its clock itself now, or has got one
                let other = &mut self.i2s[n].streams[1 - direction];
                if other.running && direction == TX {
                    (other.from, other.done) = (self.now, 0);
                    self.i2s_next(mem, n, RX);
                }
            }
            _ => {
                let Some(register) = i.regs.get_mut(offset as usize / 4) else { return };
                *register = value;
                if (0x30..0x40).contains(&offset) {
                    self.i2s_master_clock(mem, n);
                    self.pump(mem);
                }
            }
        }
        self.i2s_schedule(n);
    }
}
