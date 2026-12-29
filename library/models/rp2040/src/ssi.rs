//! The serial interface to the flash, a Synopsys DW_apb_ssi (4.10 of the datasheet). The flash is a chip on the board: every bit goes over
//! the QSPI pads and through the fabric.
use crate::gpio::{QSPI, function};
use crate::soc::{Soc, slot};
use crate::time::NEVER;
use board::PinId;
use cortexm::Cycles;
use std::collections::VecDeque;

/// Frames in each FIFO (4.10.2).
const DEPTH: usize = 16;
/// clk_sys cycles that a transfer takes beside its clocks: select, start and end. An estimate.
const OVERHEAD: Cycles = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    TransmitReceive,
    Transmit,
    Receive,
    /// Send what is in the FIFO, then receive.
    Eeprom,
}

/// Where a transfer is that somebody started through the FIFO.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Idle,
    Command,
    Address,
    Data,
    /// Frames left to receive.
    Answer(u32),
}

#[derive(Debug)]
pub(crate) struct Ssi {
    ctrlr0: u32,
    ctrlr1: u32,
    pub enabled: bool,
    select: u32,
    baudr: u32,
    thresholds: [u32; 2],
    mask: u32,
    dma: [u32; 3],
    sample_delay: u32,
    spi_ctrlr0: u32,
    tx: VecDeque<u32>,
    rx: VecDeque<u32>,
    stage: Stage,
    /// Nobody can use the wires before.
    pub free_at: Cycles,
}

impl Ssi {
    /// 4.10.13. SPI_CTRLR0 has the read command 03h in XIP_CMD.
    pub fn new() -> Self {
        Self {
            ctrlr0: 0,
            ctrlr1: 0,
            enabled: false,
            select: 0,
            baudr: 0,
            thresholds: [0; 2],
            mask: 0x3F,
            dma: [0, 0, 4],
            sample_delay: 0,
            spi_ctrlr0: 0x0300_0000,
            tx: VecDeque::with_capacity(DEPTH),
            rx: VecDeque::with_capacity(DEPTH),
            stage: Stage::Idle,
            free_at: 0,
        }
    }
    fn mode(&self) -> Mode {
        match (self.ctrlr0 >> 8) & 3 {
            0 => Mode::TransmitReceive,
            1 => Mode::Transmit,
            2 => Mode::Receive,
            _ => Mode::Eeprom,
        }
    }
    /// Data lines: SPI_FRF.
    fn lanes(&self) -> u8 {
        match (self.ctrlr0 >> 21) & 3 {
            1 => 2,
            2 => 4,
            _ => 1,
        }
    }
    /// Lines for the command and for the address: TRANS_TYPE.
    fn head_lanes(&self) -> [u8; 2] {
        match self.spi_ctrlr0 & 3 {
            0 => [1, 1],
            1 => [1, self.lanes()],
            _ => [self.lanes(); 2],
        }
    }
    fn frame_bits(&self) -> u32 {
        ((self.ctrlr0 >> 16) & 31) + 1
    }
    fn command_bits(&self) -> u32 {
        [0, 4, 8, 16][((self.spi_ctrlr0 >> 8) & 3) as usize]
    }
    fn address_bits(&self) -> u32 {
        ((self.spi_ctrlr0 >> 2) & 15) * 4
    }
    fn wait_cycles(&self) -> u32 {
        (self.spi_ctrlr0 >> 11) & 31
    }
    /// clk_sys per SCLK.
    fn divider(&self) -> u32 {
        (self.baudr & 0xFFFE).max(2)
    }
    /// SCPOL and SCPH in the usual order.
    fn spi_mode(&self) -> u8 {
        ((self.ctrlr0 >> 7 & 1) << 1 | self.ctrlr0 >> 6 & 1) as u8
    }
    fn is_busy(&self) -> bool {
        self.stage != Stage::Idle
    }
}

