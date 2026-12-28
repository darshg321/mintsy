//! SPI2 and SPI3 as bus masters (TRM chapter 30). Owner: espio.
//!
//! An operation is a series of phases: chip select, command, address, dummy clocks, data out, data in, or both at once.
//! Data comes from the sixteen W registers or through GDMA. Bytes are exchanged with the board in pieces of up to 64, one
//! event each, at the moment the last bit of the piece is over. Slave mode and segmented transfers have no model.
use crate::clock::{PLL_F80M, TICK_HZ, Ticks, XTAL};
use crate::events::{NEVER, slot};
use crate::gdma::dma_peripheral;
use crate::gpio::{Drive, signal};
use crate::interrupt::source;
use crate::memory::Memory;
use crate::soc::{Soc, Unit};
use board::PinId;

// SPI_CMD_REG
const USR: u32 = 1 << 24;
// SPI_CTRL_REG
const FREAD: [u32; 2] = [1 << 14, 1 << 15];
const FCMD: [u32; 2] = [1 << 8, 1 << 9];
const FADDR: [u32; 2] = [1 << 5, 1 << 6];
const Q_POL: u32 = 1 << 18;
const D_POL: u32 = 1 << 19;
const HOLD_POL: u32 = 1 << 20;
const WP_POL: u32 = 1 << 21;
// SPI_USER_REG
const DOUTDIN: u32 = 1;
const QPI_MODE: u32 = 1 << 3;
const CS_HOLD: u32 = 1 << 6;
const CS_SETUP: u32 = 1 << 7;
const CK_OUT_EDGE: u32 = 1 << 9;
const FWRITE: [u32; 2] = [1 << 12, 1 << 13];
const USR_CONF_NXT: u32 = 1 << 15;
const SIO: u32 = 1 << 17;
const USR_MISO_HIGHPART: u32 = 1 << 24;
const USR_MOSI_HIGHPART: u32 = 1 << 25;
const USR_MOSI: u32 = 1 << 27;
const USR_MISO: u32 = 1 << 28;
const USR_DUMMY: u32 = 1 << 29;
const USR_ADDR: u32 = 1 << 30;
const USR_COMMAND: u32 = 1 << 31;
// SPI_MISC_REG
const CK_DIS: u32 = 1 << 6;
const CK_IDLE_EDGE: u32 = 1 << 29;
const CS_KEEP_ACTIVE: u32 = 1 << 30;
// SPI_DMA_CONF_REG
const DMA_RX_ENA: u32 = 1 << 27;
const DMA_TX_ENA: u32 = 1 << 28;
// Interrupts
const INFIFO_FULL_ERR: u32 = 1;
const OUTFIFO_EMPTY_ERR: u32 = 1 << 1;
const TRANS_DONE: u32 = 1 << 12;
// SPI_SLAVE_REG
const SLAVE_MODE: u32 = 1 << 26;

// Offsets
const CTRL: usize = 0x08;
const CLOCK: usize = 0x0C;
const USER: usize = 0x10;
const USER1: usize = 0x14;
const USER2: usize = 0x18;
const MISC: usize = 0x20;
const DMA_CONF: usize = 0x30;
const SLAVE: usize = 0xE0;
const CLK_GATE: usize = 0xE8;

/// Bytes per event.
const PIECE: usize = 64;

/// How the bits of a phase travel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// One line each way. The answer is kept or not.
    Duplex {
        keep: bool,
    },
    /// Two or four lines, or one for both directions.
    Out(u8),
    In(u8),
    /// Clocks without data.
    Idle,
}

#[derive(Debug, Clone, Copy)]
struct Phase {
    way: Way,
    bytes: usize,
    /// Clocks per byte.
    clocks: u32,
    /// The data of this phase comes from, or goes to, W registers or DMA; the header is prepared in advance.
    data: bool,
}

#[derive(Debug, Default)]
struct Operation {
    phases: Vec<Phase>,
    /// Command, address and dummy bytes.
    header: Vec<u8>,
    phase: usize,
    /// Bytes of the present phase, and of all data phases of either direction.
    done: usize,
    sent: usize,
    received: usize,
    /// When the bytes so far were over.
    at: Ticks,
}

#[derive(Debug)]
pub(crate) struct Spi {
    regs: [u32; 0xF4 / 4],
    raw: u32,
    ena: u32,
    busy: bool,
    operation: Operation,
}

