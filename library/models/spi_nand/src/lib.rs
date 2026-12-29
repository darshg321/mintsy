//! NAND flash memory on SPI, as Micron's MT29F1G01: pages are read into a register, "cache" in the data sheet, and read out from there;
//! they are written the same way, and only whole blocks can be erased. Names and numbers are those of Micron's data sheet
//! "1Gb 3.3V x1, x2, x4: SPI NAND Flash Memory", revision G.
mod array;

use array::{Array, ERASED};
use board::{Figures, Kind, Model, Ns, Part, PartSpec, Setting};
use kit::bus::shell::{self, Device, Io};
use kit::bus::unknown;
use kit::bus::warn::warn_about;
use serde_json::{Value, json};
use std::path::Path;

const DONE: u32 = 0;

/// Bits of the status register (table 8).
const BUSY: u8 = 0x01;
const WRITABLE: u8 = 0x02;
const ERASE_FAILED: u8 = 0x04;
const PROGRAM_FAILED: u8 = 0x08;
/// Bits of the configuration register (tables 5 and 7).
const CORRECTS: u8 = 0x10;
const MODE: u8 = 0xC2;
const SPECIAL_PAGES: u8 = 0x40;
/// Table 6: all protection bits are set after power-on.
const ALL_LOCKED: u8 = 0x7C;

/// Pages behind the special mode: identity, parameters, then those that can be written once.
const PARAMETERS: usize = 1;
const FREE_PAGES: std::ops::Range<usize> = 2..12;

struct SpiNand {
    data_bytes: usize,
    spare_bytes: usize,
    blocks: usize,
    id: [u8; 2],
    name: String,
    read_time: Ns,
    program_time: Ns,
    erase_time: Ns,
    reset_time: Ns,
    /// Partial programs of a page between two erases (NOP).
    most_programs: u32,

    array: Array,
    special: Array,
    cache: Vec<u8>,
    status: u8,
    lock: u8,
    config: u8,
    /// Bytes since the chip select fell: operation code, address, dummies, data.
    head: [u8; 4],
    count: usize,
    work: Option<Work>,
    pages_read: u64,
    pages_written: u64,
    blocks_erased: u64,
    unique: u64,
    trouble: Option<String>,
}

/// What a busy chip does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Work {
    Read(usize),
    Program(usize),
    Erase(usize),
    Reset,
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let count = |key: &str, most: f64| figures.number(key).clamp(1.0, most) as usize;
    let (data_bytes, spare_bytes) = (count("page_bytes", 16384.0), count("spare_bytes", 4096.0));
    let (pages_per_block, blocks) = (count("pages_per_block", 1024.0), count("blocks", 65536.0));
    let page_bytes = data_bytes + spare_bytes;
    let mut array = Array::new(page_bytes, pages_per_block, blocks);
    let text = |key: &str| spec.params.get(key).and_then(Value::as_str);
    let trouble = text("image").and_then(|image| array.open(Path::new(image)).err());
    let name = text("order_code").unwrap_or(&spec.value).to_owned();
    // FNV-1a of the reference: every chip has another number
    let unique = spec
        .reference
        .bytes()
        .fold(0xCBF2_9CE4_8422_2325, |sum: u64, byte| (sum ^ u64::from(byte)).wrapping_mul(0x0100_0000_01B3));
    let device = SpiNand {
        data_bytes,
        spare_bytes,
        blocks,
        id: figures.range("id").map(|byte| byte as u8),
        name,
        read_time: figures.micros("read_us"),
        program_time: figures.micros("program_us"),
        erase_time: figures.micros("erase_us"),
        reset_time: figures.micros("reset_us"),
        most_programs: figures.number("programs_per_page").max(1.0) as u32,
        array,
        special: Array::new(page_bytes, FREE_PAGES.end, 1),
        cache: vec![ERASED; page_bytes],
        status: 0,
        lock: ALL_LOCKED,
        config: CORRECTS,
        head: [0; 4],
        count: 0,
        work: None,
        pages_read: 0,
        pages_written: 0,
        blocks_erased: 0,
        unique,
        trouble,
    };
    shell::part(spec, &SPI_NAND, device)
}