impl Soc {
    /// Nothing is under way or waits to be fetched.
    pub(crate) fn ssi_rests(&self) -> bool {
        let ssi = &self.ssi;
        !ssi.is_busy() && ssi.tx.is_empty() && ssi.rx.is_empty() && ssi.free_at <= self.now && self.due(slot::SSI) == NEVER
    }
    /// Until when the flash would answer the last question the same way.
    pub(crate) fn flash_same_until(&mut self) -> Cycles {
        let sck = self.ssi_pin(0);
        match &self.nor {
            Some(nor) => match nor.same_until(self.line.ns(self.now)) {
                board::Ns::MAX => NEVER,
                until => self.line.cycle(until),
            },
            // a chip on the board changes with an event there
            None if self.fabric.is_spi_same_again(sck) => self.due(slot::BOARD),
            None => 0,
        }
    }
    fn ssi_pin(&self, line: usize) -> Option<PinId> {
        let pad = QSPI + line;
        self.gpio.pins[pad].filter(|_| self.gpio.selected(function::XIP) >> pad & 1 != 0)
    }
    /// SD0 to SD3.
    fn ssi_data(&self) -> [Option<PinId>; 4] {
        std::array::from_fn(|line| self.ssi_pin(2 + line))
    }
    /// Somebody on the board follows the single edges, so that every access has to go over the wires.
    pub(crate) fn ssi_is_watched(&self) -> bool {
        self.nor.is_none() && self.fabric.spi_by_edges(self.ssi_pin(0), self.ssi_pin(2))
    }

    fn ssi_select(&mut self, on: bool) {
        let bit = 1_u64 << (QSPI + 1);
        let word = &mut self.gpio.out[function::XIP];
        *word = if on { *word & !bit } else { *word | bit };
        self.gpio_update();
    }

    /// `bits` of `value`, most significant first, over `lanes` lines. Returns what came back.
    fn ssi_shift(&mut self, value: u32, bits: u32, lanes: u8, reads: bool) -> u32 {
        let (sck, data) = (self.ssi_pin(0), self.ssi_data());
        let (hz, mode) = ((self.line.hz() / u64::from(self.ssi.divider())) as u32, self.ssi.spi_mode());
        let mut answer = 0;
        let now = self.line.ns(self.now);
        // the ROM resets the flash with the data lines on their pull-ups (2.8.1.2): it hears what those make
        let rest = self.gpio.rests(QSPI + 2).filter(|_| lanes == 1 && !reads).map(|high| if high { 0xFF } else { 0 });
        for byte in (0..bits.div_ceil(8)).rev() {
            let out = rest.unwrap_or((value >> (byte * 8)) as u8);
            // Without a program in the flash the ROM goes through all four modes (2.8.1.2). No flash answers in two of them, and that
            // is no fault of the board.
            let got = if matches!(mode, 1 | 2) {
                0xFF
            } else if let Some(nor) = &mut self.nor {
                nor.exchange(if reads { 0xFF } else { out }, now)
            } else if lanes == 1 {
                self.fabric.spi_transfer(sck, data[0], data[1], out, hz, mode)
            } else {
                self.fabric.spi_lanes(sck, data, out, lanes, reads, hz, mode)
            };
            answer = answer << 8 | u32::from(got);
        }
        answer
    }
    fn ssi_wait_clocks(&mut self) {
        let count = self.ssi.wait_cycles();
        let now = self.line.ns(self.now);
        if let Some(nor) = &mut self.nor {
            for _ in 0..count * u32::from(self.ssi.head_lanes()[1]) / 8 {
                nor.exchange(0xFF, now);
            }
        } else if count > 0 {
            let (sck, data) = (self.ssi_pin(0), self.ssi_data());
            let hz = (self.line.hz() / u64::from(self.ssi.divider())) as u32;
            self.fabric.spi_clocks(sck, data, count, hz, self.ssi.spi_mode());
        }
    }

    // ---- reads for the cache -------------------------------------------------------------------------------------------------------

    /// What an access through the window takes, in cycles of clk_sys.
    pub(crate) fn ssi_read_time(&self) -> Cycles {
        let ssi = &self.ssi;
        let [command, address] = ssi.head_lanes();
        let clocks = ssi.command_bits() / u32::from(command)
            + ssi.address_bits() / u32::from(address)
            + ssi.wait_cycles()
            + 32 / u32::from(ssi.lanes());
        Cycles::from(clocks * ssi.divider()) + OVERHEAD
    }

    /// One read of 32 bits as the cache does it (4.10.10.6.1): command, address, waiting, data. The bytes in the order of their addresses.
    pub(crate) fn ssi_read_word(&mut self, address: u32) -> [u8; 4] {
        if !self.ssi.enabled {
            self.complain("SSI", "the flash is read through the cache while the SSI is off, so the program reads nothing");
            return [0xFF; 4];
        }
        self.at_board();
        self.ssi_select(true);
        let [command_lanes, address_lanes] = self.ssi.head_lanes();
        let (command, bits) = (self.ssi.spi_ctrlr0 >> 24, self.ssi.address_bits());
        match self.ssi.command_bits() {
            // the "command" follows the address, as mode bits
            0 => _ = self.ssi_shift(address << 8 | command, bits, address_lanes, false),
            count => {
                self.ssi_shift(command, count, command_lanes, false);
                self.ssi_shift(address, bits, address_lanes, false);
            }
        }
        self.ssi_wait_clocks();
        let lanes = self.ssi.lanes();
        let value = self.ssi_shift(0, 32, lanes, true);
        self.ssi_select(false);
        value.to_be_bytes()
    }