impl Default for Spi {
    fn default() -> Self {
        let mut regs = [0; 0xF4 / 4];
        for (offset, value) in [
            (CTRL, 0x3C_0000),
            (CLOCK, 0x8000_3043),
            (USER, 0x8000_00C0),
            (USER1, 23 << 27 | 1 << 22 | 1 << 16 | 7),
            (USER2, 7 << 28 | 1 << 27),
            (MISC, 0x3E),
            (DMA_CONF, 3),
            (SLAVE, 10 << 22),
            (0xF0, 0x210_1190),
        ] {
            regs[offset / 4] = value;
        }
        Self { regs, raw: 0, ena: 0, busy: false, operation: Operation::default() }
    }
}

/// Lines that a pair of bits "dual, quad" selects.
fn lanes(value: u32, bits: [u32; 2]) -> u8 {
    if value & bits[1] != 0 {
        4
    } else if value & bits[0] != 0 {
        2
    } else {
        1
    }
}

impl Spi {
    fn reg(&self, offset: usize) -> u32 {
        self.regs[offset / 4]
    }
    /// Ticks per SPI clock (TRM 30.7).
    fn clock(&self) -> Ticks {
        let source = if self.reg(CLK_GATE) >> 2 & 1 != 0 { PLL_F80M } else { XTAL };
        let clock = self.reg(CLOCK);
        if clock >> 31 != 0 {
            return source;
        }
        source * u64::from((clock >> 18 & 15) + 1) * u64::from((clock >> 12 & 0x3F) + 1)
    }
    /// 0 to 3 as everybody counts them.
    fn mode(&self) -> u8 {
        let idle_high = self.reg(MISC) & CK_IDLE_EDGE != 0;
        let late = idle_high != (self.reg(USER) & CK_OUT_EDGE != 0);
        u8::from(idle_high) << 1 | u8::from(late)
    }

    /// Lays out the operation. Returns what of it has no model.
    fn plan(&mut self) -> Option<String> {
        let (user, user1, user2, ctrl) = (self.reg(USER), self.reg(USER1), self.reg(USER2), self.reg(CTRL));
        let mut trouble = None;
        let mut operation = std::mem::take(&mut self.operation); // keeps its storage
        (operation.phase, operation.done, operation.sent, operation.received) = (0, 0, 0, 0);
        operation.phases.clear();
        operation.header.clear();

        let all_quad = user & QPI_MODE != 0;
        // bits waiting to be made into bytes, for phases on one line that are no whole bytes themselves
        let (mut waiting, mut bits) = (0_u64, 0_u32);
        let mut flush = |header: &mut Vec<u8>, phases: &mut Vec<Phase>, waiting: &mut u64, bits: &mut u32, lines: u8| {
            let count = (*bits as usize).div_ceil(8);
            let aligned = *waiting << (count as u32 * 8 - *bits);
            if !bits.is_multiple_of(8) {
                trouble = Some(format!("a phase of {bits} bits, which is no whole number of bytes"));
            }
            header.extend((0..count).rev().map(|n| (aligned >> (n * 8)) as u8));
            if count > 0 {
                let way = if lines == 1 { Way::Duplex { keep: false } } else { Way::Out(lines) };
                phases.push(Phase { way, bytes: count, clocks: 8 / u32::from(lines), data: false });
            }
            (*waiting, *bits) = (0, 0);
        };
        let mut lines = 1;
        if user & USR_COMMAND != 0 {
            lines = if all_quad { 4 } else { lanes(ctrl, FCMD) };
            let length = (user2 >> 28) + 1;
            // sent from bit 7 down to 0, then from 15 down to 8
            waiting = u64::from((user2 as u16).swap_bytes() >> (16 - length));
            bits = length;
        }
        if user & USR_ADDR != 0 {
            let own = if all_quad { 4 } else { lanes(ctrl, FADDR) };
            if own != lines {
                flush(&mut operation.header, &mut operation.phases, &mut waiting, &mut bits, lines);
                lines = own;
            }
            let length = (user1 >> 27) + 1;
            waiting = waiting << length | u64::from(self.reg(0x04)) >> (32 - length);
            bits += length;
        }
        if user & USR_DUMMY != 0 {
            let clocks = (user1 & 0xFF) + 1;
            if lines == 1 && bits + clocks <= 64 && (bits + clocks).is_multiple_of(8) {
                (waiting, bits) = (waiting << clocks, bits + clocks);
            } else {
                flush(&mut operation.header, &mut operation.phases, &mut waiting, &mut bits, lines);
                operation.phases.push(Phase { way: Way::Idle, bytes: 1, clocks, data: false });
            }
        }
        flush(&mut operation.header, &mut operation.phases, &mut waiting, &mut bits, lines);

        let length = (self.reg(0x1C) & 0x3_FFFF) + 1;
        if !length.is_multiple_of(8) && user & (USR_MOSI | USR_MISO) != 0 {
            trouble = Some(format!("{length} bits of data, which is no whole number of bytes"));
        }
        let bytes = (length as usize).div_ceil(8);
        let out = if all_quad { 4 } else { lanes(user, FWRITE) };
        let back = if all_quad { 4 } else { lanes(ctrl, FREAD) };
        if user & DOUTDIN != 0 && user & USR_MOSI != 0 {
            let way = Way::Duplex { keep: user & USR_MISO != 0 };
            operation.phases.push(Phase { way, bytes, clocks: 8, data: true });
        } else {
            if user & USR_MOSI != 0 {
                let way = if out == 1 { Way::Duplex { keep: false } } else { Way::Out(out) };
                operation.phases.push(Phase { way, bytes, clocks: 8 / u32::from(out), data: true });
            }
            if user & USR_MISO != 0 {
                operation.phases.push(Phase { way: Way::In(back), bytes, clocks: 8 / u32::from(back), data: true });
            }
        }
        self.operation = operation;
        trouble
    }

