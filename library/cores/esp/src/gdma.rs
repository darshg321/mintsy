//! GDMA, five pairs of channels between peripherals and memory (TRM chapter 3). Owner: espio.
//!
//! A channel is a cursor into a linked list of buffers. The peripheral decides when bytes move: it takes or gives as many
//! as fit into one of its events, and the channel follows the list and raises its interrupts. Nothing here takes time,
//! except for copies from memory to memory.
use crate::clock::Ticks;
use crate::events::{NEVER, slot};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::Soc;

/// Peripheral numbers of `GDMA_IN_PERI_SEL` and `GDMA_OUT_PERI_SEL` (TRM table 3.4-1).
pub(crate) mod dma_peripheral {
    /// SPI2, SPI3.
    pub const SPI: usize = 0;
    pub const UHCI: usize = 2;
    pub const I2S: usize = 3;
    pub const LCD_CAM: usize = 5;
    pub const AES: usize = 6;
    pub const SHA: usize = 7;
    pub const ADC: usize = 8;
    pub const RMT: usize = 9;
}

const CHANNELS: usize = 5;

// Interrupts of a receive channel
const IN_DONE: u32 = 1;
const IN_SUC_EOF: u32 = 1 << 1;
const IN_DSCR_ERR: u32 = 1 << 3;
const IN_DSCR_EMPTY: u32 = 1 << 4;
// and of a transmit channel
const OUT_DONE: u32 = 1;
const OUT_EOF: u32 = 1 << 1;
const OUT_DSCR_ERR: u32 = 1 << 2;
const OUT_TOTAL_EOF: u32 = 1 << 3;

const OWNER: u32 = 1 << 31;
const SUC_EOF: u32 = 1 << 30;
const CHECK_OWNER: u32 = 1 << 12;
const MEM_TRANS_EN: u32 = 1 << 4;
const AUTO_WRBACK: u32 = 1 << 2;

/// Bytes per tick of a copy, both ways over the bus: 32 bits per cycle of the 80 MHz bus, read and written.
const COPY_BYTES_PER_4_TICKS: u64 = 1;

/// One direction of a channel.
#[derive(Debug, Clone, Default)]
struct Link {
    conf0: u32,
    conf1: u32,
    raw: u32,
    ena: u32,
    /// `LINK_ADDR` as written.
    start: u32,
    peripheral: u32,
    priority: u32,
    weight: u32,
    /// The channel works on a list, or waits for a peripheral to ask.
    running: bool,
    /// Descriptor to load next, 0 at the end of the list.
    next: u32,
    /// The one in use, or the last one when none is loaded, and its first two words.
    descriptor: u32,
    control: u32,
    buffer: u32,
    /// Bytes of it that are done; `None` when it has to be loaded.
    done: Option<u32>,
    /// Descriptors that ended a frame: the last and the one before.
    eof: [u32; 2],
    failed: u32,
}

impl Link {
    fn new() -> Self {
        Self { peripheral: 0x3F, weight: 0xF, ..Self::default() }
    }
    fn stop(&mut self) {
        (self.running, self.next, self.done) = (false, 0, None);
    }
    /// Loads the next descriptor. False at the end of the list or on an error.
    fn load(&mut self, mem: &Memory, error: u32) -> bool {
        if self.next == 0 {
            self.running = false;
            return false;
        }
        self.descriptor = self.next;
        let word = |n: u32| mem.read_u32(self.descriptor.wrapping_add(n * 4)).ok();
        let valid = |buffer: u32| match buffer {
            0x3FC8_0000..0x3FD0_0000 => mem.access(buffer).is_some(),
            _ => (0x3C00_0000..0x3E00_0000).contains(&buffer),
        };
        match (word(0), word(1)) {
            (Some(control), Some(buffer))
                if (control & OWNER != 0 || self.conf1 & CHECK_OWNER == 0)
                    && (valid(buffer) || control.trailing_zeros() >= 12) =>
            {
                (self.control, self.buffer, self.done) = (control, buffer, Some(0));
                true
            }
            _ => {
                self.failed = self.descriptor;
                self.raw |= error;
                self.stop();
                false
            }
        }
    }
    /// The buffer is used up. The pointer to the next one is read now, so that a list may grow until the last moment.
    fn advance(&mut self, mem: &Memory) {
        self.done = None;
        self.next = mem.read_u32(self.descriptor.wrapping_add(8)).unwrap_or(0);
    }
    fn restart(&mut self, mem: &Memory) {
        if self.done.is_none() && self.next == 0 && self.descriptor != 0 {
            self.advance(mem);
        }
        self.running = self.next != 0 || self.done.is_some();
    }
}

