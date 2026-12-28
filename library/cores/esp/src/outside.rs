//! Flash that is a chip of its own on the board, as with a bare ESP32-S3: every command goes over the pads of SPI0 and SPI1
//! and through the fabric, so that wiring faults act as they do on a real board. Owner: espsoc.
//!
//! Bytes travel over the data lines D and Q whatever the mode, as everywhere in the fabric; the chip counts the bytes of a
//! dual or quad command the same way. For the cache, pages of the flash are copied when the MMU first shows them, with
//! read commands of the slow kind (03h), and again after a command that changed them.
use crate::gpio::Drive;
use crate::memory::{Memory, PAGE};
use crate::nor::Command;
use crate::soc::Soc;
use corekit::BlockId;

/// Signals of the flash in the GPIO matrix (TRM table 6.11-1).
const Q: usize = 0;
const D: usize = 1;
const CLOCK: usize = 4;
const CS0: usize = 5;

#[derive(Debug)]
pub(crate) struct Outside {
    /// The copy the cache shows.
    pub block: BlockId,
    /// Pages of it that hold what the chip holds.
    fresh: Vec<bool>,
}

impl Outside {
    pub fn new(block: BlockId, size: usize) -> Self {
        Self { block, fresh: vec![false; size / PAGE as usize] }
    }
    /// The copy of these bytes is out of date.
    fn changed(&mut self, from: usize, length: usize) {
        let pages = self.fresh.len();
        for page in from / PAGE as usize..=(from + length - 1) / PAGE as usize {
            self.fresh[page % pages] = false;
        }
    }
}

impl Soc {
    /// The select line idles high, the clock low.
    pub(crate) fn outside_idle(&mut self, mem: &mut Memory) {
        self.gpio_drive(mem, CS0, Some(Drive::High));
        self.gpio_drive(mem, CLOCK, Some(Drive::Low));
        self.gpio_drive(mem, D, Some(Drive::Low));
    }

    /// One command over the wires at `hz`. What nobody answers reads as FFh.
    pub(crate) fn outside_command(&mut self, mem: &mut Memory, command: Command, out: &mut [u8], hz: u32) {
        self.fabric.advance_to(self.ns());
        self.gpio_drive(mem, CS0, Some(Drive::Low));
        let [clock, d] = [CLOCK, D].map(|signal| self.gpio.output_pad(signal));
        let q = self.gpio.input_pad(Q);
        let mut byte = |value: u8| self.fabric.spi_transfer(clock, d, q, value, hz, 0);
        byte(command.code as u8);
        for n in (0..command.address_bytes).rev() {
            byte((command.address >> (8 * n)) as u8);
        }
        for _ in 0..command.dummy_bytes {
            byte(0xFF);
        }
        for value in command.sent {
            byte(*value);
        }
        for value in out {
            *value = byte(0xFF);
        }
        self.gpio_drive(mem, CS0, Some(Drive::High));
        self.pump(mem);
        let at = command.address as usize;
        let changed = match command.code {
            0x02 | 0x32 => Some((at & !0xFF, 0x100)),
            0x20 => Some((at & !0xFFF, 0x1000)),
            0x52 => Some((at & !0x7FFF, 0x8000)),
            0xD8 => Some((at & !0xFFFF, 0x1_0000)),
            0x60 | 0xC7 => Some((0, usize::MAX / 2)),
            _ => None,
        };
        if let (Some((from, length)), Some(outside)) = (changed, &mut self.memories.outside) {
            let all = outside.fresh.len() * PAGE as usize;
            outside.changed(from, length.min(all));
        }
    }

    /// Before the cache shows a page of the flash.
    pub(crate) fn outside_load(&mut self, mem: &mut Memory, offset: u32) {
        let page = (offset / PAGE) as usize;
        let Some(outside) = &mut self.memories.outside else { return };
        let block = outside.block;
        match outside.fresh.get_mut(page) {
            Some(fresh) if !*fresh => *fresh = true,
            _ => return,
        }
        let mut bytes = vec![0; PAGE as usize];
        let command = Command { address: offset, address_bytes: 3, ..Command::plain(0x03) };
        self.outside_command(mem, command, &mut bytes, 40_000_000);
        let from = offset as usize;
        if let Some(to) = mem.block_mut(block, from..from + bytes.len())
            && to != bytes
        {
            to.copy_from_slice(&bytes);
        }
    }
}
