//! SPI as bus master (RM0090 chapter 28).
//!
//! A frame is exchanged with the board at the moment its last bit is on the wire. DMA transfers are one
//! `Burst`: a single event at the end, or earlier if something looks at the progress.
use crate::chip::line;
use crate::dma::{Cursor, HTIE, NO_STREAM, TCIE};
use crate::events::{NEVER, slot};
use crate::gpio::Output;
use crate::signal::Signal;
use crate::soc::Soc;
use cortexm::{Cycles, Memory};

const CPHA: u32 = 1;
const CPOL: u32 = 1 << 1;
const MSTR: u32 = 1 << 2;
const SPE: u32 = 1 << 6;
const LSBFIRST: u32 = 1 << 7;
const SSI: u32 = 1 << 8;
const SSM: u32 = 1 << 9;
const RXONLY: u32 = 1 << 10;
const DFF: u32 = 1 << 11;
const BIDIOE: u32 = 1 << 14;
const BIDIMODE: u32 = 1 << 15;

const RXDMAEN: u32 = 1;
const TXDMAEN: u32 = 1 << 1;
const SSOE: u32 = 1 << 2;
const ERRIE: u32 = 1 << 5;
const RXNEIE: u32 = 1 << 6;
const TXEIE: u32 = 1 << 7;

const RXNE: u32 = 1;
const TXE: u32 = 1 << 1;
const MODF: u32 = 1 << 5;
const OVR: u32 = 1 << 6;
const BSY: u32 = 1 << 7;

/// Frames sent by a DMA stream back to back.
#[derive(Debug, Clone, Copy)]
struct Burst {
    /// Moment at which exactly `base` frames were done. Moves when the bit clock changes in mid-burst.
    since: Cycles,
    base: u32,
    from: Cursor,
    done: u32,
    total: u32,
    /// Items the transmit stream has taken from memory, up to two frames ahead of the wire.
    fetched: u32,
    /// Those items, by the lowest bit of their number: the firmware may reuse the buffer once they are fetched.
    ahead: [u32; 2],
}

#[derive(Debug)]
pub(crate) struct Spi {
    cr1: u32,
    cr2: u32,
    crcpr: u32,
    i2scfgr: u32,
    i2spr: u32,
    /// RXNE, OVR and MODF only; TXE and BSY follow from the state below.
    sr: u32,
    received: u32,
    /// An overrun is cleared by reading DR, then SR.
    overrun_read: bool,
    /// A mode fault is cleared by reading SR, then writing CR1.
    fault_read: bool,
    waiting: Option<u32>,
    /// Frame on the wire and when it ends.
    shifting: Option<(u32, Cycles)>,
    burst: Option<Burst>,
    pub rx_stream: u8,
    pub tx_stream: u8,
}

impl Spi {
    pub fn new() -> Self {
        Self {
            cr1: 0,
            cr2: 0,
            crcpr: 7,
            i2scfgr: 0,
            i2spr: 2,
            sr: 0,
            received: 0,
            overrun_read: false,
            fault_read: false,
            waiting: None,
            shifting: None,
            burst: None,
            rx_stream: NO_STREAM,
            tx_stream: NO_STREAM,
        }
    }

    fn master(&self) -> bool {
        self.cr1 & MSTR != 0
    }
    pub fn is_master(&self) -> bool {
        self.master()
    }
    pub fn is_on(&self) -> bool {
        self.cr1 & SPE != 0
    }
    pub fn drives_select(&self) -> bool {
        self.cr2 & SSOE != 0
    }
    fn running(&self) -> bool {
        self.cr1 & (SPE | MSTR) == SPE | MSTR
    }
    fn wide(&self) -> bool {
        self.cr1 & DFF != 0
    }
    fn status(&self) -> u32 {
        let busy = self.shifting.is_some() || self.burst.is_some();
        self.sr | if self.waiting.is_none() { TXE } else { 0 } | if busy { BSY } else { 0 }
    }

    /// Idle levels are held while SPE is off as well: drivers toggle SPE between transfers, and the pads only
    /// float for a moment in reality.
    pub fn clock_level(&self) -> Output {
        if self.master() { Output::from(self.cr1 & CPOL != 0) } else { Output::Off }
    }
    pub fn data_level(&self) -> Output {
        if self.master() { Output::Low } else { Output::Off }
    }
    pub fn select_level(&self) -> Output {
        if self.running() && self.cr2 & SSOE != 0 && self.cr1 & SSM == 0 { Output::Low } else { Output::Off }
    }
}