/// The CRC of ONFI's parameter page: polynomial 8005h, start value 4F4Eh.
fn crc(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0x4F4E, |crc, byte| {
        (0..8).fold(crc ^ u16::from(*byte) << 8, |crc, _| if crc & 0x8000 != 0 { crc << 1 ^ 0x8005 } else { crc << 1 })
    })
}

/// Operation codes with the number of bytes before their data: the code, address and dummies (table 2).
fn head_bytes(code: u8) -> usize {
    match code {
        0x0F | 0x1F | 0x9F => 2,
        0x02 | 0x84 => 3,
        0x03 | 0x0B | 0x13 | 0x10 | 0xD8 | 0x30 | 0x2C => 4,
        _ => 1,
    }
}

impl SpiNand {
    fn is_special(&self) -> bool {
        self.config & MODE == SPECIAL_PAGES
    }
    /// The address of a page behind its operation code.
    fn page(&self) -> usize {
        let [_, high, mid, low] = self.head;
        (usize::from(high) << 16 | usize::from(mid) << 8 | usize::from(low)) % self.array.pages()
    }
    fn column(&self) -> usize {
        usize::from(u16::from_be_bytes([self.head[1], self.head[2]]) & 0x0FFF)
    }

    /// Table 6. The bits count blocks, each step twice as many, from one end or the other; what is not in the table locks all.
    fn is_locked(&self, block: usize) -> bool {
        let (step, from_below) = (u32::from(self.lock >> 3 & 15), self.lock & 0x04 != 0);
        let count = match step {
            0 => 0,
            1..=10 => (1 << (step - 1)) * self.blocks / 1024,
            _ => self.blocks,
        };
        if from_below { block < count } else { block >= self.blocks - count }
    }

    fn begin_work(&mut self, io: &mut Io, work: Work, time: Ns) {
        self.status |= BUSY;
        self.work = Some(work);
        // a reset ends what was going on, and its end must not count for the reset
        io.cancel(DONE);
        io.after(time.max(1), DONE);
    }

    /// The chip select rises behind a command that was given completely.
    fn execute(&mut self, io: &mut Io) {
        let code = self.head[0];
        if self.count < head_bytes(code) {
            return;
        }
        match code {
            0x06 => self.status |= WRITABLE,
            0x04 => self.status &= !WRITABLE,
            0x13 => self.begin_work(io, Work::Read(self.page()), self.read_time),
            0x10 | 0xD8 => {
                if self.status & WRITABLE == 0 {
                    warn_about(io, Kind::Signal, "its write enable", |name| {
                        format!("{name} is written or erased without a write enable before it, and ignores it")
                    });
                    return;
                }
                if code == 0x10 {
                    self.status &= !PROGRAM_FAILED;
                    self.begin_work(io, Work::Program(self.page()), self.program_time);
                } else {
                    self.status &= !ERASE_FAILED;
                    self.begin_work(io, Work::Erase(self.page() / self.array.pages_per_block), self.erase_time);
                }
            }
            0xFF => {
                self.status &= !(PROGRAM_FAILED | ERASE_FAILED | WRITABLE);
                self.begin_work(io, Work::Reset, self.reset_time);
            }
            _ => {}
        }
    }

