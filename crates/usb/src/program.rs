//! A programming tool: loads an iCE40 FPGA, or the SPI flash next to it, through the MPSSE of an FTDI chip.
//!
//! The order of things is that of `iceyprog.py`, which was worked out on a real board: reset the FPGA, select it, release
//! the reset, wait, send the bitstream.
use crate::transfer::{self, Trouble};
use crate::{Board, Description};
use board::{Kind, Ns, Program, Severity};
use machine::Machine;
use std::collections::BTreeMap;

const MS: Ns = 1_000_000;
const TIMEOUT: Ns = 5_000 * MS;

/// ADBUS0 to 2 belong to the shifter of the chip: clock, data out, data in.
const CLOCK: u8 = 1 << 0;
const DATA: u8 = 1 << 1;

/// Vendor requests of FTDI chips.
const RESET: u8 = 0x00;
const LATENCY: u8 = 0x09;
const BIT_MODE: u8 = 0x0B;
const MPSSE: u16 = 0x0200;

/// MPSSE commands.
const WRITE_BYTES: u8 = 0x11;
const READ_BYTES: u8 = 0x20;
const SET_LOW: u8 = 0x80;
const GET_LOW: u8 = 0x81;
const NO_LOOPBACK: u8 = 0x85;
const DIVISOR: u8 = 0x86;
const SEND_NOW: u8 = 0x87;
const FULL_CLOCK: u8 = 0x8A;

/// Bytes in one shift. The chip counts to 65536, but its buffer has 4096.
const BLOCK: usize = 4096;

/// SPI flash commands, the same for all makers.
const FLASH_WAKE: u8 = 0xAB;
const FLASH_ID: u8 = 0x9F;
const FLASH_WRITE_ENABLE: u8 = 0x06;
const FLASH_STATUS: u8 = 0x05;
const FLASH_ERASE_64K: u8 = 0xD8;
const FLASH_PROGRAM: u8 = 0x02;
const FLASH_READ: u8 = 0x03;
const FLASH_PAGE: usize = 256;
const FLASH_BLOCK: usize = 0x1_0000;

/// The SPI clock of the tools.
const HERTZ: u32 = 6_000_000;

/// Loads the programs that the board file wants loaded through a USB chip (`over`), as a tool on the computer does right
/// after the board got its supply. Takes the board time it really takes. What goes wrong is a finding.
pub fn load_programs(machine: &mut Machine) {
    for program in machine.take_over_usb() {
        if let Err(why) = load(machine, &program) {
            let (processor, chip) = (program.processor.as_str(), program.over.as_deref().unwrap_or_default());
            machine.board().report(Severity::Error, Kind::Program, &[processor, chip], || {
                format!("{} was not loaded into {processor}: {why}", program.file.display())
            });
        }
    }
}

fn load(machine: &mut Machine, program: &Program) -> Result<(), String> {
    let data = board::host::fs::read(&program.file).map_err(|error| format!("it cannot be read: {error}"))?;
    let pins = Pins::from_names(&program.pins)?;
    let mut tool = Programmer::open(machine, program.over.as_deref().unwrap_or_default(), pins, HERTZ)?;
    let result = tool.load(&data);
    tool.close().and(result)
}

/// Which pads of the data bus the lines are on besides clock and data, and on which channel, 0 for A.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pins {
    pub channel: u8,
    pub cs: u8,
    pub creset: u8,
    pub cdone: u8,
}

impl Default for Pins {
    /// As icestorm's `iceprog` has it, for the iCEstick, the iCEBreaker and most other boards.
    fn default() -> Self {
        Self { channel: 0, cs: 4, creset: 7, cdone: 6 }
    }
}

impl Pins {
    /// From `pins = { cs = "ADBUS3", creset = "ADBUS4", cdone = "ADBUS5" }`. Lines that are not named stay as `iceprog`
    /// has them.
    pub fn from_names(names: &BTreeMap<String, String>) -> Result<Self, String> {
        let mut pins = Self::default();
        let mut channel = None;
        for (line, pad) in names {
            let place = match line.as_str() {
                "cs" => &mut pins.cs,
                "creset" => &mut pins.creset,
                "cdone" => &mut pins.cdone,
                _ => return Err(format!("{line} is no line of an FPGA programmer; there are cs, creset and cdone")),
            };
            let bit = pad.get(1..5).filter(|bus| *bus == "DBUS").and_then(|_| pad.get(5..)?.parse::<u8>().ok());
            let (letter, bit) = match (pad.bytes().next(), bit) {
                (Some(letter @ (b'A' | b'B')), Some(bit @ 3..=7)) => (letter - b'A', bit),
                _ => return Err(format!("{line} cannot be on {pad}: it must be one of ADBUS3 to ADBUS7, or BDBUS3 to BDBUS7")),
            };
            if channel.replace(letter).is_some_and(|other| other != letter) {
                return Err("cs, creset and cdone must be on the same channel of the USB chip".into());
            }
            *place = bit;
        }
        pins.channel = channel.unwrap_or(0);
        if pins.cs == pins.creset || pins.cs == pins.cdone || pins.creset == pins.cdone {
            return Err(format!("two of cs, creset and cdone are on the same pad: {}, {}, {}", pins.cs, pins.creset, pins.cdone));
        }
        Ok(pins)
    }
}

