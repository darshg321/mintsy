//! Chips that run a program, and the ways into a board from a computer: USB devices and serial ports.
use crate::{Fabric, Ns, PartId, PinEvent};
use serde_json::Value;
use std::collections::VecDeque;

/// A chip that runs a program: a microcontroller, or an FPGA with its bitstream. It drives its pins through the
/// `Fabric` and hears about them through its own event queue.
///
/// A processor looks after its own supply, reset and boot pins, as the real chip does. It never reads the board file:
/// what it is wired to comes from the fabric.
pub trait Processor {
    /// Runs the chip, and the board with it, until the chip's own time is `until`. `Err` means the program cannot go on
    /// (a CPU lockup). It is called again nevertheless: the rest of the board lives on, and a reset or a new supply may help.
    ///
    /// Call `Fabric::advance_to` with the chip's time before doing anything to the board, and run no further than
    /// `Fabric::next_event` without calling it. Pick up `Fabric::swap_events` after every call that may have moved pins.
    /// With several processors on a board the calls are 1 us long and the clock of the board may already read `until`;
    /// events then carry the time they really happened at.
    ///
    /// The box is there to be swapped into the processor for the length of the call, so that peripherals reach the
    /// fabric without a detour. `board::lend` does that, and swaps it back on every way out.
    fn run_until(&mut self, board: &mut Box<Fabric>, until: Ns) -> Result<(), String>;
    /// Clock, resets, boot mode, load, pin map: `{"name","state","lockup","firmware",...}`. The board is not at hand here, so
    /// keep what is needed from it.
    fn status(&self) -> Value;
    /// The memory inside the chip that keeps its contents without a supply, as a programmer reads it. Given to a new chip as its
    /// program (a `.bin` file) it is all there again. `None` when there is none, or when it lies in another chip.
    fn flash(&mut self) -> Option<&[u8]> {
        None
    }
    /// Its USB device port, when the chip has one.
    fn usb(&mut self) -> Option<&mut dyn UsbFunction> {
        None
    }
    /// Serial ports a computer gets from this chip, counted from 0 until `None`.
    fn serial(&mut self, _index: usize) -> Option<&mut dyn SerialPort> {
        None
    }
}

/// What the pins of a processor hear, at the right time: another processor that had its turn first may be ahead of it (see `PinEvent::at`).
#[derive(Debug, Default)]
pub struct Ahead {
    /// In the order in which they happen.
    later: VecDeque<PinEvent>,
    /// The last ones from the board, and how many of them have been looked at. Keeps its storage.
    heard: Vec<PinEvent>,
    looked_at: usize,
}

impl Ahead {
    /// The next event of `part` that has happened by `now`: first those that lay ahead until then, and then what is new.
    #[inline]
    pub fn hear(&mut self, fabric: &mut Fabric, part: PartId, now: Ns) -> Option<PinEvent> {
        loop {
            while let Some(event) = self.heard.get(self.looked_at).copied() {
                self.looked_at += 1;
                if event.at() <= now {
                    return Some(event);
                }
                self.keep(event);
            }
            if let Some(event) = self.later.pop_front_if(|event| event.at() <= now) {
                return Some(event);
            }
            if !fabric.has_events(part) {
                return None;
            }
            fabric.swap_events(part, &mut self.heard);
            self.looked_at = 0;
        }
    }
    /// When the processor has to look at the board next: something happens there, or one of these events.
    #[inline]
    pub fn next(&self, fabric: &Fabric) -> Option<Ns> {
        [fabric.next_event(), self.later.front().map(PinEvent::at)].into_iter().flatten().min()
    }
    #[cold]
    fn keep(&mut self, event: PinEvent) {
        let place = self.later.partition_point(|other| other.at() <= event.at());
        self.later.insert(place, event);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Control {
    /// Data of the IN stage, empty for an OUT request.
    Done(Vec<u8>),
    Stall,
    /// Not answered yet; ask again after the board has run on.
    Later,
}

/// A USB device as the driver on the computer sees it: transfers, not packets. The bytes are queued; the chip works on
/// them as board time passes.
pub trait UsbFunction {
    /// The pull-up is on the bus and the bus reaches a computer (`UsbHost`) through the netlist.
    fn attached(&self) -> bool;
    /// 480 Mbit/s with packets of 512 bytes, else full speed, 12 Mbit/s.
    fn is_high_speed(&self) -> bool {
        false
    }
    fn control(&mut self, setup: [u8; 8], data: &[u8]) -> Control;
    /// Bytes accepted, 0 for NAK.
    fn bulk_out(&mut self, endpoint: u8, data: &[u8]) -> usize;
    /// Whole packets, `None` for NAK. A packet shorter than the endpoint's size ends the transfer, also an empty one;
    /// after full packets only, the computer goes on asking until it has `limit` bytes.
    fn bulk_in(&mut self, endpoint: u8, limit: usize) -> Option<Vec<u8>>;
    /// The endpoint answers with STALL instead of NAK. The computer gives the transfer up and clears the halt with a request.
    fn is_halted(&self, _endpoint: u8) -> bool {
        false
    }
}

/// A serial port as a terminal program on the computer sees it (`/dev/ttyUSB0`, `/dev/ttyACM0`).
pub trait SerialPort {
    /// What to call it, e.g. "U6 channel B".
    fn name(&self) -> String;
    /// The computer has recognised the device.
    fn ready(&self) -> bool;
    fn send(&mut self, data: &[u8]);
    fn take(&mut self) -> Vec<u8>;
    /// Opens or closes the port, or changes its settings. Ports without a real UART behind them ignore the speed.
    fn configure(&mut self, _line: Line) {}
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Line {
    pub baud: u32,
    pub dtr: bool,
    pub rts: bool,
}