    /// Byte `index` of the W registers from the start of a direction (TRM 30.5.8).
    fn slot_of(&self, index: usize, high: u32) -> (usize, u32) {
        let at = if self.reg(USER) & high != 0 { 32 + index % 32 } else { index % 64 };
        (0x98 / 4 + at / 4, at as u32 % 4 * 8)
    }
    fn load(&self, index: usize) -> u8 {
        let (register, shift) = self.slot_of(index, USR_MOSI_HIGHPART);
        (self.regs[register] >> shift) as u8
    }
    fn store(&mut self, index: usize, value: u8) {
        let (register, shift) = self.slot_of(index, USR_MISO_HIGHPART);
        self.regs[register] = self.regs[register] & !(0xFF << shift) | u32::from(value) << shift;
    }
}

impl Soc {
    pub(crate) fn spi_reset(&mut self, mem: &mut Memory, n: usize) {
        self.spi[n] = Spi::default();
        self.events.set(slot::SPI + n, NEVER);
        self.spi_interrupt(n);
        self.spi_lines(mem, n);
        self.pump(mem);
    }

    /// Levels of the wires between operations, and the select lines during one.
    fn spi_lines(&mut self, mem: &mut Memory, n: usize) {
        let s = &self.spi[n];
        let (misc, ctrl) = (s.reg(MISC), s.reg(CTRL));
        let master = s.reg(SLAVE) & SLAVE_MODE == 0;
        let selected = s.busy || misc & CS_KEEP_ACTIVE != 0;
        let one_line = s.reg(USER) & (QPI_MODE | FWRITE[1]) == 0 && ctrl & FREAD[1] == 0;
        let wires = signal::SPI[n];
        self.gpio_drive(mem, wires.clock, (master && misc & CK_DIS == 0).then_some(Drive::from(misc & CK_IDLE_EDGE != 0)));
        self.gpio_drive(mem, wires.data[0], master.then_some(Drive::from(ctrl & D_POL != 0 && !selected)));
        self.gpio_drive(mem, wires.data[1], None);
        // write protect and hold of a flash chip rest at a level of their own
        for (line, high) in [(2, ctrl & WP_POL != 0), (3, ctrl & HOLD_POL != 0)] {
            self.gpio_drive(mem, wires.data[line], (master && (one_line || !selected)).then_some(Drive::from(high)));
        }
        for (index, line) in wires.select.into_iter().enumerate() {
            let on = selected && misc >> index & 1 == 0;
            let active_high = misc >> (7 + index) & 1 != 0;
            self.gpio_drive(mem, line, master.then_some(Drive::from(on == active_high)));
        }
    }

    fn spi_interrupt(&mut self, n: usize) {
        let on = self.spi[n].raw & self.spi[n].ena != 0;
        self.set_source(source::SPI + n, on);
    }