    fn finish(&mut self, io: &mut Io, work: Work) {
        self.status &= !BUSY;
        match work {
            Work::Read(page) => {
                self.pages_read += 1;
                if self.is_special() {
                    self.read_special(page);
                } else {
                    self.array.read(page, &mut self.cache);
                }
            }
            // "download first page at block 0 into cache register at default"
            Work::Reset => self.array.read(0, &mut self.cache),
            Work::Program(page) if self.is_special() => {
                if FREE_PAGES.contains(&page) {
                    self.special.program(page, &self.cache);
                    self.status &= !WRITABLE;
                } else {
                    self.status |= PROGRAM_FAILED;
                }
            }
            Work::Program(page) => {
                if self.is_locked(page / self.array.pages_per_block) {
                    self.status |= PROGRAM_FAILED;
                    return;
                }
                if self.array.is_passed(page) {
                    warn_about(io, Kind::Signal, "its order", |name| {
                        format!(
                            "{name}: a page is written after a later one of its block, but its maker allows only the order from the first on"
                        )
                    });
                }
                let (programs, most) = (self.array.program(page, &self.cache), self.most_programs);
                if programs > most {
                    warn_about(io, Kind::Signal, "its wear", |name| {
                        format!("{name}: a page was written more than {most} times without being erased, which its maker forbids")
                    });
                }
                self.pages_written += 1;
                self.status &= !WRITABLE;
            }
            Work::Erase(block) => {
                if self.is_special() || self.is_locked(block) {
                    self.status |= ERASE_FAILED;
                    return;
                }
                self.array.erase(block);
                self.blocks_erased += 1;
                self.status &= !WRITABLE;
            }
        }
    }

    fn read_special(&mut self, page: usize) {
        self.cache.fill(ERASED);
        match page {
            // sixteen copies of the number, each followed by its complement
            0 => {
                let number = [self.unique.to_be_bytes(), self.unique.rotate_left(17).to_be_bytes()].concat();
                let pair = number.iter().copied().chain(number.iter().map(|byte| !byte)).cycle();
                self.cache.iter_mut().take(16 * 32).zip(pair).for_each(|(cell, byte)| *cell = byte);
            }
            PARAMETERS => {
                let copy = self.parameters();
                self.cache.chunks_exact_mut(copy.len()).take(3).for_each(|place| place.copy_from_slice(&copy));
            }
            page if FREE_PAGES.contains(&page) => self.special.read(page, &mut self.cache),
            _ => {}
        }
    }

    /// Table 4.
    fn parameters(&self) -> [u8; 256] {
        let mut page = [0; 256];
        let mut put = |at: usize, bytes: &[u8]| page[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, b"ONFI");
        put(8, &[0x06, 0x00]);
        put(32, b"MICRON      ");
        let name: Vec<u8> = self.name.bytes().chain(std::iter::repeat(b' ')).take(20).collect();
        put(44, &name);
        put(64, &self.id[..1]);
        put(80, &(self.data_bytes as u32).to_le_bytes());
        put(84, &(self.spare_bytes as u16).to_le_bytes());
        put(86, &(self.data_bytes as u32 / 4).to_le_bytes());
        put(90, &(self.spare_bytes as u16 / 4).to_le_bytes());
        put(92, &(self.array.pages_per_block as u32).to_le_bytes());
        put(96, &(self.blocks as u32).to_le_bytes());
        put(100, &[1, 0, 1, 0x14, 0, 0x01, 0x05, 0x08]);
        put(110, &[self.most_programs as u8]);
        put(128, &[0x08]);
        put(133, &[0x58, 0x02, 0x10, 0x27, 0x46]);
        put(248, &[0x08]);
        let crc = crc(&page[..254]);
        page[254..].copy_from_slice(&crc.to_le_bytes());
        page
    }

    fn feature(&self, address: u8) -> u8 {
        match address {
            0xA0 => self.lock,
            0xB0 => self.config,
            0xC0 => self.status,
            _ => 0,
        }
    }
}

impl Device for SpiNand {
    const SPI_MODES: &'static [u8] = &[0, 3];

    fn reset(&mut self, io: &mut Io) {
        (self.status, self.lock, self.config, self.count) = (0, ALL_LOCKED, CORRECTS, 0);
        // the shell keeps it deaf for as long as it takes to get ready
        self.finish(io, Work::Reset);
        if let Some(why) = self.trouble.take() {
            io.warn(Kind::Program, |name| format!("{name} starts erased: {why}"));
        }
    }
    fn power_off(&mut self, io: &mut Io) {
        self.work = None;
        io.cancel(DONE);
    }

