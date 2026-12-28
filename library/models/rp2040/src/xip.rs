//! Running from flash: the cache, its registers and the stream (2.6.3 of the datasheet). The serial interface is in `ssi.rs`.
//!
//! What the cache holds is what `Memory` shows at 0x1000_0000, line by line, so hits cost nothing here and misses come to this
//! file. Which of two lines makes room is not in the datasheet; here it is the one that was filled first. Not simulated: the counter
//! of hits, because nobody counts them, and code that runs from the other aliases (0x11 to 0x13).
use crate::soc::{Soc, slot};
use crate::time::NEVER;
use cortexm::{BusError, Cycles, Memory};
use std::collections::VecDeque;

/// Where code runs from flash, and how much of it can be seen there.
pub(crate) const BASE: u32 = 0x1000_0000;
const WINDOW: u32 = 0xFF_FFFF;
const SETS: usize = 1024;
const LINE: u32 = 8;
/// 2.6.3.2: one set per cycle.
const FLUSH: Cycles = SETS as Cycles;
/// 2.6.3.4: seven cycles after a miss the stream goes on.
const COOLDOWN: Cycles = 7;

#[derive(Debug)]
pub(crate) struct Xip {
    ctrl: u32,
    /// The line addresses in both ways of each set, and what they hold.
    tags: Vec<[Option<u32>; 2]>,
    data: Vec<[[u8; 8]; 2]>,
    /// The way of each set that was filled last.
    newest: Vec<u8>,
    /// Without the cache only the line that the core is busy with is there.
    single: Option<u32>,
    flushed_at: Cycles,
    /// Lines that were not in the cache.
    misses: u32,
    /// What the flash holds, as far as it was read since something may have changed it, so that a second miss does not need the
    /// wires. One bit per line.
    copy: Vec<u8>,
    fresh: Vec<u64>,
    any_fresh: bool,
    stream_address: u32,
    stream_left: u32,
    stream: VecDeque<u32>,
    /// `Mem::set_lines` was done.
    size: usize,
}

impl Xip {
    pub fn new() -> Self {
        Self {
            ctrl: 3,
            tags: vec![[None; 2]; SETS],
            data: vec![[[0; 8]; 2]; SETS],
            newest: vec![0; SETS],
            single: None,
            flushed_at: 0,
            misses: 0,
            copy: Vec::new(),
            fresh: Vec::new(),
            any_fresh: false,
            stream_address: 0,
            stream_left: 0,
            stream: VecDeque::new(),
            size: 0,
        }
    }
    /// How much of the window is kept: the flash on the board, which repeats behind its end.
    pub fn set_size(&mut self, mem: &mut Memory, size: usize) {
        self.size = size.next_power_of_two().clamp(1 << 16, 1 << 24);
        self.copy = vec![0; self.size];
        self.fresh = vec![0; self.size / 512];
        // The whole window, because a tag holds all 24 bits. Pages that nobody touches cost no memory.
        mem.set_lines(BASE, 1 << 24);
    }
    /// The flash may hold something else now, or would answer differently.
    pub fn forget(&mut self) {
        if std::mem::take(&mut self.any_fresh) {
            self.fresh.fill(0);
        }
    }
    fn is_on(&self) -> bool {
        self.ctrl & 1 != 0
    }
    fn held(&self, line: u32) -> Option<&[u8; 8]> {
        let set = set(line);
        let way = self.tags[set].iter().position(|tag| *tag == Some(line)).filter(|_| self.is_on())?;
        Some(&self.data[set][way])
    }
    fn drop_all(&mut self, mem: &mut Memory) {
        for ways in &mut self.tags {
            for way in ways {
                if let Some(line) = way.take() {
                    mem.drop_line(BASE + line);
                }
            }
        }
        if let Some(line) = self.single.take() {
            mem.drop_line(BASE + line);
        }
    }
    fn keep(&mut self, mem: &mut Memory, line: u32, bytes: [u8; 8]) {
        if !self.is_on() {
            if let Some(old) = self.single.replace(line).filter(|old| *old != line) {
                mem.drop_line(BASE + old);
            }
        } else if self.held(line).is_none() {
            let set = set(line);
            let ways = &mut self.tags[set];
            let way = ways.iter().position(Option::is_none).unwrap_or(usize::from(self.newest[set] ^ 1));
            if let Some(old) = ways[way].replace(line) {
                mem.drop_line(BASE + old);
            }
            (self.newest[set], self.data[set][way]) = (way as u8, bytes);
        }
        mem.put_line(BASE + line, bytes);
    }
}

fn set(line: u32) -> usize {
    (line / LINE) as usize % SETS
}

impl Soc {
    /// Eight bytes from the flash, and how long that takes from now on.
    fn xip_fetch(&mut self, line: u32) -> ([u8; 8], Cycles) {
        let wait = self.ssi.free_at.max(self.xip.flushed_at).saturating_sub(self.now);
        let time = 2 * self.ssi_read_time();
        let at = line as usize % self.xip.size.max(1);
        let (word, bit) = (at / 512, 1_u64 << (at / 8 % 64));
        let known = self.xip.fresh.get(word).is_some_and(|fresh| fresh & bit != 0) && !self.ssi_is_watched();
        let mut bytes = [0xFF; 8];
        if known {
            bytes.copy_from_slice(&self.xip.copy[at..at + 8]);
        } else {
            for half in 0..2 {
                let data = self.ssi_read_word(line + half * 4);
                bytes[half as usize * 4..][..4].copy_from_slice(&data);
            }
            if let Some(fresh) = self.xip.fresh.get_mut(word) {
                *fresh |= bit;
                self.xip.any_fresh = true;
                self.xip.copy[at..at + 8].copy_from_slice(&bytes);
            }
        }
        self.xip.misses = self.xip.misses.saturating_add(1);
        self.ssi.free_at = self.now + wait + time;
        (bytes, wait + time)
    }