    // ---- transfers through the FIFO ------------------------------------------------------------------------------------------------

    /// Something came into the transmit FIFO, or the interface was switched on.
    fn ssi_start(&mut self) {
        let ssi = &mut self.ssi;
        if !ssi.enabled || ssi.select & 1 == 0 || ssi.tx.is_empty() || ssi.is_busy() {
            return;
        }
        let enhanced = ssi.lanes() > 1;
        ssi.stage = match ssi.mode() {
            Mode::Receive if !enhanced => {
                ssi.tx.clear();
                Stage::Answer(ssi.ctrlr1 + 1)
            }
            _ if enhanced && ssi.command_bits() > 0 => Stage::Command,
            _ if enhanced && ssi.address_bits() > 0 => Stage::Address,
            _ => Stage::Data,
        };
        // whatever goes over the wires now may change what the flash holds
        self.xip.forget();
        self.ssi_select(true);
        self.ssi_plan();
    }

    /// The next frame ends when its clocks are over.
    fn ssi_plan(&mut self) {
        let ssi = &self.ssi;
        let [command, address] = ssi.head_lanes();
        let clocks = match ssi.stage {
            Stage::Idle => return,
            Stage::Command => ssi.command_bits() / u32::from(command),
            Stage::Address => ssi.address_bits() / u32::from(address) + ssi.wait_cycles(),
            Stage::Data | Stage::Answer(_) => ssi.frame_bits() / u32::from(ssi.lanes()),
        };
        // it needs something to send
        let next = if matches!(ssi.stage, Stage::Command | Stage::Address | Stage::Data) && ssi.tx.is_empty() {
            NEVER
        } else {
            self.now + Cycles::from(clocks.max(1) * ssi.divider())
        };
        self.set_due(slot::SSI, next);
    }

    pub(crate) fn ssi_event(&mut self) {
        self.at_board();
        let (stage, mode, bits) = (self.ssi.stage, self.ssi.mode(), self.ssi.frame_bits());
        let [command_lanes, address_lanes] = self.ssi.head_lanes();
        let lanes = self.ssi.lanes();
        let reads = matches!(mode, Mode::Receive | Mode::Eeprom);
        let answer = Stage::Answer(self.ssi.ctrlr1 + 1);
        self.ssi.stage = match stage {
            Stage::Idle => return,
            Stage::Command => {
                let word = self.ssi.tx.pop_front().unwrap_or(0);
                self.ssi_shift(word, self.ssi.command_bits(), command_lanes, false);
                match self.ssi.address_bits() {
                    0 if reads => answer,
                    0 => Stage::Data,
                    _ => Stage::Address,
                }
            }
            Stage::Address => {
                let word = self.ssi.tx.pop_front().unwrap_or(0);
                self.ssi_shift(word, self.ssi.address_bits(), address_lanes, false);
                if reads {
                    self.ssi_wait_clocks();
                    answer
                } else {
                    Stage::Data
                }
            }
            Stage::Data => {
                let word = self.ssi.tx.pop_front().unwrap_or(0);
                let got = self.ssi_shift(word, bits, lanes, false);
                if mode == Mode::TransmitReceive {
                    self.ssi_receive(got);
                }
                match self.ssi.tx.is_empty() {
                    true if mode == Mode::Eeprom => answer,
                    true => Stage::Idle,
                    false => Stage::Data,
                }
            }
            Stage::Answer(left) => {
                let got = self.ssi_shift(0, bits, lanes, true);
                self.ssi_receive(got);
                if left > 1 { Stage::Answer(left - 1) } else { Stage::Idle }
            }
        };
        if self.ssi.stage == Stage::Data && self.ssi.tx.is_empty() && stage != Stage::Data {
            self.ssi.stage = Stage::Idle;
        }
        self.dma_poke();
        self.irq_changed();
        if self.ssi.stage == Stage::Idle {
            self.ssi_select(false);
            self.set_due(slot::SSI, NEVER);
            self.ssi_start();
        } else {
            self.ssi_plan();
        }
        self.pump();
    }

    fn ssi_receive(&mut self, value: u32) {
        // the receiver holds on to frames that nobody fetches; the ROM never has more than fit
        if self.ssi.rx.len() < DEPTH {
            self.ssi.rx.push_back(value & (u32::MAX >> (32 - self.ssi.frame_bits())));
        }
    }