    fn begin(&mut self, _io: &mut Io, _read: bool) -> bool {
        self.count = 0;
        true
    }
    fn exchange(&mut self, io: &mut Io, mosi: u8) -> u8 {
        let out = self.next_out();
        let at = self.count;
        self.count += 1;
        if let Some(place) = self.head.get_mut(at) {
            *place = mosi;
        }
        let code = self.head[0];
        if at == 0 {
            // table 8: only the status can be read, and a reset given, while the chip is at work
            if self.status & BUSY != 0 && !matches!(code, 0x0F | 0xFF) {
                self.head[0] = 0;
                warn_about(io, Kind::Signal, "its work", |name| {
                    format!("{name} got the command 0x{code:02X} while it was busy with the last one, and ignores it")
                });
            }
            match code {
                0x02 => self.cache.fill(ERASED),
                0x3B | 0x6B | 0xBB | 0xEB | 0x32 | 0x34 => warn_about(io, Kind::Library, "its wires", |name| {
                    format!("{name}: transfers over two or four wires (0x{code:02X}) are not simulated")
                }),
                0x30 | 0x3F | 0x2C => {
                    io.warn(Kind::Library, |name| format!("{name}: the command 0x{code:02X} is not simulated"));
                }
                _ => {}
            }
            return out;
        }
        match (code, at) {
            (0x1F, 2) => match self.head[1] {
                0xA0 => self.lock = mosi,
                0xB0 => self.config = mosi,
                _ => {}
            },
            (0x02 | 0x84, 3..) => {
                let place = self.column() + at - 3;
                if let Some(cell) = self.cache.get_mut(place) {
                    *cell = mosi;
                }
            }
            _ => {}
        }
        out
    }
    fn next_out(&self) -> u8 {
        match (self.head[0], self.count) {
            (0x0F, 2..) => self.feature(self.head[1]),
            (0x9F, at @ 2..) => self.id[at % 2],
            (0x03 | 0x0B, at @ 4..) => self.cache.get(self.column() + at - 4).copied().unwrap_or(ERASED),
            _ => 0xFF,
        }
    }
    fn end(&mut self, io: &mut Io) {
        if self.count > 0 {
            self.execute(io);
        }
        self.count = 0;
    }

    fn timer(&mut self, io: &mut Io, _token: u32) {
        if let Some(work) = self.work.take() {
            self.finish(io, work);
        }
    }
    fn drawing(&self) -> [(&'static str, f64); 2] {
        let mode = match self.work {
            Some(Work::Read(_)) => "read",
            Some(Work::Program(_)) => "program",
            Some(Work::Erase(_)) => "erase",
            _ => "standby",
        };
        [(mode, 1.0), ("", 0.0)]
    }
    fn describe(&self) -> Value {
        json!({
            "megabytes": (self.data_bytes * self.array.pages()) >> 20,
            "busy": self.status & BUSY != 0,
            "pages_read": self.pages_read,
            "pages_written": self.pages_written,
            "blocks_erased": self.blocks_erased,
            // tells the project when there is something new to keep
            "blocks_written": self.pages_written + self.blocks_erased,
        })
    }
    fn settings(&self) -> Vec<Setting> {
        vec![Setting::text("save", "Save its contents to a file")]
    }
    fn set(&mut self, _io: &mut Io, key: &str, value: &Value) -> Result<(), String> {
        if key != "save" {
            return unknown(key);
        }
        let path = value.as_str().filter(|path| !path.is_empty()).ok_or("save needs the name of a file")?;
        self.array.save(Path::new(path))
    }
}

pub const SPI_NAND: Model = Model {
    name: "SpiNand",
    roles: &["VDD", "GND", "SCK", "SDI", "SDO", "CS", "WP", "HOLD", "NC"],
    required: &["VDD", "GND", "SCK", "SDI", "SDO", "CS"],
    supplies: &[("VDD", "GND")],
    shared_output: Some(("SDO", "CS")),
    needs: &[
        "supply",
        "supply_max",
        "signal_headroom",
        "input_levels",
        "spi_max_hz",
        "start_up_us",
        "page_bytes",
        "spare_bytes",
        "pages_per_block",
        "blocks",
        "id",
        "read_us",
        "program_us",
        "erase_us",
        "reset_us",
        "programs_per_page",
    ],
    ..Model::CHIP
};

board::module! { parts: { &SPI_NAND => new } }