    /// Code that the cache does not hold (`Bus::fetch`).
    pub(crate) fn xip_code(&mut self, mem: &mut Memory, address: u32) -> Cycles {
        let line = address & WINDOW & !(LINE - 1);
        let (bytes, time) = self.xip_fetch(line);
        self.xip.keep(mem, line, bytes);
        time
    }

    /// Data through one of the aliases 0x10 to 0x13 (2.6.3.1). Whatever lies in the cache at 0x10 was answered by `Memory`.
    pub(crate) fn xip_read(&mut self, mem: &mut Memory, address: u32) -> (u32, Cycles) {
        let line = address & WINDOW & !(LINE - 1);
        let (checks, keeps) = (address & 0x0200_0000 == 0, address & 0x0100_0000 == 0);
        let at = (address & 4) as usize;
        let word = |bytes: &[u8; 8]| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        if let Some(bytes) = self.xip.held(line).filter(|_| checks) {
            return (word(bytes), 1);
        }
        let (bytes, time) = self.xip_fetch(line);
        if keeps && self.xip.is_on() {
            self.xip.keep(mem, line, bytes);
        }
        (word(&bytes), 1 + time)
    }

    /// A write to 0x10 drops the line (2.6.3.2). Anywhere else it is an error, which `ERR_BADWRITE` makes heard.
    pub(crate) fn xip_write(&mut self, mem: &mut Memory, address: u32) -> Result<(), BusError> {
        let line = address & WINDOW & !(LINE - 1);
        if address >> 24 != 0x10 {
            return if self.xip.ctrl & 2 != 0 { Err(BusError) } else { Ok(()) };
        }
        for way in &mut self.xip.tags[set(line)] {
            if *way == Some(line) {
                *way = None;
                mem.drop_line(BASE + line);
            }
        }
        Ok(())
    }

    pub(crate) fn xip_register(&mut self, offset: u32) -> u32 {
        match offset {
            0x00 => self.xip.ctrl,
            // FLUSH: a read waits until the flush is over
            0x04 => 0,
            0x08 => {
                u32::from(self.now >= self.xip.flushed_at)
                    | u32::from(self.xip.stream.is_empty()) << 1
                    | u32::from(self.xip.stream.len() >= 2) << 2
            }
            0x10 => self.xip.misses,
            0x14 => self.xip.stream_address,
            0x18 => self.xip.stream_left,
            0x1C => self.xip_stream_take(),
            _ => 0,
        }
    }
    pub(crate) fn xip_configure(&mut self, mem: &mut Memory, offset: u32, value: u32) {
        match offset {
            0x00 => {
                if (self.xip.ctrl ^ value) & 1 != 0 {
                    // while it is off the lines stay, but nobody looks at them; and as RAM it holds something else afterwards
                    self.xip.drop_all(mem);
                }
                self.xip.ctrl = value & 0xB;
            }
            0x04 if value & 1 != 0 => {
                self.xip.drop_all(mem);
                self.xip.flushed_at = self.now + FLUSH;
            }
            0x10 => self.xip.misses = 0,
            0x14 => self.xip.stream_address = value & !3,
            0x18 => {
                self.xip.stream_left = value & 0x3F_FFFF;
                if value & 0x3F_FFFF == 0 {
                    self.set_due(slot::STREAM, NEVER);
                } else {
                    self.xip_stream_go(0);
                }
            }
            _ => {}
        }
    }

    // ---- stream --------------------------------------------------------------------------------------------------------------------

    fn xip_stream_go(&mut self, pause: Cycles) {
        if self.xip.stream_left > 0 && self.xip.stream.len() < 2 && self.due(slot::STREAM) == NEVER {
            let at = self.now.max(self.ssi.free_at + pause) + self.ssi_read_time();
            self.set_due(slot::STREAM, at);
        }
    }
    pub(crate) fn xip_stream_event(&mut self) {
        if self.ssi.free_at > self.now {
            // a miss came in between
            self.set_due(slot::STREAM, self.ssi.free_at + COOLDOWN + self.ssi_read_time());
            return;
        }
        let address = self.xip.stream_address;
        let data = self.ssi_read_word(address & WINDOW);
        self.xip.stream.push_back(u32::from_le_bytes(data));
        self.xip.stream_address = address.wrapping_add(4);
        self.xip.stream_left -= 1;
        self.dma_poke();
        self.xip_stream_go(0);
    }
    /// STREAM_FIFO, here or at XIP_AUX.
    pub(crate) fn xip_stream_take(&mut self) -> u32 {
        let value = self.xip.stream.pop_front().unwrap_or(0);
        self.xip_stream_go(0);
        value
    }
    pub(crate) fn xip_stream_wants(&self) -> bool {
        !self.xip.stream.is_empty()
    }

    /// The chip is reset: the cache is on and empty.
    pub(crate) fn xip_reset(&mut self, mem: &mut Memory) {
        self.xip.drop_all(mem);
        self.xip.forget();
        let old = std::mem::replace(&mut self.xip, Xip::new());
        (self.xip.copy, self.xip.fresh, self.xip.size) = (old.copy, old.fresh, old.size);
        self.xip.flushed_at = self.now + FLUSH;
        self.set_due(slot::STREAM, NEVER);
    }
}