    pub(crate) fn ssi_wants(&self, transmit: bool) -> bool {
        let ssi = &self.ssi;
        if transmit {
            ssi.dma[0] & 2 != 0 && ssi.tx.len() <= ssi.dma[1] as usize && ssi.tx.len() < DEPTH
        } else {
            ssi.dma[0] & 1 != 0 && !ssi.rx.is_empty()
        }
    }

    fn ssi_raw(&self) -> u32 {
        let ssi = &self.ssi;
        u32::from(ssi.enabled && ssi.tx.len() <= ssi.thresholds[0] as usize)
            | u32::from(ssi.rx.len() > ssi.thresholds[1] as usize) << 4
    }

    pub(crate) fn ssi_read(&mut self, offset: u32) -> u32 {
        let ssi = &mut self.ssi;
        match offset {
            0x00 => ssi.ctrlr0,
            0x04 => ssi.ctrlr1,
            0x08 => ssi.enabled.into(),
            0x10 => ssi.select,
            0x14 => ssi.baudr,
            0x18 | 0x1C => ssi.thresholds[(offset as usize - 0x18) / 4],
            0x20 => ssi.tx.len() as u32,
            0x24 => ssi.rx.len() as u32,
            // BUSY, TFNF, TFE, RFNE, RFF
            0x28 => {
                u32::from(ssi.is_busy())
                    | u32::from(ssi.tx.len() < DEPTH) << 1
                    | u32::from(ssi.tx.is_empty()) << 2
                    | u32::from(!ssi.rx.is_empty()) << 3
                    | u32::from(ssi.rx.len() == DEPTH) << 4
            }
            0x2C => ssi.mask,
            0x30 => self.ssi_raw() & self.ssi.mask,
            0x34 => self.ssi_raw(),
            0x4C..=0x54 => ssi.dma[(offset as usize - 0x4C) / 4],
            0x58 => 0x5143_5049,
            0x5C => 0x3430_312A,
            0x60..=0xEC => ssi.rx.pop_front().unwrap_or(0),
            0xF0 => ssi.sample_delay,
            0xF4 => ssi.spi_ctrlr0,
            _ => 0,
        }
    }

    pub(crate) fn ssi_write(&mut self, offset: u32, value: u32) {
        let ssi = &mut self.ssi;
        match offset {
            0x00 => ssi.ctrlr0 = value & 0x017F_FFFF,
            0x04 => ssi.ctrlr1 = value & 0xFFFF,
            0x08 => {
                ssi.enabled = value & 1 != 0;
                if !ssi.enabled {
                    // clears both FIFOs and ends what is going on (4.10.13, SSIENR)
                    ssi.tx.clear();
                    ssi.rx.clear();
                    if std::mem::replace(&mut ssi.stage, Stage::Idle) != Stage::Idle {
                        self.set_due(slot::SSI, NEVER);
                        self.ssi_select(false);
                    }
                }
            }
            0x10 => ssi.select = value & 1,
            0x14 => ssi.baudr = value & 0xFFFF,
            0x18 | 0x1C => ssi.thresholds[(offset as usize - 0x18) / 4] = value & 0xFF,
            0x2C => ssi.mask = value & 0x3F,
            0x4C..=0x54 => ssi.dma[(offset as usize - 0x4C) / 4] = value & 0xFF,
            0x60..=0xEC => {
                if ssi.enabled && ssi.tx.len() < DEPTH {
                    ssi.tx.push_back(value);
                }
                if self.ssi.is_busy() && self.due(slot::SSI) == NEVER {
                    self.ssi_plan();
                }
            }
            0xF0 => ssi.sample_delay = value & 0xFF,
            0xF4 => ssi.spi_ctrlr0 = value & 0xFF07_FB3F,
            _ => {}
        }
        if matches!(offset, 0x00 | 0x08 | 0x14 | 0xF4) {
            self.xip.forget(); // the flash may answer something else to these settings
        }
        self.ssi_start();
        self.dma_poke();
    }

    /// Resting levels: selected by nobody, clock low.
    pub(crate) fn ssi_reset(&mut self) {
        self.ssi = Ssi::new();
        self.gpio.out[function::XIP] = 1 << (QSPI + 1);
        // SCLK, SS and SD0; the other lines are only driven for the length of a transfer
        self.gpio.oe[function::XIP] = 0b111 << QSPI;
        self.set_due(slot::SSI, NEVER);
        self.gpio_update();
    }
}