/// An item of a burst, from the look-ahead if the stream already has it.
fn spi_item(mem: &Memory, burst: &Burst, item: u32) -> u32 {
    if item < burst.fetched { burst.ahead[(item & 1) as usize] } else { burst.from.load(mem, item).unwrap_or(0xFFFF) }
}

impl Soc {
    pub(crate) fn spi_reset(&mut self, mem: &mut Memory, n: usize) {
        let (rx_stream, tx_stream) = (self.spi[n].rx_stream, self.spi[n].tx_stream);
        self.spi[n] = Spi { rx_stream, tx_stream, ..Spi::new() };
        self.events.set(slot::SPI + n, NEVER);
        self.set_irq(line::SPI + n, false);
        self.spi_pads(mem, n);
    }

    fn spi_pads(&mut self, mem: &mut Memory, n: usize) {
        let id = n as u8;
        for signal in [Signal::SpiSck(id), Signal::SpiMosi(id), Signal::SpiNss(id)] {
            self.gpio_apply_signal(signal);
        }
        self.pump(mem);
    }

    fn spi_frame_cycles(&self, n: usize) -> Cycles {
        let spi = &self.spi[n];
        let bus = self.apb(self.chip.spi_bus[n]);
        let bits = if spi.wide() { 16 } else { 8 };
        (bus * bits) << ((spi.cr1 >> 3 & 7) + 1)
    }

    /// Put one frame on the wire and return what came back.
    fn spi_exchange(&mut self, n: usize, value: u32) -> u32 {
        let spi = &self.spi[n];
        let id = n as u8;
        let bus = self.apb(self.chip.spi_bus[n]);
        let hz = (self.clock.hz() / bus) >> ((spi.cr1 >> 3 & 7) + 1);
        let mode = ((spi.cr1 & CPOL) | (spi.cr1 & CPHA)) as u8;
        let (wide, reversed) = (spi.wide(), spi.cr1 & LSBFIRST != 0);
        let sck = self.gpio.pad(Signal::SpiSck(id));
        let (mut mosi, mut miso) = (self.gpio.pad(Signal::SpiMosi(id)), self.gpio.pad(Signal::SpiMiso(id)));
        if spi.cr1 & BIDIMODE != 0 {
            // one shared data wire, on the MOSI pad for a master
            if spi.cr1 & BIDIOE != 0 { miso = None } else { miso = mosi.take() }
        } else if spi.cr1 & RXONLY != 0 {
            mosi = None;
        }
        let mut byte = |value: u32| {
            let value = value as u8;
            let sent = if reversed { value.reverse_bits() } else { value };
            let answer = self.fabric.spi_transfer(sck, mosi, miso, sent, hz as u32, mode);
            u32::from(if reversed { answer.reverse_bits() } else { answer })
        };
        match (wide, reversed) {
            (false, _) => byte(value),
            (true, false) => byte(value >> 8) << 8 | byte(value),
            (true, true) => byte(value) | byte(value >> 8) << 8,
        }
    }

    /// Hand a received frame to DMA or the data register.
    fn spi_receive(&mut self, mem: &mut Memory, n: usize, value: u32) {
        let spi = &mut self.spi[n];
        if spi.cr1 & BIDIMODE != 0 && spi.cr1 & BIDIOE != 0 {
            return;
        }
        if spi.cr2 & RXDMAEN != 0 && spi.rx_stream != NO_STREAM {
            let stream = spi.rx_stream;
            self.dma_push(mem, stream, value);
        } else if spi.sr & RXNE != 0 {
            spi.sr |= OVR;
            spi.overrun_read = false;
        } else {
            spi.received = value;
            spi.sr |= RXNE;
        }
    }

    /// Finish what has ended by `now` and start what can start.
    pub(crate) fn spi_kick(&mut self, mem: &mut Memory, n: usize) {
        self.fabric.advance_to(self.clock.ns(self.now));
        let mut touched = false;
        let spi = &mut self.spi[n];
        if spi.sr & RXNE != 0 && spi.cr2 & RXDMAEN != 0 && spi.rx_stream != NO_STREAM {
            // a frame nobody read raises the request at once, so it lands in front of the others
            spi.sr &= !RXNE;
            let (stream, value) = (spi.rx_stream, spi.received);
            self.dma_push(mem, stream, value);
        }
        loop {
            if self.spi[n].burst.is_some() {
                touched = true;
                self.spi_run_burst(mem, n);
                if self.spi[n].burst.is_some() {
                    break;
                }
            }
            let mut free_at = self.now;
            if let Some((value, end)) = self.spi[n].shifting {
                if end > self.now {
                    break;
                }
                let answer = self.spi_exchange(n, value);
                self.spi[n].shifting = None;
                self.spi_receive(mem, n, answer);
                touched = true;
                free_at = end;
            }
            if !self.spi_start(mem, n, free_at) {
                break;
            }
        }
        if touched {
            self.pump(mem);
        }
        self.spi_schedule(n);
    }

