//! What the loops that wait for a peripheral have to leave as they found it, see `corekit::Poll`.

use crate::cpu::Cpu;
use crate::{Bus, Memory};
use corekit::Arrival;

pub(crate) type Poll = corekit::Poll<State>;

/// All registers that ordinary instructions write.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct State {
    ar: [u32; 64],
    f: [u32; 16],
    m: [u32; 4],
    acc: i64,
    window: usize,
    /// WINDOWSTART, PS, SAR, BR, LBEG, LEND, LCOUNT, the end of the active loop, SCOMPARE1, THREADPTR, FCR, FSR.
    others: [u32; 12],
}

impl State {
    fn of(cpu: &Cpu) -> Self {
        let loops = [cpu.lbeg, cpu.lend, cpu.lcount, cpu.loop_end];
        let others = [cpu.window_start, cpu.ps, cpu.sar, cpu.br, loops[0], loops[1], loops[2], loops[3]];
        let mut all = [cpu.scompare1; 12];
        all[..8].copy_from_slice(&others);
        all[9..].copy_from_slice(&[cpu.threadptr, cpu.fcr, cpu.fsr]);
        Self { ar: cpu.ar, f: cpu.f, m: cpu.m, acc: cpu.acc, window: cpu.window, others: all }
    }
}

impl Cpu {
    /// The loop being watched has come round, see `corekit::Poll::arrive`.
    #[cold]
    #[inline(never)]
    pub(crate) fn poll<B: Bus>(&mut self, mem: &Memory, bus: &mut B, arrival: Arrival, room: i64) -> Option<(i64, u64)> {
        let state = State::of(self);
        if self.poll.takes_command() {
            let since_ever = Arrival { count: self.instructions + arrival.count, ..arrival };
            let until = self.until.min(self.next_timer());
            if let Some((cycles, instructions)) = self.poll.commands(self.core(), &state, mem, bus, since_ever, until) {
                // moves the time, but not what is left of it
                self.target += cycles;
                self.bus_used = true;
                return Some((0, instructions));
            }
        }
        let skipped = self.poll.arrive(&state, mem, arrival, room);
        if skipped.is_none() {
            self.update_debug(); // the guard is as wide as all of memory while a loop is being watched
        }
        skipped
    }
}