#[derive(Debug)]
pub(crate) struct Gdma {
    rx: [Link; CHANNELS],
    tx: [Link; CHANNELS],
    /// `AHB_TEST`, `PD_CONF`, `MISC_CONF`, FIFO sizes and external memory registers, from 0x3C0.
    others: [u32; 20],
}

impl Default for Gdma {
    fn default() -> Self {
        let mut others = [0; 20];
        others[3..13].fill(0xE); // SRAM_SIZE of each FIFO
        Self { rx: std::array::from_fn(|_| Link::new()), tx: std::array::from_fn(|_| Link::new()), others }
    }
}

impl Gdma {
    fn channel(links: &[Link; CHANNELS], peripheral: usize) -> Option<usize> {
        links.iter().position(|l| l.peripheral as usize == peripheral)
    }
    /// The out channel of a peripheral has something for it.
    pub fn has_data(&self, peripheral: usize) -> bool {
        Self::channel(&self.tx, peripheral).is_some_and(|c| self.tx[c].running)
    }
    /// The in channel of a peripheral takes something from it.
    pub fn has_room(&self, peripheral: usize) -> bool {
        Self::channel(&self.rx, peripheral).is_some_and(|c| self.rx[c].running)
    }
}

impl Soc {
    pub(crate) fn gdma_reset(&mut self, _mem: &mut Memory) {
        self.gdma = Gdma::default();
        for channel in 0..CHANNELS {
            self.events.set(slot::GDMA + channel, NEVER);
            self.gdma_interrupts(channel);
        }
    }

    fn gdma_interrupts(&mut self, channel: usize) {
        let (rx, tx) = (&self.gdma.rx[channel], &self.gdma.tx[channel]);
        let (rx, tx) = (rx.raw & rx.ena != 0, tx.raw & tx.ena != 0);
        self.set_source(source::DMA_IN + channel, rx);
        self.set_source(source::DMA_OUT + channel, tx);
    }

    /// Bytes for a peripheral, from the memory that the descriptors of its out channel list. Returns how many there were;
    /// fewer than asked for means the list has ended, or that no channel serves this peripheral.
    pub(crate) fn gdma_take(&mut self, mem: &mut Memory, peripheral: usize, out: &mut [u8]) -> usize {
        Gdma::channel(&self.gdma.tx, peripheral).map_or(0, |channel| self.gdma_pull(mem, channel, out, false).0)
    }

    /// The same for a channel. Also tells whether a descriptor marked as the end of a frame was used up; with
    /// `one_frame` it goes no further.
    fn gdma_pull(&mut self, mem: &mut Memory, channel: usize, out: &mut [u8], one_frame: bool) -> (usize, bool) {
        let link = &mut self.gdma.tx[channel];
        let (mut count, mut ended, before) = (0, false, link.raw);
        let mut empty = 0; // buffers without a byte, which could go round in a circle
        while link.running && empty < 4096 && !(ended && one_frame) {
            let Some(done) = link.done else {
                if !link.load(mem, OUT_DSCR_ERR) {
                    break;
                }
                continue;
            };
            let length = link.control >> 12 & 0xFFF;
            let piece = (length - done.min(length)).min((out.len() - count) as u32);
            if piece > 0 {
                if mem.read(link.buffer.wrapping_add(done), &mut out[count..count + piece as usize]).is_err() {
                    link.failed = link.descriptor;
                    link.raw |= OUT_DSCR_ERR;
                    link.stop();
                    break;
                }
                count += piece as usize;
                link.done = Some(done + piece);
            }
            if done + piece < length {
                break; // the peripheral has enough
            }
            empty = if length == 0 { empty + 1 } else { 0 };
            link.raw |= OUT_DONE;
            if link.conf0 & AUTO_WRBACK != 0 {
                let _ = mem.write_u32(link.descriptor, link.control & !OWNER); // it was read from there
            }
            link.advance(mem);
            if link.control & SUC_EOF != 0 {
                ended = true;
                link.eof = [link.descriptor, link.eof[0]];
                link.raw |= OUT_EOF | if link.next == 0 { OUT_TOTAL_EOF } else { 0 };
            }
            if link.next == 0 {
                link.running = false;
            }
        }
        if link.raw != before {
            self.gdma_interrupts(channel);
        }
        (count, ended)
    }