    /// Begin the next frame or burst. False when there is nothing to send.
    fn spi_start(&mut self, mem: &mut Memory, n: usize, at: Cycles) -> bool {
        let frame = self.spi_frame_cycles(n);
        let spi = &mut self.spi[n];
        if !spi.running() {
            return false;
        }
        if let Some(value) = spi.waiting.take() {
            spi.shifting = Some((value, at + frame));
        } else if spi.cr2 & TXDMAEN != 0 && spi.tx_stream != NO_STREAM {
            let from = self.dma.streams[usize::from(spi.tx_stream)].cursor();
            if from.load(mem, 0).is_none() || from.load(mem, from.left - 1).is_none() {
                self.dma_fail(usize::from(self.spi[n].tx_stream));
                return false;
            }
            spi.burst = Some(Burst { since: at, base: 0, from, done: 0, total: from.left, fetched: 0, ahead: [0; 2] });
        } else if spi.cr1 & RXONLY != 0 && spi.cr1 & BIDIMODE == 0 || spi.cr1 & (BIDIMODE | BIDIOE) == BIDIMODE {
            spi.shifting = Some((0xFFFF, at + frame)); // a receiving master clocks as long as it is enabled
        } else {
            return false;
        }
        true
    }

    /// The bit clock changed. The rest of a burst goes on at the new speed.
    pub(crate) fn spi_reclocked(&mut self, n: usize) {
        if let Some(burst) = &mut self.spi[n].burst {
            burst.base = burst.done;
            burst.since = burst.since.max(self.now);
            self.spi_schedule(n);
        }
    }

    fn spi_run_burst(&mut self, mem: &mut Memory, n: usize) {
        let frame = self.spi_frame_cycles(n);
        let Some(mut burst) = self.spi[n].burst else { return };
        if self.spi[n].tx_stream == NO_STREAM {
            burst.total = burst.total.min(burst.fetched); // stopped by the firmware, or all fetched already
        }
        let due = (burst.base + (self.now.saturating_sub(burst.since) / frame) as u32).min(burst.total);
        // the stream refills DR as soon as a frame moves to the shifter, so it is two frames ahead
        let stream = self.spi[n].tx_stream;
        let ahead = if self.now >= burst.since { (due + 2).min(burst.total) } else { 0 };
        let fetched = ahead.max(burst.fetched);
        if stream != NO_STREAM {
            self.dma_advance(usize::from(stream), fetched - burst.fetched);
        }
        while burst.done < due {
            let value = spi_item(mem, &burst, burst.done);
            let answer = self.spi_exchange(n, value);
            self.spi_receive(mem, n, answer);
            burst.done += 1;
        }
        for item in due.max(burst.fetched)..fetched {
            burst.ahead[(item & 1) as usize] = burst.from.load(mem, item).unwrap_or(0xFFFF);
        }
        burst.fetched = fetched;
        self.spi[n].burst = (burst.done < burst.total).then_some(burst);
    }

    /// Next moment something the firmware can notice happens.
    fn spi_schedule(&mut self, n: usize) {
        let spi = &self.spi[n];
        let at = if let Some(burst) = &spi.burst {
            let [sck, mosi] = [Signal::SpiSck(n as u8), Signal::SpiMosi(n as u8)].map(|signal| self.gpio.pad(signal));
            let mut frames = if self.fabric.spi_by_edges(sck, mosi) { 0 } else { burst.total };
            // an interrupt on either stream may be due before the end
            for (stream, moved, ahead) in [(spi.tx_stream, burst.fetched, 2), (spi.rx_stream, burst.done, 0)] {
                if stream != NO_STREAM {
                    let stream = &self.dma.streams[usize::from(stream)];
                    if stream.cr & (TCIE | HTIE) != 0 {
                        frames = frames.min((moved + stream.until_flag()).saturating_sub(ahead));
                    }
                }
            }
            let frames = frames.max(burst.done + 1);
            burst.since + Cycles::from(frames - burst.base) * self.spi_frame_cycles(n)
        } else {
            spi.shifting.map_or(NEVER, |(_, end)| end)
        };
        self.events.set(slot::SPI + n, at);
        let spi = &self.spi[n];
        let status = spi.status();
        let on = status & RXNE != 0 && spi.cr2 & RXNEIE != 0
            || status & TXE != 0 && spi.cr2 & TXEIE != 0 && spi.cr1 & SPE != 0
            || status & (OVR | MODF) != 0 && spi.cr2 & ERRIE != 0;
        self.set_irq(line::SPI + n, on);
    }