    fn spi_start(&mut self, mem: &mut Memory, n: usize) {
        let unit = Unit::Spi(n as u8);
        let user = self.spi[n].reg(USER);
        if self.spi[n].reg(SLAVE) & SLAVE_MODE != 0 {
            return;
        }
        if user & USR_CONF_NXT != 0 {
            self.report_feature(unit, "segmented transfers");
        }
        if let Some(what) = self.spi[n].plan() {
            self.report_feature(unit, &what);
        }
        self.spi[n].busy = true;
        self.fabric.advance_to(self.ns());
        self.spi_lines(mem, n);
        self.pump(mem);
        let s = &mut self.spi[n];
        let setup = if user & CS_SETUP != 0 { u64::from(s.reg(USER1) >> 17 & 31) + 1 } else { 0 };
        s.operation.at = self.now + setup * s.clock();
        self.spi_schedule(n);
    }

    /// The next piece, or the end of the operation.
    fn spi_schedule(&mut self, n: usize) {
        let s = &self.spi[n];
        let (operation, clock) = (&s.operation, s.clock());
        let at = if let Some(phase) = operation.phases.get(operation.phase) {
            let bytes = (phase.bytes - operation.done).min(PIECE);
            operation.at + bytes as u64 * u64::from(phase.clocks) * clock
        } else {
            let hold = if s.reg(USER) & CS_HOLD != 0 { u64::from(s.reg(USER1) >> 22 & 31) } else { 0 };
            operation.at + (hold + 1) * clock
        };
        self.events.set(slot::SPI + n, at.max(self.now));
    }

    pub(crate) fn spi_event(&mut self, mem: &mut Memory, n: usize) {
        if !self.spi[n].busy {
            return;
        }
        self.fabric.advance_to(self.ns());
        let operation = &self.spi[n].operation;
        if let Some(phase) = operation.phases.get(operation.phase).copied() {
            let count = (phase.bytes - operation.done).min(PIECE);
            self.spi_piece(mem, n, phase, count);
            let operation = &mut self.spi[n].operation;
            operation.done += count;
            operation.at = self.now;
            if operation.done == phase.bytes {
                operation.phase += 1;
                operation.done = 0;
            }
            self.pump(mem);
            self.spi_schedule(n);
        } else {
            let s = &mut self.spi[n];
            s.busy = false;
            s.raw |= TRANS_DONE;
            self.spi_lines(mem, n);
            self.pump(mem);
            self.spi_interrupt(n);
        }
    }

    fn spi_piece(&mut self, mem: &mut Memory, n: usize, phase: Phase, count: usize) {
        let mut bytes = [0; PIECE];
        let bytes = &mut bytes[..count];
        let s = &mut self.spi[n];
        let dma = s.reg(DMA_CONF);
        let sends = matches!(phase.way, Way::Duplex { .. } | Way::Out(_));
        if !phase.data && phase.way != Way::Idle {
            // the header is in the order of its phases
            let before: usize =
                s.operation.phases[..s.operation.phase].iter().filter(|p| p.way != Way::Idle).map(|p| p.bytes).sum();
            bytes.copy_from_slice(&s.operation.header[before..before + count]);
        } else if sends && dma & DMA_TX_ENA != 0 {
            let got = self.gdma_take(mem, dma_peripheral::SPI + n, bytes);
            if got < count {
                self.spi[n].raw |= OUTFIFO_EMPTY_ERR;
                self.spi_interrupt(n);
            }
        } else if sends {
            for (index, byte) in bytes.iter_mut().enumerate() {
                *byte = s.load(s.operation.sent + index);
            }
        }
        self.spi_exchange(n, phase, bytes);
        let s = &mut self.spi[n];
        if !phase.data {
            return;
        }
        if sends {
            s.operation.sent += count;
        }
        if matches!(phase.way, Way::In(_) | Way::Duplex { keep: true }) {
            let from = s.operation.received;
            s.operation.received += count;
            if dma & DMA_RX_ENA != 0 {
                let last = s.operation.done + count == phase.bytes;
                if self.gdma_give(mem, dma_peripheral::SPI + n, bytes, last) < count {
                    self.spi[n].raw |= INFIFO_FULL_ERR;
                    self.spi_interrupt(n);
                }
            } else {
                for (index, byte) in bytes.iter().enumerate() {
                    s.store(from + index, *byte);
                }
            }
        }
    }

    /// The data lines IO0 to IO3, for the modes in which they work together.
    fn spi_wires(&self, n: usize) -> [Option<PinId>; 4] {
        signal::SPI[n].data.map(|line| self.gpio.output_pad(line).or_else(|| self.gpio.input_pad(line)))
    }

