//! Bit-bang modes: the data bus as eight plain pins. FT2232H datasheet, 4.10.
use super::fifo::Fifo;
use super::pads::Pads;
use board::{Clock, Ctx, Ns};

pub(super) struct BitBang {
    token: u32,
    /// Reads the pins once for every byte written, just before it goes out. The other kind reads them all the time.
    pub synchronous: bool,
    /// Bytes per second, both ways.
    hz: u32,
    /// Pace of the bytes going out, one per edge, and the number of the next one.
    writes: Clock,
    written: u64,
    writing: bool,
    /// Pace of the readings, how many were taken, and what the pins have been like since the last one.
    reads: Clock,
    taken: u64,
    pins: u8,
}

fn pace(start: Ns, hz: u32) -> Clock {
    Clock { start, rising: true, hertz: hz, divider: 2 }
}

impl BitBang {
    pub fn new(token: u32) -> Self {
        let still = pace(0, 0);
        Self { token, synchronous: false, hz: 0, writes: still, written: 0, writing: false, reads: still, taken: 0, pins: 0xFF }
    }
    /// The mode was switched on, or the speed changed.
    pub fn start(&mut self, ctx: &mut Ctx, pads: &Pads, hz: u32) {
        ctx.cancel(self.token);
        (self.hz, self.writing) = (hz, false);
        (self.reads, self.taken) = (pace(ctx.now(), hz), 0);
        self.pins = pads.read(ctx) as u8;
    }
    pub fn abort(&mut self, ctx: &mut Ctx) {
        ctx.cancel(self.token);
        self.writing = false;
    }

    /// There may be data to put out.
    pub fn run(&mut self, ctx: &mut Ctx, fifo: &Fifo) {
        if self.writing || fifo.to_chip.is_empty() || self.hz == 0 {
            return;
        }
        (self.writing, self.writes, self.written) = (true, pace(ctx.now(), self.hz), 1);
        ctx.after(self.writes.edge(1) - ctx.now(), self.token);
    }
    pub fn on_timer(&mut self, ctx: &mut Ctx, pads: &mut Pads, fifo: &mut Fifo) {
        if self.synchronous && fifo.room() == 0 {
            // "data will only be sent out if there is space for data to be read": try again when some was taken
            self.writing = false;
            return;
        }
        if let Some(byte) = fifo.to_chip.pop_front() {
            if self.synchronous {
                fifo.push(pads.read(ctx) as u8);
            }
            pads.out = pads.out & 0xFF00 | u16::from(byte);
            pads.apply(ctx);
        }
        self.writing = !fifo.to_chip.is_empty();
        if self.writing {
            self.written += 1;
            ctx.after(self.writes.edge(self.written).saturating_sub(ctx.now()), self.token);
        }
    }

    /// Takes the readings that were due until now. The pins had one value all that time, because this is called
    /// whenever one of them moves.
    pub fn catch_up(&mut self, ctx: &Ctx, pads: &Pads, fifo: &mut Fifo) {
        if self.synchronous || self.hz == 0 {
            return;
        }
        let due = self.reads.edges_until(ctx.now());
        let count = (due - self.taken).min(fifo.room() as u64) as usize;
        fifo.to_host.extend(std::iter::repeat_n(self.pins, count));
        self.taken = due;
        self.pins = pads.read(ctx) as u8;
    }
    /// How long until this many readings are there.
    pub fn time_for(&self, ctx: &Ctx, count: usize) -> Option<Ns> {
        (!self.synchronous && self.hz > 0).then(|| self.reads.edge(self.taken + count as u64).saturating_sub(ctx.now()).max(1))
    }
}