    pub(crate) fn spi_event(&mut self, mem: &mut Memory, n: usize) {
        self.spi_kick(mem, n);
    }

    /// Until when the registers read the same, but for the one with the data.
    pub(crate) fn spi_steady(&self, n: usize) -> Cycles {
        if self.spi[n].burst.is_some() || self.spi[n].shifting.is_some() { 0 } else { NEVER }
    }
    pub(crate) fn spi_read(&mut self, mem: &mut Memory, n: usize, offset: u32) -> u32 {
        if self.spi[n].burst.is_some() || self.spi[n].shifting.is_some_and(|(_, end)| end <= self.now) {
            self.spi_kick(mem, n);
        }
        let spi = &mut self.spi[n];
        match offset {
            0x00 => spi.cr1,
            0x04 => spi.cr2,
            0x08 => {
                let status = spi.status();
                spi.fault_read = spi.sr & MODF != 0;
                if spi.overrun_read {
                    spi.sr &= !OVR;
                    spi.overrun_read = false;
                    self.is_quiet = false;
                    self.spi_schedule(n);
                }
                status
            }
            0x0C => {
                spi.overrun_read = spi.sr & OVR != 0;
                spi.sr &= !RXNE;
                let value = spi.received;
                self.spi_schedule(n);
                value
            }
            0x10 => spi.crcpr,
            0x1C => spi.i2scfgr,
            0x20 => spi.i2spr,
            _ => 0,
        }
    }

    pub(crate) fn spi_write(&mut self, mem: &mut Memory, n: usize, offset: u32, value: u32) {
        self.spi_kick(mem, n);
        let value = value & 0xFFFF;
        match offset {
            0x00 => {
                let spi = &mut self.spi[n];
                let before = (spi.clock_level(), spi.data_level(), spi.select_level());
                let reclocked = (spi.cr1 ^ value) & (7 << 3 | DFF) != 0;
                spi.cr1 = value;
                if std::mem::take(&mut spi.fault_read) {
                    spi.sr &= !MODF;
                }
                if value & (MSTR | SSM | SSI) == MSTR | SSM {
                    // software says another master selected us: mode fault (RM0090 28.3.10)
                    spi.sr |= MODF;
                    spi.cr1 &= !(MSTR | SPE);
                }
                if value & SPE == 0 {
                    spi.waiting = None;
                    spi.shifting = None;
                    spi.burst = None;
                }
                if before != (spi.clock_level(), spi.data_level(), spi.select_level()) {
                    self.signals_moved_by(mem);
                    self.spi_pads(mem, n);
                }
                if reclocked {
                    self.spi_reclocked(n);
                }
                if value & 1 << 13 != 0 {
                    self.report_feature(crate::chip::Unit::Spi(n as u8), "the CRC unit");
                }
                if value & SPE != 0 && self.spi[n].cr1 & MSTR == 0 && self.spi[n].i2scfgr & 1 << 11 == 0 {
                    self.report_feature(crate::chip::Unit::Spi(n as u8), "slave mode");
                }
                self.spi_kick(mem, n);
            }
            0x04 => {
                self.spi[n].cr2 = value & 0xF7;
                self.spi_kick(mem, n);
            }
            0x0C => {
                let spi = &mut self.spi[n];
                spi.waiting = Some(if spi.wide() { value } else { value & 0xFF });
                self.spi_kick(mem, n);
            }
            0x10 => self.spi[n].crcpr = value,
            0x1C => {
                self.spi[n].i2scfgr = value;
                if value & 1 << 11 != 0 {
                    self.report_feature(crate::chip::Unit::Spi(n as u8), "I2S mode");
                }
            }
            0x20 => self.spi[n].i2spr = value,
            _ => {}
        }
    }
}