    /// Puts bytes on the wires and replaces them by what came back.
    fn spi_exchange(&mut self, n: usize, phase: Phase, bytes: &mut [u8]) {
        let s = &self.spi[n];
        let (user, ctrl) = (s.reg(USER), s.reg(CTRL));
        let (hz, mode) = ((TICK_HZ / s.clock()) as u32, s.mode());
        // LSB first applies to every phase of its direction; 1 and 3 mean it (`spi_ll_set_tx_lsbfirst`)
        let reversed = |value: u8, field: u32| if ctrl >> field & 1 != 0 { value.reverse_bits() } else { value };
        let wires = signal::SPI[n];
        let sck = if s.reg(MISC) & CK_DIS == 0 { self.gpio.output_pad(wires.clock) } else { None };
        let mosi = self.gpio.output_pad(wires.data[0]);
        // three-wire devices answer on the line they listen to
        let input = if user & SIO != 0 && matches!(phase.way, Way::In(_)) { wires.data[0] } else { wires.data[1] };
        let miso = self.gpio.input_pad(input);
        let resting = if self.gpio.input(input) { 0xFF } else { 0 };
        match phase.way {
            Way::Duplex { .. } | Way::In(1) => {
                let sends = phase.way != Way::In(1);
                // a wire from MOSI to MISO: the usual way to try out a port
                let looped = sends && (mosi.is_some() && mosi == miso || self.gpio_joined(mosi, miso));
                for byte in bytes {
                    let out = if sends { reversed(*byte, 25) } else { 0 };
                    let answer = self.fabric.spi_transfer(sck, mosi.filter(|_| sends), miso, out, hz, mode);
                    let answer = if looped {
                        out
                    } else if miso.is_none() {
                        resting
                    } else {
                        answer
                    };
                    *byte = reversed(answer, 23);
                }
            }
            Way::Idle => self.fabric.spi_clocks(sck, self.spi_wires(n), phase.clocks, hz, mode),
            Way::Out(lines) | Way::In(lines) => {
                let (data, reads) = (self.spi_wires(n), matches!(phase.way, Way::In(_)));
                for byte in bytes {
                    let out = if reads { 0xFF } else { reversed(*byte, 25) };
                    let answer = self.fabric.spi_lanes(sck, data, out, lines, reads, hz, mode);
                    *byte = reversed(answer, 23);
                }
            }
        }
    }

    pub(crate) fn spi_read(&mut self, _mem: &mut Memory, n: usize, offset: u32) -> u32 {
        let s = &self.spi[n];
        match offset {
            0x00 => s.regs[0] & 0x3_FFFF | if s.busy { USR } else { 0 },
            0x34 => s.ena,
            0x3C => s.raw,
            0x40 => s.raw & s.ena,
            _ => s.regs.get(offset as usize / 4).copied().unwrap_or(0),
        }
    }

    pub(crate) fn spi_write(&mut self, mem: &mut Memory, n: usize, offset: u32, value: u32) {
        let s = &mut self.spi[n];
        match offset {
            0x00 => {
                s.regs[0] = value & 0x3_FFFF;
                if value & USR != 0 && !s.busy {
                    self.spi_start(mem, n);
                }
            }
            0x34 => {
                s.ena = value & 0x1F_FFFF;
                self.spi_interrupt(n);
            }
            0x38 => {
                s.raw &= !value;
                self.spi_interrupt(n);
            }
            0x44 => {
                s.raw |= value & 0x1F_FFFF;
                self.spi_interrupt(n);
            }
            // without `SPI_DMA_INT_SET` the driver writes the flags themselves (`spi_ll_set_int_stat`)
            0x3C if self.chip.signals.is_some() => {
                s.raw = value & 0x1F_FFFF;
                self.spi_interrupt(n);
            }
            0x3C | 0x40 | 0xF0 => {}
            _ => {
                let Some(register) = s.regs.get_mut(offset as usize / 4) else { return };
                let changed = std::mem::replace(register, value) ^ value;
                if changed != 0 && matches!(offset as usize, CTRL | USER | MISC | SLAVE) {
                    if offset as usize == SLAVE && value & SLAVE_MODE != 0 {
                        self.report_feature(Unit::Spi(n as u8), "slave mode");
                    }
                    self.spi_lines(mem, n);
                    self.pump(mem);
                }
            }
        }
    }
}
