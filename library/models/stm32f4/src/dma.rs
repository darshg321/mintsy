//! DMA1 and DMA2 (RM0090 chapter 10).
//!
//! A stream is only a cursor over memory plus flags. The peripheral that owns the request decides when items
//! move: it reads the `Cursor`, copies as many items as fit into one event, then calls `dma_advance`, which
//! counts them and raises the flags. A 14-byte SPI burst is therefore one event.
use crate::events::{NEVER, slot};
use crate::soc::Soc;
use board::{Kind, Severity};
use cortexm::{Cycles, Memory};

pub(crate) const NO_STREAM: u8 = 0xFF;

const EN: u32 = 1;
const DMEIE: u32 = 1 << 1;
const TEIE: u32 = 1 << 2;
pub(crate) const HTIE: u32 = 1 << 3;
pub(crate) const TCIE: u32 = 1 << 4;
const CIRC: u32 = 1 << 8;
const PINC: u32 = 1 << 9;
const MINC: u32 = 1 << 10;
const PINCOS: u32 = 1 << 15;
const DBM: u32 = 1 << 18;
const CT: u32 = 1 << 19;

const TEIF: u32 = 1 << 3;
const HTIF: u32 = 1 << 4;
const TCIF: u32 = 1 << 5;
/// Position of each stream's six flags in LISR and HISR.
const FLAG_SHIFT: [u32; 4] = [0, 6, 16, 22];
/// Interrupt number of each stream, DMA1 then DMA2.
const IRQ: [usize; 16] = [11, 12, 13, 14, 15, 16, 17, 47, 56, 57, 58, 59, 60, 68, 69, 70];

/// Timer event that can request a transfer. The values index `Timer::streams`.
pub(crate) mod source {
    pub const UPDATE: usize = 0;
    /// Channels 1 to 4 are `CHANNEL + 0..4`.
    pub const CHANNEL: usize = 1;
    /// Update, four channels, commutation, trigger. The last two are never raised here: slave modes are not
    /// modelled.
    pub const COUNT: usize = 7;
}

/// Who asks a stream for data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Request {
    /// Not wired, or wired to something without a model.
    None,
    SpiRx(u8),
    SpiTx(u8),
    I2cRx(u8),
    I2cTx(u8),
    UsartRx(u8),
    UsartTx(u8),
    Adc(u8),
    /// Timer and the set of its events that request (bit n = `source` n).
    Timer(u8, u8),
}

const UP: u8 = 1;
const CH1: u8 = 1 << 1;
const CH2: u8 = 1 << 2;
const CH3: u8 = 1 << 3;
const CH4: u8 = 1 << 4;
const COM: u8 = 1 << 5;
const TRIG: u8 = 1 << 6;

/// RM0090 revision 23, tables 43 (DMA1) and 44 (DMA2), pages 309 and 310: `REQUESTS[controller][channel][stream]`. Numbers are zero-based.
static REQUESTS: [[[Request; 8]; 8]; 2] = {
    use Request::{Adc, I2cRx, I2cTx, None as __, SpiRx, SpiTx, Timer, UsartRx, UsartTx};
    [
        [
            [SpiRx(2), __, SpiRx(2), SpiRx(1), SpiTx(1), SpiTx(2), __, SpiTx(2)],
            [I2cRx(0), __, Timer(6, UP), __, Timer(6, UP), I2cRx(0), I2cTx(0), I2cTx(0)],
            [Timer(3, CH1), __, __, Timer(3, CH2), __, __, Timer(3, UP), Timer(3, CH3)],
            [__, Timer(1, UP | CH3), I2cRx(2), __, I2cTx(2), Timer(1, CH1), Timer(1, CH2 | CH4), Timer(1, UP | CH4)],
            [UsartRx(4), UsartRx(2), UsartRx(3), UsartTx(2), UsartTx(3), UsartRx(1), UsartTx(1), UsartTx(4)],
            [__, __, Timer(2, CH4 | UP), __, Timer(2, CH1 | TRIG), Timer(2, CH2), __, Timer(2, CH3)],
            [Timer(4, CH3 | UP), Timer(4, CH4 | TRIG), Timer(4, CH1), Timer(4, CH4 | TRIG), Timer(4, CH2), __, Timer(4, UP), __],
            [__, Timer(5, UP), I2cRx(1), I2cRx(1), UsartTx(2), __, __, I2cTx(1)],
        ],
        [
            [Adc(0), __, Timer(7, CH1 | CH2 | CH3), __, Adc(0), __, Timer(0, CH1 | CH2 | CH3), __],
            [__, __, Adc(1), Adc(1), __, __, __, __],
            [Adc(2), Adc(2), __, __, __, __, __, __],
            [SpiRx(0), __, SpiRx(0), SpiTx(0), __, SpiTx(0), __, __],
            [__, __, UsartRx(0), __, __, UsartRx(0), __, UsartTx(0)],
            [__, UsartRx(5), UsartRx(5), __, __, __, UsartTx(5), UsartTx(5)],
            [
                Timer(0, TRIG),
                Timer(0, CH1),
                Timer(0, CH2),
                Timer(0, CH1),
                Timer(0, CH4 | TRIG | COM),
                Timer(0, UP),
                Timer(0, CH3),
                __,
            ],
            [__, Timer(7, UP), Timer(7, CH1), Timer(7, CH2), Timer(7, CH3), __, __, Timer(7, CH4 | TRIG | COM)],
        ],
    ]
};

