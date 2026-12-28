//! How the firmware divides the USB core's memory into FIFOs.
//!
//! All FIFOs share one memory and the firmware chooses where each one lies (RM0090 34.13). The model stores their contents
//! apart, so a division that would corrupt data on the chip has to be looked for.

use super::Chip;

const TRANSMIT_FIFOS: usize = 7;

pub(super) struct FifoRam {
    chip: &'static Chip,
    /// GRXFSIZ
    receive: u32,
    /// DIEPTXF0..3: start in the low half, depth in the high half.
    transmit: [u32; TRANSMIT_FIFOS],
    /// Transmit FIFOs of endpoints that were enabled since the last reset. The others may keep their reset values, which
    /// overlap.
    used: u32,
    /// Nothing changed since the last look.
    checked: bool,
    fault: Option<String>,
    reported: bool,
}

impl FifoRam {
    pub fn new(chip: &'static Chip) -> Self {
        Self {
            chip,
            receive: 0x200,
            transmit: [0x0200_0200, 0x0200_0400, 0x0200_0400, 0x0200_0400, 0x0200_0400, 0x0200_0400, 0x0200_0400],
            used: 0,
            checked: false,
            fault: None,
            reported: false,
        }
    }

    pub fn receive(&self) -> u32 {
        self.receive
    }
    pub fn set_receive(&mut self, value: u32) {
        self.receive = value & 0xFFFF;
        self.checked = false;
    }
    pub fn transmit(&self, fifo: usize) -> u32 {
        self.transmit[fifo]
    }
    pub fn set_transmit(&mut self, fifo: usize, value: u32) {
        self.transmit[fifo] = value;
        self.checked = false;
    }

    pub fn receive_words(&self) -> usize {
        self.receive.min(self.chip.words) as usize
    }
    pub fn transmit_words(&self, fifo: usize) -> usize {
        self.transmit.get(fifo).filter(|_| fifo < self.chip.transmit_fifos).map_or(0, |size| size >> 16).min(self.chip.words)
            as usize
    }

    /// An endpoint that sends through this FIFO was enabled.
    pub fn enable(&mut self, fifo: usize) {
        if self.checked && self.used >> fifo & 1 != 0 {
            return;
        }
        self.used |= 1 << fifo;
        self.checked = true;
        if !self.reported {
            self.fault = if fifo < self.chip.transmit_fifos {
                self.find_fault()
            } else {
                Some(format!("the firmware sends USB data through transmit FIFO {fifo}, which the chip does not have"))
            };
            self.reported = self.fault.is_some();
        }
    }

    pub fn take_fault(&mut self) -> Option<String> {
        self.fault.take()
    }

    fn find_fault(&self) -> Option<String> {
        // first word and the one after the last; reception always begins at 0
        let mut ranges = vec![("receive FIFO".to_owned(), 0, self.receive)];
        for (fifo, size) in self.transmit.iter().enumerate().filter(|(fifo, _)| self.used >> fifo & 1 != 0) {
            let start = size & 0xFFFF;
            ranges.push((format!("transmit FIFO {fifo}"), start, start + (size >> 16)));
        }
        ranges.retain(|(_, start, end)| start < end);
        for (n, (name, start, end)) in ranges.iter().enumerate() {
            let last = end - 1;
            let words = self.chip.words;
            if *end > words {
                return Some(format!(
                    "the firmware puts the USB {name} at words {start} to {last}, but the chip has only {words} words, so USB data gets corrupted"
                ));
            }
            if let Some((other, from, to)) = ranges[n + 1..].iter().find(|(_, from, to)| start.max(from) < end.min(to)) {
                return Some(format!(
                    "the firmware lets the USB {name} (words {start} to {last}) and {other} (words {from} to {}) overlap, so USB data gets corrupted",
                    to - 1
                ));
            }
        }
        None
    }
}