/// An open channel in MPSSE mode. The board runs while it works.
pub struct Programmer<'a> {
    board: &'a mut dyn Board,
    chip: &'a str,
    device: Description,
    pins: Pins,
    /// Levels of the outputs.
    low: u8,
    commands: Vec<u8>,
}

impl<'a> Programmer<'a> {
    /// Waits for the USB chip and prepares it. `hz` is the SPI clock, 6 MHz in both tools.
    pub fn open(board: &'a mut dyn Board, chip: &'a str, pins: Pins, hz: u32) -> Result<Self, String> {
        let device = transfer::find(board, chip).map_err(|why| format!("{chip}: {why}"))?;
        let low = 1 << pins.cs | 1 << pins.creset;
        let mut tool = Self { board, chip, device, pins, low, commands: Vec::new() };
        if usize::from(pins.channel) >= tool.device.interfaces.len() {
            return Err(format!("{chip} has no channel {}", char::from(b'A' + pins.channel)));
        }
        tool.order(RESET, 0)?;
        tool.order(LATENCY, 1)?;
        tool.order(BIT_MODE, 0)?;
        tool.order(BIT_MODE, MPSSE)?;
        // is there an engine at all? It sends an unknown command back.
        tool.commands.push(0xAA);
        match tool.answer(2) {
            Ok(echo) if echo == [0xFA, 0xAA] => {}
            _ => return Err(format!("channel {} of {chip} has no MPSSE to load an FPGA with", char::from(b'A' + pins.channel))),
        }
        let divisor = (30_000_000_u32.div_ceil(hz.clamp(500, 30_000_000)) - 1) as u16;
        let [a, b] = divisor.to_le_bytes();
        tool.commands.extend([FULL_CLOCK, DIVISOR, a, b, NO_LOOPBACK]);
        Ok(tool)
    }

    fn trouble(&self, why: &Trouble) -> String {
        format!("{}: {why}", self.chip)
    }
    fn order(&mut self, request: u8, value: u16) -> Result<(), String> {
        let [a, b] = value.to_le_bytes();
        let setup = [0x40, request, a, b, self.pins.channel + 1, 0, 0, 0];
        transfer::control(self.board, self.chip, setup, &[], TIMEOUT).map(drop).map_err(|why| self.trouble(&why))
    }
    /// Sends the commands collected so far.
    fn flush(&mut self) -> Result<(), String> {
        let commands = std::mem::take(&mut self.commands);
        let endpoint = 0x02 + 2 * self.pins.channel;
        transfer::write(self.board, self.chip, endpoint, &commands, TIMEOUT).map_err(|why| self.trouble(&why))
    }
    /// Sends them and reads what they answer.
    fn answer(&mut self, count: usize) -> Result<Vec<u8>, String> {
        self.commands.push(SEND_NOW);
        self.flush()?;
        let endpoint = 0x81 + 2 * self.pins.channel;
        let packet = self.device.packet(endpoint);
        let end = self.board.now() + TIMEOUT;
        let mut data = Vec::new();
        while data.len() < count {
            let left = end.saturating_sub(self.board.now());
            let packets =
                transfer::read(self.board, self.chip, endpoint, packet, BLOCK, left).map_err(|why| self.trouble(&why))?;
            // two status bytes in front of each packet
            data.extend(packets.chunks(packet).flat_map(|packet| packet.get(2..).unwrap_or_default()));
        }
        Ok(data)
    }
    fn wait(&mut self, time: Ns) -> Result<(), String> {
        self.flush()?;
        self.board.run_for(time)
    }

    // ---- lines -------------------------------------------------------------------------------------------------
    fn set(&mut self, pad: u8, high: bool) {
        self.low = self.low & !(1 << pad) | u8::from(high) << pad;
        let outputs = CLOCK | DATA | 1 << self.pins.cs | 1 << self.pins.creset;
        self.commands.extend([SET_LOW, self.low, outputs]);
    }
    fn is_done(&mut self) -> Result<bool, String> {
        self.commands.push(GET_LOW);
        Ok(self.answer(1)?.first().is_some_and(|low| low >> self.pins.cdone & 1 == 1))
    }
    fn send(&mut self, data: &[u8]) -> Result<(), String> {
        for block in data.chunks(BLOCK) {
            let [a, b] = (block.len() as u16 - 1).to_le_bytes();
            self.commands.extend([WRITE_BYTES, a, b]);
            self.commands.extend(block);
            self.flush()?;
        }
        Ok(())
    }