    /// Bytes from a peripheral into the memory that the descriptors of its in channel list. `last` ends the frame
    /// (`SUC_EOF`). Returns how many found room.
    pub(crate) fn gdma_give(&mut self, mem: &mut Memory, peripheral: usize, data: &[u8], last: bool) -> usize {
        Gdma::channel(&self.gdma.rx, peripheral).map_or(0, |channel| self.gdma_push(mem, channel, data, last))
    }

    fn gdma_push(&mut self, mem: &mut Memory, channel: usize, data: &[u8], last: bool) -> usize {
        let link = &mut self.gdma.rx[channel];
        let (mut count, before) = (0, link.raw);
        let mut closed = false; // the frame has its last descriptor
        let mut empty = 0;
        while (count < data.len() || last && !closed) && empty < 4096 {
            if !link.running {
                link.raw |= if count < data.len() { IN_DSCR_EMPTY } else { 0 };
                break;
            }
            let Some(done) = link.done else {
                if !link.load(mem, IN_DSCR_ERR) && link.raw & IN_DSCR_ERR != 0 {
                    break;
                }
                continue;
            };
            let size = link.control & 0xFFF;
            let piece = (size - done.min(size)).min((data.len() - count) as u32);
            if piece > 0 && mem.write(link.buffer.wrapping_add(done), &data[count..count + piece as usize]).is_err() {
                link.failed = link.descriptor;
                link.raw |= IN_DSCR_ERR;
                link.stop();
                break;
            }
            count += piece as usize;
            link.done = Some(done + piece);
            let ends = last && count == data.len();
            if done + piece < size && !ends {
                break; // room for more
            }
            empty = if size == 0 { empty + 1 } else { 0 };
            let eof = if ends { SUC_EOF } else { 0 };
            let control = link.control & !(OWNER | SUC_EOF | 0xFF_F000) | (done + piece) << 12 | eof;
            let _ = mem.write_u32(link.descriptor, control); // it was read from there
            link.raw |= IN_DONE;
            if ends {
                closed = true;
                link.eof[0] = link.descriptor;
                link.raw |= IN_SUC_EOF;
            }
            link.advance(mem);
            if link.next == 0 {
                link.running = false;
            }
        }
        if link.raw != before {
            self.gdma_interrupts(channel);
        }
        count
    }

    /// Bytes until the next buffer of a peripheral's out or in channel is done: how long an event may be put off without
    /// anybody noticing. 0 when the channel is idle.
    pub(crate) fn gdma_until_done(&mut self, mem: &Memory, peripheral: usize, out: bool) -> usize {
        let links = if out { &mut self.gdma.tx } else { &mut self.gdma.rx };
        let Some(channel) = Gdma::channel(links, peripheral) else { return 0 };
        let link = &mut links[channel];
        let error = if out { OUT_DSCR_ERR } else { IN_DSCR_ERR };
        if !link.running || link.done.is_none() && !link.load(mem, error) {
            return 0;
        }
        let total = if out { link.control >> 12 & 0xFFF } else { link.control & 0xFFF };
        (total - link.done.unwrap_or(0).min(total)) as usize
    }

    /// A list was started or made longer: a peripheral may be waiting for it.
    fn gdma_started(&mut self, mem: &mut Memory, channel: usize, out: bool) {
        if self.gdma.rx[channel].conf0 & MEM_TRANS_EN != 0 {
            self.gdma_copy(mem, channel);
            return;
        }
        let peripheral = if out { self.gdma.tx[channel].peripheral } else { self.gdma.rx[channel].peripheral };
        self.gdma_ready(mem, peripheral as usize, out);
    }

    /// Tells a peripheral that its channel has work. Peripherals that only look when they need something are not listed.
    fn gdma_ready(&mut self, mem: &mut Memory, peripheral: usize, out: bool) {
        if let dma_peripheral::I2S..dma_peripheral::LCD_CAM = peripheral {
            self.i2s_dma_ready(mem, peripheral - dma_peripheral::I2S, usize::from(out));
        }
    }