#[derive(Debug, Clone, Default)]
pub(crate) struct Stream {
    pub cr: u32,
    pub ndtr: u32,
    /// Last value the firmware wrote to NDTR.
    programmed: u32,
    /// NDTR when the stream was enabled, for circular reloads.
    count: u32,
    /// Items left at which the half-transfer flag is raised.
    half: u32,
    pub par: u32,
    m0ar: u32,
    m1ar: u32,
    fcr: u32,
}

/// Where a stream's next items live in memory.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cursor {
    pub address: u32,
    /// Bytes per item and address step; the step is zero when the stream repeats one location.
    pub size: u32,
    pub step: u32,
    /// Items until the end of the buffer.
    pub left: u32,
}

impl Cursor {
    pub fn at(&self, item: u32) -> u32 {
        self.address.wrapping_add(item * self.step)
    }
    /// The core-coupled memory hangs on the CPU's data bus only (RM0090 2.1.5).
    fn unreachable(&self) -> bool {
        self.address & 0xFFFF_0000 == 0x1000_0000
    }
    pub fn load(&self, mem: &Memory, item: u32) -> Option<u32> {
        let at = self.at(item);
        if self.unreachable() {
            return None;
        }
        match self.size {
            1 => mem.read_u8(at).map(u32::from),
            2 => mem.read_u16(at).map(u32::from),
            _ => mem.read_u32(at),
        }
        .ok()
    }
    pub fn store(&self, mem: &mut Memory, item: u32, value: u32) -> bool {
        let at = self.at(item);
        if self.unreachable() {
            return false;
        }
        match self.size {
            1 => mem.write_u8(at, value as u8),
            2 => mem.write_u16(at, value as u16),
            _ => mem.write_u32(at, value),
        }
        .is_ok()
    }
}

