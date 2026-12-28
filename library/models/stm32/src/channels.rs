//! The older DMA with channels (F1: RM0008 chapter 13). Seven channels a controller, each with every request wired to it at once: whose
//! turn it is decide the DMA enable bits of the peripherals.
//!
//! What moves data is `dma`, the engine of the streams; this is its other face. Channel 1 is stream 0.
use crate::soc::Soc;
use cortexm::Memory;

const EN: u32 = 1;
const TCIE: u32 = 1 << 1;
const HTIE: u32 = 1 << 2;
const TEIE: u32 = 1 << 3;
const DIR: u32 = 1 << 4;
const MEM2MEM: u32 = 1 << 14;
/// Bits that can change while a channel runs.
const LIVE: u32 = TCIE | HTIE | TEIE;

/// CCR as the control register of a stream (RM0090 10.5.5).
fn as_stream(ccr: u32) -> u32 {
    let direction = match (ccr & MEM2MEM != 0, ccr & DIR != 0) {
        (true, _) => 2,
        (false, out) => u32::from(out),
    };
    // The engine counts in items of PSIZE and lets the FIFO do the packing. There is none here: what counts in memory is MSIZE.
    let size = if ccr & MEM2MEM != 0 { ccr >> 8 & 3 } else { ccr >> 10 & 3 };
    ccr & EN
        | (ccr & TEIE) >> 1
        | (ccr & HTIE) << 1
        | (ccr & TCIE) << 3
        | direction << 6
        | (ccr >> 5 & 7) << 8 // CIRC, PINC, MINC
        | (size | size << 2) << 11
        | (ccr >> 12 & 3) << 16
}

impl Soc {
    pub(crate) fn channels_read(&mut self, mem: &mut Memory, controller: usize, offset: u32) -> u32 {
        let first = controller * 8;
        self.channels_sync(mem, first, offset);
        match offset {
            // ISR: global, complete, half, error of each channel
            0x00 => (0..7).fold(0, |all, n| {
                let flags = self.dma_flags(first + n);
                let bits = (flags >> 5 & 1) << 1 | (flags >> 4 & 1) << 2 | (flags >> 3 & 1) << 3;
                all | (bits | u32::from(bits != 0)) << (n * 4)
            }),
            0x08..=0x90 => {
                let (s, register) = (first + ((offset - 8) / 20) as usize, (offset - 8) % 20);
                match register {
                    0 => self.dma.channels[s],
                    4 => self.dma.streams[s].ndtr,
                    8 => self.dma.streams[s].par,
                    12 => self.dma.streams[s].m0ar,
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    pub(crate) fn channels_write(&mut self, mem: &mut Memory, controller: usize, offset: u32, value: u32) {
        let first = controller * 8;
        self.channels_sync(mem, first, offset);
        match offset {
            0x04 => {
                for n in 0..7 {
                    let bits = value >> (n * 4) & 15;
                    let mask =
                        if bits & 1 != 0 { 0x38 } else { (bits >> 1 & 1) << 5 | (bits >> 2 & 1) << 4 | (bits >> 3 & 1) << 3 };
                    self.dma_clear_flags(first + n, mask);
                }
            }
            0x08..=0x90 => {
                let (s, register) = (first + ((offset - 8) / 20) as usize, (offset - 8) % 20);
                let is_on = self.dma.channels[s] & EN != 0;
                match register {
                    0 => self.channel_control(mem, s, value & 0x7FFF),
                    // write-protected while the channel is on (RM0008 13.4.4 to 13.4.6)
                    4 if !is_on => self.dma.streams[s].ndtr = value & 0xFFFF,
                    8 if !is_on => self.dma.streams[s].par = value,
                    12 if !is_on => self.dma.streams[s].m0ar = value,
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// EN stays set after the last item, and only switching the channel off and on starts it again (RM0008 13.3.3).
    fn channel_control(&mut self, mem: &mut Memory, s: usize, value: u32) {
        let old = std::mem::replace(&mut self.dma.channels[s], value);
        match (old & EN != 0, value & EN != 0) {
            (true, true) if self.dma.streams[s].enabled() => self.dma_control(mem, s, as_stream(value)),
            (true, true) => self.dma_interrupts(s, as_stream(value & LIVE)),
            _ => {
                let kept = self.dma_flags(s);
                if value & (EN | MEM2MEM | DIR) == EN | MEM2MEM | DIR {
                    // from the memory address to the peripheral address: the engine copies the other way round
                    let stream = &mut self.dma.streams[s];
                    (stream.par, stream.m0ar) = (stream.m0ar, stream.par);
                }
                self.dma_control(mem, s, as_stream(value));
                if value & EN == 0 {
                    // switching a stream off raises its flag, switching a channel off does not
                    self.dma_clear_flags(s, !kept & 0x3D);
                }
            }
        }
    }

    fn channels_sync(&mut self, mem: &mut Memory, first: usize, offset: u32) {
        let channels =
            if offset < 8 { 0..7 } else { ((offset as usize - 8) / 20).min(6)..((offset as usize - 8) / 20).min(6) + 1 };
        for s in channels.map(|n| first + n) {
            if self.dma.streams[s].enabled() {
                self.dma_kick(mem, s);
            }
        }
    }
}