    /// Puts a bitstream into the FPGA itself, where it is lost with the supply.
    pub fn load(&mut self, bitstream: &[u8]) -> Result<(), String> {
        let Pins { cs, creset, .. } = self.pins;
        // Reset first: an FPGA that finds no bitstream in its flash keeps trying and drives the select line itself.
        self.set(creset, false);
        self.set(cs, false);
        self.wait(MS)?;
        // Selected while the reset ends: that makes it a slave.
        self.set(creset, true);
        if self.is_done()? {
            return Err("CDONE is high while the FPGA is in reset: the wrong pin, or something else drives it".into());
        }
        self.wait(2 * MS)?;
        self.set(cs, true);
        self.send(&[0])?;
        self.set(cs, false);
        self.send(bitstream)?;
        self.set(cs, true);
        // at least 49 clocks until the design runs
        self.send(&[0; 13])?;
        if self.is_done()? { Ok(()) } else { Err("the FPGA did not accept the bitstream: CDONE stays low".into()) }
    }

    // ---- flash, with the FPGA in reset so that it leaves the bus alone -------------------------------------------
    fn command(&mut self, out: &[u8], count: usize) -> Result<Vec<u8>, String> {
        self.set(self.pins.cs, false);
        self.send(out)?;
        if count > 0 {
            let [a, b] = (count as u16 - 1).to_le_bytes();
            self.commands.extend([READ_BYTES, a, b]);
        }
        self.set(self.pins.cs, true);
        if count > 0 {
            self.answer(count)
        } else {
            self.flush()?;
            Ok(Vec::new())
        }
    }
    fn addressed(command: u8, address: usize) -> [u8; 4] {
        [command, (address >> 16) as u8, (address >> 8) as u8, address as u8]
    }
    fn wait_for_flash(&mut self) -> Result<(), String> {
        let end = self.board.now() + TIMEOUT;
        while self.command(&[FLASH_STATUS], 1)?.first().is_some_and(|status| status & 1 == 1) {
            if self.board.now() > end {
                return Err("the flash stays busy".into());
            }
            self.wait(MS)?;
        }
        Ok(())
    }

    /// Holds the FPGA in reset and asks the flash for its JEDEC number.
    pub fn flash_id(&mut self) -> Result<[u8; 3], String> {
        self.set(self.pins.cs, true);
        self.set(self.pins.creset, false);
        self.wait(10 * MS)?;
        self.command(&[FLASH_WAKE], 0)?;
        self.wait(MS)?;
        let id = self.command(&[FLASH_ID], 3)?;
        <[u8; 3]>::try_from(id).map_err(|_| "the flash does not answer".into())
    }
    /// Erases what is needed in blocks of 64 KB, writes and compares. The FPGA starts from it afterwards, if it can.
    pub fn write_flash(&mut self, offset: usize, data: &[u8]) -> Result<(), String> {
        let id = self.flash_id()?;
        if id == [0xFF; 3] || id == [0; 3] {
            return Err("no flash answers on the bus".into());
        }
        for block in (offset / FLASH_BLOCK * FLASH_BLOCK..offset + data.len()).step_by(FLASH_BLOCK) {
            self.command(&[FLASH_WRITE_ENABLE], 0)?;
            self.command(&Self::addressed(FLASH_ERASE_64K, block), 0)?;
            self.wait_for_flash()?;
        }
        let mut at = 0;
        while at < data.len() {
            // a page program must not cross the end of a page
            let length = (FLASH_PAGE - (offset + at) % FLASH_PAGE).min(data.len() - at);
            self.command(&[FLASH_WRITE_ENABLE], 0)?;
            let page = [&Self::addressed(FLASH_PROGRAM, offset + at)[..], &data[at..at + length]].concat();
            self.command(&page, 0)?;
            self.wait_for_flash()?;
            at += length;
        }
        for (number, block) in data.chunks(BLOCK).enumerate() {
            let address = offset + number * BLOCK;
            if self.command(&Self::addressed(FLASH_READ, address), block.len())? != block {
                return Err(format!("the flash holds something else than was written, from 0x{address:06X} on"));
            }
        }
        self.set(self.pins.creset, true);
        self.flush()
    }

    /// Gives the pins back. The reset line is left to its pull-up, so the design runs on.
    pub fn close(mut self) -> Result<(), String> {
        self.flush()?;
        // the commands must be through before the mode changes
        self.is_done()?;
        self.order(BIT_MODE, 0)
    }
}
