//! Logic-analyzer style recording. Costs one branch when off.
use crate::{Clock, Level, NetId, Ns, PartId, SerialByte, Wave};
use std::collections::VecDeque;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum I2cKind {
    /// `byte` is the address byte as sent: address << 1 | read.
    Start,
    Write,
    Read,
    Stop,
}

/// One thing that happened on the board. Resolve ids with `Fabric::net_name` / `Fabric::part_name`.
#[derive(Debug, Clone, PartialEq)]
pub enum TraceEvent {
    /// A net settled at another level, judged with 3.3 V CMOS thresholds.
    Level {
        ns: Ns,
        net: NetId,
        level: Level,
    },
    /// A byte exchanged with one selected chip, as the chip saw it. `ns` is its end, or that of the block it came in. `hz` is the clock the
    /// master has set, 0 if the bits came one by one: then they are in the trace as levels.
    Spi {
        ns: Ns,
        part: PartId,
        mosi: u8,
        miso: u8,
        hz: u32,
    },
    /// `ns` is the end of the byte or of the STOP, `hz` as with SPI. `part` is `None` when nobody answered.
    I2c {
        ns: Ns,
        part: Option<PartId>,
        kind: I2cKind,
        byte: u8,
        hz: u32,
    },
    Serial {
        ns: Ns,
        net: NetId,
        byte: SerialByte,
    },
    Wave {
        ns: Ns,
        net: NetId,
        wave: Rc<Wave>,
    },
    /// A clock started, or stopped with `None`. Its edges appear as `Level` only if some pin wants them.
    Clock {
        ns: Ns,
        net: NetId,
        clock: Option<Clock>,
    },
}

/// The newest events win when the reader does not keep up: 1 Mi events is about a second of busy SPI.
const CAPACITY: usize = 1 << 20;

#[derive(Default)]
pub(crate) struct Trace {
    pub on: bool,
    events: VecDeque<TraceEvent>,
    pub dropped: u64,
}

impl Trace {
    pub fn set(&mut self, on: bool) {
        self.on = on;
        if !on {
            self.events = VecDeque::new();
            self.dropped = 0;
        }
    }
    /// Callers check `on` first so that nothing is built for a switched-off trace.
    pub fn push(&mut self, event: TraceEvent) {
        if self.events.len() == CAPACITY {
            self.events.pop_front();
            self.dropped += 1;
        }
        self.events.push_back(event);
    }
    pub fn take(&mut self) -> Vec<TraceEvent> {
        std::mem::take(&mut self.events).into()
    }
}
