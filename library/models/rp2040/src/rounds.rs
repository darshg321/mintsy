//! Loops of a core that use the bus and still change nothing: taking a lock and giving it back, dividing the same numbers, putting the same
//! word into a FIFO of a state machine that takes it out again, asking the flash whether it is still busy. Two cores that do nothing else are the usual state of a program on this chip,
//! see `idle.rs` in `cortexm`. Here is what the bus knows about such a round.
use crate::pio::{Rhythm, SYNC};
use crate::sio::Private;
use crate::soc::{Soc, slot};
use crate::time::NEVER;
use cortexm::Cycles;

/// One for each core: how things were when its round began, and what it has done since.
#[derive(Debug, Default)]
pub(crate) struct Round {
    began: Cycles,
    /// It did something that is not looked at here.
    spoilt: bool,
    /// It read the pins.
    looked: bool,
    /// It used the interface of the flash, which had nothing to do when the round began, with the pads set up like this.
    asked: bool,
    rested: bool,
    pads: [u32; 6],
    /// PIO blocks whose transmit FIFOs it wrote to, in this round and in the one before.
    fed: [bool; 2],
    feeds: [bool; 2],
    rhythms: [Option<Rhythm>; 2],
    /// At this moment the blocks were still in these rhythms.
    kept: Cycles,
    private: Private,
    /// `Soc::moves`
    moves: u64,
}

impl Soc {
    /// A core reads from the bus.
    #[inline]
    pub(crate) fn round_read(&mut self, address: u32) {
        // SIO: GPIO_IN and GPIO_HI_IN
        if matches!(address, 0xD000_0004 | 0xD000_0008) {
            self.rounds[self.core].looked = true;
        } else if address >> 20 == 0x180 {
            self.rounds[self.core].asked = true;
        }
    }
    /// A core writes to the bus.
    #[inline]
    pub(crate) fn round_write(&mut self, address: u32) {
        let round = &mut self.rounds[self.core];
        match (address >> 20, address & 0xF_FFFC) {
            // pins, dividers, interpolators, locks
            (0xD00, 0x10..=0x4C | 0x60..=0x17C) => {}
            // data for the flash, and CTRL of its pads: programs select it by hand
            (0x180, 0x60..=0xEC) => round.asked = true,
            (0x400, _) if matches!(address & 0xF_CFFC, 0x1_8000..=0x1_802C) => round.asked = true,
            // the transmit FIFOs
            (0x502 | 0x503, 0x10..=0x1C) => round.fed[(address >> 20 & 1) as usize] = true,
            _ => round.spoilt = true,
        }
    }

    pub(crate) fn round_begins(&mut self, now: Cycles) {
        let core = self.core;
        let private = self.sio_private(core, now);
        let (rested, pads) = (self.ssi_rests(), self.gpio.flash_ctrl());
        let round = &mut self.rounds[core];
        (round.asked, round.rested, round.pads) = (false, rested, pads);
        round.feeds = round.fed;
        if round.kept != now {
            for (block, rhythm) in round.rhythms.iter_mut().enumerate() {
                *rhythm = round.feeds[block].then(|| self.pio[block].rhythm(now));
            }
        }
        // field by field: a rhythm is large, and this happens every few cycles of a short loop
        (round.began, round.private, round.moves) = (now, private, self.moves);
        (round.spoilt, round.looked, round.fed) = (false, false, [false; 2]);
    }

    /// See `Bus::came_round`.
    pub(crate) fn round_ends(&mut self, now: Cycles) -> Cycles {
        let round = &self.rounds[self.core];
        if round.spoilt || round.moves != self.moves || round.private != self.sio_private(self.core, now) {
            return 0;
        }
        if round.fed != round.feeds {
            return 0; // the next one is compared
        }
        for block in 0..2 {
            let Some(before) = &round.rhythms[block] else { continue };
            let is_heard = self.pio_is_heard(block) || self.dma.is_busy();
            if is_heard || !self.pio[block].goes_on_like(before, now) {
                return 0;
            }
        }
        self.rounds[self.core].kept = now;
        let round = &self.rounds[self.core];
        let asked = round.asked;
        if asked && !(round.rested && self.ssi_rests() && round.pads == self.gpio.flash_ctrl()) {
            return 0;
        }
        let until = if asked { self.flash_same_until() } else { NEVER };
        let round = &self.rounds[self.core];
        if !round.looked && round.fed == [false; 2] {
            return until;
        }
        // the pins were at rest, and nobody else is about to move one
        if self.gpio.inputs.changed() + SYNC > round.began {
            return 0;
        }
        let others = (slot::PIO..=slot::DMA).filter(|slot| *slot == slot::DMA || !round.fed[slot - slot::PIO]);
        others.map(|slot| self.due(slot)).fold(until, Cycles::min)
    }

    /// See `Bus::pass`.
    pub(crate) fn round_repeats(&mut self, cycles: Cycles) {
        self.rounds[self.core].kept += cycles;
        for block in 0..2 {
            if self.rounds[self.core].fed[block] {
                self.pio[block].pass(cycles);
                self.pio_schedule(block);
            }
        }
    }
}