impl Stream {
    pub fn enabled(&self) -> bool {
        self.cr & EN != 0
    }
    /// True when the stream moves data from memory to the peripheral.
    pub fn outgoing(&self) -> bool {
        self.cr >> 6 & 3 == 1
    }
    pub fn circular(&self) -> bool {
        self.cr & (CIRC | DBM) != 0
    }
    /// Items until the next flag the firmware wants an interrupt for, at most the rest of the buffer.
    pub fn until_flag(&self) -> u32 {
        if self.cr & HTIE != 0 && self.ndtr > self.half { self.ndtr - self.half } else { self.ndtr }
    }
    pub fn cursor(&self) -> Cursor {
        // Memory is packed and unpacked in peripheral-sized items, whatever MSIZE says: the FIFO does it when
        // it is on, and direct mode forces MSIZE = PSIZE (RM0090 10.3.10 and 10.3.12).
        let size = 1 << (self.cr >> 11 & 3).min(2);
        let base = if self.cr & DBM != 0 && self.cr & CT != 0 { self.m1ar } else { self.m0ar };
        let step = if self.cr & MINC != 0 { size } else { 0 };
        Cursor { address: base.wrapping_add((self.count - self.ndtr) * step), size, step, left: self.ndtr }
    }
    fn peripheral_step(&self, size: u32) -> u32 {
        match self.cr & (PINC | PINCOS) {
            0 | PINCOS => 0,
            PINC => size,
            _ => 4,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Dma {
    /// DMA1 streams 0 to 7, then DMA2.
    pub streams: [Stream; 16],
    /// DMA1 LISR, HISR, DMA2 LISR, HISR.
    flags: [u32; 4],
    /// When each DMA2 stream that copies memory to memory will be done.
    copies: [Cycles; 8],
}

impl Dma {
    pub fn new() -> Self {
        Self { streams: Default::default(), flags: [0; 4], copies: [NEVER; 8] }
    }
}

impl Soc {
    fn dma_request(&self, s: usize) -> Request {
        REQUESTS[s >> 3][(self.dma.streams[s].cr >> 25 & 7) as usize][s & 7]
    }

    pub(crate) fn dma_reset(&mut self, controller: usize) {
        for s in controller * 8..controller * 8 + 8 {
            if self.dma.streams[s].enabled() {
                self.dma_attach(s, false);
            }
            self.dma.streams[s] = Stream { fcr: 0x21, ..Stream::default() };
            self.dma_end_copy(s);
            self.set_irq(IRQ[s], false);
        }
        self.dma.flags[controller * 2] = 0;
        self.dma.flags[controller * 2 + 1] = 0;
    }

    fn dma_flag(&mut self, s: usize, flag: u32) {
        self.dma.flags[s >> 2] |= flag << FLAG_SHIFT[s & 3];
        self.dma_update_irq(s);
    }

    fn dma_update_irq(&mut self, s: usize) {
        let flags = self.dma.flags[s >> 2] >> FLAG_SHIFT[s & 3];
        let cr = self.dma.streams[s].cr;
        // DMEIE, TEIE, HTIE and TCIE are bits 1..4, their flags bits 2..5
        let on = flags >> 1 & cr & (DMEIE | TEIE | HTIE | TCIE) != 0;
        self.set_irq(IRQ[s], on);
    }

    /// Why the hardware behind this stream cannot work with the registers as they are.
    fn dma_mistake(&self, s: usize) -> Option<&'static str> {
        let stream = &self.dma.streams[s];
        if self.dma_unreachable(s) {
            return Some("points at an address outside APB1, which only DMA2 can reach");
        }
        let nth = |base: u32, step: u32, n: u8| base + step * u32::from(n);
        let spi = |n: u8| if n == 0 { 0x4001_300C } else { nth(0x4000_380C, 0x400, n - 1) };
        let (register, outgoing) = match self.dma_request(s) {
            Request::SpiRx(n) => (spi(n), false),
            Request::SpiTx(n) => (spi(n), true),
            Request::I2cRx(n) => (nth(0x4000_5410, 0x400, n), false),
            Request::I2cTx(n) => (nth(0x4000_5410, 0x400, n), true),
            Request::UsartRx(n) => (crate::usart::DATA_REGISTERS[usize::from(n)], false),
            Request::UsartTx(n) => (crate::usart::DATA_REGISTERS[usize::from(n)], true),
            Request::Adc(n) => (nth(0x4001_204C, 0x100, n), false),
            Request::None | Request::Timer(..) => return None,
        };
        if stream.par != register {
            Some("does not point at the data register of the peripheral that requests it")
        } else if stream.outgoing() != outgoing {
            Some("is set up for the wrong direction")
        } else {
            None
        }
    }

    /// DMA1's peripheral port is wired to APB1 only (RM0090 10.3.2, figure 33).
    fn dma_unreachable(&self, s: usize) -> bool {
        s < 8 && !(0x4000_0000..0x4000_8000).contains(&self.dma.streams[s].par)
    }

    #[cold]
    fn dma_report(&mut self, s: usize, severity: Severity, mistake: &str) {
        let (name, stream) = (self.mcu_name.clone(), format!("DMA{} stream {}", s / 8 + 1, s & 7));
        self.fabric
            .report(severity, Kind::Program, &[&name, &stream], || format!("the firmware starts {stream}, but it {mistake}"));
    }

    /// Tell the peripheral behind a stream that it came or went.
    fn dma_attach(&mut self, s: usize, on: bool) {
        let mark = if on { s as u8 } else { NO_STREAM };
        let place = match self.dma_request(s) {
            Request::None => return,
            Request::SpiRx(n) => &mut self.spi[usize::from(n)].rx_stream,
            Request::SpiTx(n) => &mut self.spi[usize::from(n)].tx_stream,
            Request::I2cRx(n) => &mut self.i2c[usize::from(n)].rx_stream,
            Request::I2cTx(n) => &mut self.i2c[usize::from(n)].tx_stream,
            Request::UsartRx(n) => &mut self.usart[usize::from(n)].rx_stream,
            Request::UsartTx(n) => &mut self.usart[usize::from(n)].tx_stream,
            Request::Adc(n) => &mut self.adc.units[usize::from(n)].stream,
            Request::Timer(n, sources) => {
                for (bit, place) in self.tim[usize::from(n)].streams.iter_mut().enumerate() {
                    if sources >> bit & 1 != 0 && (on || *place == s as u8) {
                        *place = mark;
                    }
                }
                return;
            }
        };
        if on || *place == s as u8 {
            *place = mark;
        }
    }

    /// Bring a stream's progress up to `now`, or let its peripheral act on a change.
    fn dma_kick(&mut self, mem: &mut Memory, s: usize) {
        match self.dma_request(s) {
            Request::SpiRx(n) | Request::SpiTx(n) => self.spi_kick(mem, usize::from(n)),
            Request::I2cRx(n) | Request::I2cTx(n) => self.i2c_kick(mem, usize::from(n)),
            Request::UsartRx(n) | Request::UsartTx(n) => self.usart_kick(mem, usize::from(n)),
            Request::Timer(n, _) => self.timer_kick(mem, usize::from(n)),
            Request::None | Request::Adc(_) => {} // conversions move items on their own events
        }
    }

    /// Count `items` as transferred and raise the flags that go with it.
    pub(crate) fn dma_advance(&mut self, s: usize, items: u32) {
        if items == 0 {
            return;
        }
        let stream = &mut self.dma.streams[s];
        let before = stream.ndtr;
        stream.ndtr = before.saturating_sub(items);
        let mut flags = 0;
        if before > stream.half && stream.ndtr <= stream.half {
            flags |= HTIF;
        }
        let finished = stream.ndtr == 0;
        if finished {
            flags |= TCIF;
            if stream.cr & DBM != 0 {
                stream.cr ^= CT;
            }
            if stream.circular() {
                stream.ndtr = stream.count;
            }
        }
        if finished && !self.dma.streams[s].circular() {
            self.dma_attach(s, false);
            self.dma.streams[s].cr &= !EN;
        }
        if flags != 0 {
            self.dma_flag(s, flags);
        }
    }

    /// A bus error: the stream reached for memory the DMA cannot see.
    pub(crate) fn dma_fail(&mut self, s: usize) {
        self.dma_attach(s, false);
        self.dma.streams[s].cr &= !EN;
        self.dma_flag(s, TEIF);
    }

    /// Store one item that a peripheral received.
    pub(crate) fn dma_push(&mut self, mem: &mut Memory, s: u8, value: u32) {
        let s = usize::from(s);
        if self.dma.streams[s].cursor().store(mem, 0, value) { self.dma_advance(s, 1) } else { self.dma_fail(s) }
    }

    /// Fetch one item for a peripheral to send.
    pub(crate) fn dma_pull(&mut self, mem: &mut Memory, s: u8) -> Option<u32> {
        let s = usize::from(s);
        let value = self.dma.streams[s].cursor().load(mem, 0);
        if value.is_some() {
            self.dma_advance(s, 1);
        } else {
            self.dma_fail(s);
        }
        value
    }

    /// Bring the streams an access is about to touch up to date. Their peripherals move items lazily.
    fn dma_sync(&mut self, mem: &mut Memory, controller: usize, offset: u32) {
        let streams = match offset {
            0x00 | 0x08 => 0..4,
            0x04 | 0x0C => 4..8,
            _ => {
                let s = ((offset - 0x10) / 0x18) as usize;
                s..(s + 1).min(8)
            }
        };
        for s in streams.map(|s| controller * 8 + s) {
            if self.dma.streams[s].enabled() {
                self.dma_kick(mem, s);
            }
        }
    }

    pub(crate) fn dma_read(&mut self, mem: &mut Memory, controller: usize, offset: u32) -> u32 {
        self.dma_sync(mem, controller, offset);
        match offset {
            0x00 | 0x04 => self.dma.flags[controller * 2 + (offset >> 2) as usize],
            0x10..=0xCC => {
                let stream = &self.dma.streams[controller * 8 + ((offset - 0x10) / 0x18) as usize];
                match (offset - 0x10) % 0x18 {
                    0x00 => stream.cr,
                    0x04 => stream.ndtr,
                    0x08 => stream.par,
                    0x0C => stream.m0ar,
                    0x10 => stream.m1ar,
                    _ => stream.fcr,
                }
            }
            _ => 0,
        }
    }

    pub(crate) fn dma_write(&mut self, mem: &mut Memory, controller: usize, offset: u32, value: u32) {
        self.dma_sync(mem, controller, offset);
        if matches!(offset, 0x08 | 0x0C) {
            let word = controller * 2 + (offset >> 2 & 1) as usize;
            self.dma.flags[word] &= !(value & 0x0F7D_0F7D);
            for n in 0..4 {
                self.dma_update_irq(word * 4 + n);
            }
            return;
        }
        let Some(place) = offset.checked_sub(0x10).filter(|o| *o < 0xC0) else { return };
        let s = controller * 8 + (place / 0x18) as usize;
        let stream = &mut self.dma.streams[s];
        let idle = !stream.enabled();
        match place % 0x18 {
            0x00 => self.dma_control(mem, s, value),
            // the rest is write-protected while the stream runs (RM0090 10.5.5 to 10.5.10)
            0x04 if idle => {
                stream.ndtr = value & 0xFFFF;
                stream.programmed = stream.ndtr;
            }
            0x08 if idle => stream.par = value,
            0x0C if idle || stream.cr & (DBM | CT) == DBM | CT => stream.m0ar = value,
            0x10 if idle || stream.cr & (DBM | CT) == DBM => stream.m1ar = value,
            0x14 => {
                let keep = if idle { 0 } else { 7 };
                stream.fcr = value & 0x87 & !keep | stream.fcr & (0x38 | keep);
            }
            _ => {}
        }
    }

    fn dma_control(&mut self, mem: &mut Memory, s: usize, value: u32) {
        let value = value & 0x0FEF_FFFF;
        let stream = &mut self.dma.streams[s];
        if stream.enabled() {
            const LIVE: u32 = EN | DMEIE | TEIE | HTIE | TCIE;
            if value & EN != 0 {
                stream.cr = stream.cr & !LIVE | value & LIVE;
                self.dma_update_irq(s);
                return;
            }
            self.dma_attach(s, false);
            self.dma_end_copy(s);
            self.dma.streams[s].cr &= !EN;
            self.dma_kick(mem, s);
            self.dma.streams[s].cr = value;
            // stopping early raises the completion flag too (RM0090 10.3.14)
            self.dma_flag(s, TCIF);
            return;
        }
        stream.cr = value & !EN;
        if value & EN != 0 && stream.ndtr == 0 {
            stream.ndtr = stream.programmed; // enabling again repeats the last transfer (RM0090 10.5.6)
        }
        if value & EN != 0 && stream.ndtr != 0 {
            stream.cr |= EN;
            stream.count = stream.ndtr;
            stream.half = stream.ndtr / 2;
            // flag bits 2..5 against their enable bits 1..4
            if self.dma.flags[s >> 2] >> FLAG_SHIFT[s & 3] >> 1 & value & (DMEIE | TEIE | HTIE | TCIE) != 0 {
                let what = "still has flags of the last transfer set, so its interrupt comes at once (RM0090 10.5.5)";
                self.dma_report(s, Severity::Warning, what);
            }
            if value >> 6 & 3 == 2 {
                self.dma_start_copy(s);
            } else if let Some(mistake) = self.dma_mistake(s) {
                // the stream stays on, but the peripheral never gets its data
                self.dma_report(s, Severity::Error, mistake);
                if self.dma_unreachable(s) {
                    self.dma_fail(s);
                }
            } else {
                self.dma_kick(mem, s); // whatever the peripheral did so far happened without this stream
                self.dma_attach(s, true);
                self.dma_kick(mem, s);
            }
        }
        self.dma_update_irq(s);
    }

    /// Memory to memory, DMA2 only: about four cycles per item.
    fn dma_start_copy(&mut self, s: usize) {
        if s < 8 {
            self.dma_fail(s);
            return;
        }
        self.dma.copies[s - 8] = self.now + Cycles::from(self.dma.streams[s].ndtr) * 4;
        self.dma_schedule_copies();
    }

    fn dma_end_copy(&mut self, s: usize) {
        if s >= 8 && std::mem::replace(&mut self.dma.copies[s - 8], NEVER) != NEVER {
            self.dma_schedule_copies();
        }
    }

    fn dma_schedule_copies(&mut self) {
        let next = self.dma.copies.iter().copied().fold(NEVER, Cycles::min);
        self.events.set(slot::COPY, next);
    }

    pub(crate) fn dma_copy(&mut self, mem: &mut Memory) {
        for s in 8..16 {
            if self.dma.copies[s - 8] <= self.now {
                self.dma.copies[s - 8] = NEVER;
                self.dma_finish_copy(mem, s);
            }
        }
        self.dma_schedule_copies();
    }

    fn dma_finish_copy(&mut self, mem: &mut Memory, s: usize) {
        let stream = &self.dma.streams[s];
        let to = stream.cursor();
        let from = Cursor { address: stream.par, step: stream.peripheral_step(to.size), ..to };
        for item in 0..to.left {
            if !from.load(mem, item).is_some_and(|value| to.store(mem, item, value)) {
                self.dma_fail(s);
                return;
            }
        }
        self.dma_advance(s, to.left);
    }
}