    /// Memory to memory: one event per buffer that is read.
    fn gdma_copy(&mut self, mem: &mut Memory, channel: usize) {
        if !self.gdma.tx[channel].running || !self.gdma.rx[channel].running {
            return;
        }
        let link = &mut self.gdma.tx[channel];
        if link.done.is_none() && !link.load(mem, OUT_DSCR_ERR) {
            self.gdma_interrupts(channel);
            return;
        }
        let time: Ticks = u64::from(link.control >> 12 & 0xFFF) * 4 / COPY_BYTES_PER_4_TICKS / 4 * 3 + 60;
        self.events.set(slot::GDMA + channel, self.now + time);
    }

    pub(crate) fn gdma_event(&mut self, mem: &mut Memory, channel: usize) {
        let mut bytes = [0; 4096];
        let length = (self.gdma.tx[channel].control >> 12 & 0xFFF) as usize;
        let (count, ended) = self.gdma_pull(mem, channel, &mut bytes[..length], true);
        self.gdma_push(mem, channel, &bytes[..count], ended);
        self.gdma_copy(mem, channel);
    }

    pub(crate) fn gdma_read(&mut self, _mem: &mut Memory, offset: u32) -> u32 {
        let (channel, register) = ((offset / 0xC0) as usize, offset % 0xC0);
        if channel >= CHANNELS {
            return match offset {
                0x40C => 0x210_1180,
                _ => self.gdma.others.get((offset - 0x3C0) as usize / 4).copied().unwrap_or(0),
            };
        }
        let out = register >= 0x60;
        let link = if out { &self.gdma.tx[channel] } else { &self.gdma.rx[channel] };
        let park = u32::from(!link.running);
        match register % 0x60 {
            0x00 => link.conf0,
            0x04 => link.conf1,
            0x08 => link.raw,
            0x0C => link.raw & link.ena,
            0x10 => link.ena,
            // FIFOs that are always empty
            0x18 => {
                if out {
                    0x0780_002A
                } else {
                    0x0F00_003A
                }
            }
            0x1C => 0x800,
            0x20 => link.start | park << if out { 23 } else { 24 } | if out { 0 } else { 1 << 20 },
            0x24 => link.descriptor & 0x3_FFFF,
            0x28 => link.eof[0],
            0x2C => {
                if out {
                    link.eof[1]
                } else {
                    link.failed
                }
            }
            0x30 => link.descriptor,
            0x34 => link.next,
            0x38 => link.buffer,
            0x3C => link.weight << 8,
            0x44 => link.priority,
            0x48 => link.peripheral,
            _ => 0,
        }
    }

    pub(crate) fn gdma_write(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        let (channel, register) = ((offset / 0xC0) as usize, offset % 0xC0);
        if channel >= CHANNELS {
            if let Some(register) = self.gdma.others.get_mut((offset - 0x3C0) as usize / 4) {
                *register = value;
            }
            return;
        }
        let out = register >= 0x60;
        let link = if out { &mut self.gdma.tx[channel] } else { &mut self.gdma.rx[channel] };
        match register % 0x60 {
            0x00 => {
                link.conf0 = value;
                if value & 1 != 0 {
                    link.stop();
                    link.descriptor = 0;
                    self.events.set(slot::GDMA + channel, NEVER);
                }
            }
            0x04 => link.conf1 = value,
            0x10 => {
                link.ena = value;
                self.gdma_interrupts(channel);
            }
            0x14 => {
                link.raw &= !value;
                self.gdma_interrupts(channel);
            }
            0x20 => {
                link.start = value & 0xF_FFFF;
                // stop, start and restart: bits 20 to 22 of an out channel, 21 to 23 of an in channel
                let command = value >> if out { 20 } else { 21 } & 7;
                if command & 1 != 0 {
                    link.stop();
                }
                if command & 2 != 0 {
                    link.stop();
                    // descriptors have to be in internal memory, so 20 bits of the address are enough
                    link.next = 0x3FC0_0000 | link.start;
                    link.running = true;
                } else if command & 4 != 0 {
                    link.restart(mem);
                }
                if command & 6 != 0 && link.running {
                    self.gdma_started(mem, channel, out);
                }
            }
            0x3C => link.weight = value >> 8 & 15,
            0x44 => link.priority = value & 15,
            0x48 => link.peripheral = value & 0x3F,
            _ => {}
        }
    }
}
