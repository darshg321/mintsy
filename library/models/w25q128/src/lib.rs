//! Winbond's `W25QxxJV` SPI flash from 2 to 16 MB. Section numbers refer to the W25Q128JV data sheet, revision F; the smaller ones differ in
//! size, identity and times, which are in their entries.
//!
//! A master that sends whole bytes gets the bytes of dual and quad instructions like any others: on how many lines they
//! would travel is not checked then. One that moves single pins has to use the right ones.
use board::host::fs::{File, OpenOptions};
use board::{Ctx, Figures, Kind, Lanes, Level, Model, Ns, Part, PartSpec, PinId, Severity, SpiTarget};
use kit::electrical::Appetite;
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom, Write};
use std::ops::Range;

/// W25Q128JV, where an entry does not say otherwise.
const SIZE_KB: f64 = 16384.0;
const SECTOR: usize = 4096;
/// To compare with as a whole: byte by byte a chip of 16 MB takes a moment.
static ERASED: [u8; SECTOR] = [0xFF; SECTOR];
const PAGE: usize = 256;
const BLOCK: u32 = 64 << 10;

const MANUFACTURER: u8 = 0xEF;

// Status register 1 and 2 bits (7.1)
const BUSY: u8 = 1 << 0;
const WEL: u8 = 1 << 1;
const TOP_BOTTOM: u8 = 1 << 5;
const SECTORS: u8 = 1 << 6;
const SRP: u8 = 1 << 7;
const SRL: u8 = 1 << 0;
const QUAD_ENABLE: u8 = 1 << 1;
const COMPLEMENT: u8 = 1 << 6;
const SUSPENDED: u8 = 1 << 7;
// Status register 3
const WPS: u8 = 1 << 2;
const WRITABLE: [u8; 3] = [0xFC, 0x7B, 0x64];

// 9.6: clock limits. The slowest one is for plain reads (03h), the middle one for supplies below 3 V.

/// JESD216 header and the first nine words of the basic table, built from the instructions in 8.1; the data sheet
/// leaves the full table to an application note.
const SFDP_HEADER: [u8; 16] = [b'S', b'F', b'D', b'P', 0, 1, 0, 0xFF, 0, 0, 1, 9, 0x80, 0, 0, 0xFF];
#[rustfmt::skip]
const SFDP_TABLE: [u8; 36] = [
    0xE5, 0x20, 0xF1, 0xFF, 0xFF, 0xFF, 0xFF, 0x07, 0x44, 0xEB, 0x08, 0x6B, 0x08, 0x3B, 0x42, 0xBB, 0xEE, 0xFF,
    0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00, 0x0C, 0x20, 0x0F, 0x52, 0x10, 0xD8, 0x00, 0xFF,
];

/// Self-timed work. It takes effect when it finishes.
#[derive(Clone)]
enum Job {
    Status([u8; 3]),
    Program { address: u32, page: Box<[u8; PAGE]> },
    Erase(Range<u32>),
    EraseAll,
    SecurityProgram { register: usize, page: Box<[u8; PAGE]> },
    SecurityErase(usize),
}

impl Job {
    fn can_suspend(&self) -> bool {
        matches!(self, Self::Program { .. } | Self::Erase(_))
    }
}

#[derive(Clone, Copy)]
struct Pins {
    vcc: PinId,
    gnd: PinId,
    cs: PinId,
    clk: PinId,
    di: PinId,
    data_out: PinId,
}

impl Pins {
    fn find(ctx: &Ctx) -> Option<Self> {
        Some(Self {
            vcc: ctx.pin("VCC")?,
            gnd: ctx.pin("GND")?,
            cs: ctx.pin("CS")?,
            clk: ctx.pin("CLK")?,
            di: ctx.pin("DI")?,
            data_out: ctx.pin("DO")?,
        })
    }
}

// Timer tokens
const JOB_DONE: u32 = 0;
const SUSPEND_DONE: u32 = 1;
const LOOK_AT_SUPPLY: u32 = 2;

/// The figures of its entry in `library/`, times in nanoseconds.
#[derive(Debug, Clone, Copy)]
struct Sheet {
    supply: [f64; 2],
    supply_max: f64,
    signal_headroom: f64,
    input_levels: [f64; 2],
    max_hz: u32,
    max_hz_low_supply: u32,
    max_hz_read: u32,
    first_select: Ns,
    first_write: Ns,
    power_down: Ns,
    wake: Ns,
    suspend: Ns,
    reset: Ns,
    write_status: Ns,
    page_program: Ns,
    erase_4k: Ns,
    erase_32k: Ns,
    erase_64k: Ns,
    erase_chip: Ns,
}

impl Sheet {
    fn read(spec: &PartSpec) -> Self {
        let figures = Figures::new(&spec.params);
        Self {
            supply: figures.range("supply"),
            supply_max: figures.number("supply_max"),
            signal_headroom: figures.number("signal_headroom"),
            input_levels: figures.range("input_levels"),
            max_hz: figures.number("max_hz") as u32,
            max_hz_low_supply: figures.number("max_hz_low_supply") as u32,
            max_hz_read: figures.number("max_hz_read") as u32,
            first_select: figures.micros("first_select_us"),
            first_write: figures.micros("first_write_us"),
            power_down: figures.micros("power_down_us"),
            wake: figures.micros("wake_us"),
            suspend: figures.micros("suspend_us"),
            reset: figures.micros("reset_us"),
            write_status: figures.micros("write_status_us"),
            page_program: figures.micros("page_program_us"),
            erase_4k: figures.micros("erase_4k_us"),
            erase_32k: figures.micros("erase_32k_us"),
            erase_64k: figures.micros("erase_64k_us"),
            erase_chip: figures.micros("erase_chip_us"),
        }
    }
}

pub struct W25q128 {
    sheet: Sheet,
    reference: String,
    pins: Option<Pins>,
    wp: Option<PinId>,
    hold: Option<PinId>,

    /// Bytes, a power of two.
    size: u32,
    data: Vec<u8>,
    /// Sectors that are not erased, for `describe`.
    used: Vec<bool>,
    /// Somebody else had `data` in hand, so `used` is out of date.
    filled: bool,
    security: [[u8; PAGE]; 3],
    /// Raw image; bytes past its end are erased.
    image: Option<File>,
    trouble: Option<String>,
    unique_id: [u8; 8],
    memory_type: u8,

    /// QE of -IQ and -JQ parts, which is "factory fixed" (7.1.4).
    fixed_quad: u8,
    supply: f64,

    /// Status registers without the live BUSY, WEL and SUS bits.
    status: [u8; 3],
    stored_status: [u8; 3],
    write_enabled: bool,
    volatile_enabled: bool,
    locks: [bool; 286],
    powered_down: bool,
    appetite: Appetite,
    reset_enabled: bool,
    /// Instructions are ignored before this time.
    deaf_until: Ns,
    writable_from: Ns,
    job: Option<(Job, Ns)>,
    paused: Option<(Job, Ns)>,

    selected: bool,
    held: bool,
    opcode: u8,
    /// Bytes since CS fell; 0 = the next one is the instruction.
    count: u32,
    ignored: bool,
    address: u32,
    /// 8.1.3, "continuous read": reads begin with the address after mode bits asked for it, and this is the instruction.
    continuous: Option<u8>,
    /// Section length for quad I/O reads (`EBh`), set by `77h`.
    wrap: Option<u32>,
    page: Box<[u8; PAGE]>,
    last: [u8; 2],
    programs: u64,
    erases: u64,
}

pub fn new(spec: &PartSpec) -> Box<dyn Part> {
    // 8.1.1: -IM and -JM parts answer 7018h and leave the factory with QE = 0.
    let upper = spec.param_str("part_number", &spec.value).to_uppercase();
    let hold_variant = ["IM", "JM"].iter().any(|suffix| upper.trim_end_matches(['Q', '*']).ends_with(suffix));
    let id = spec.reference.bytes().fold(0xD1_5EA5_ED00_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01B3));
    let size = (spec.param_f64("capacity_kb", SIZE_KB).clamp(64.0, 16384.0) as u32 * 1024).next_power_of_two();
    let mut chip = W25q128 {
        size,
        sheet: Sheet::read(spec),
        reference: spec.reference.clone(),
        pins: None,
        wp: None,
        hold: None,
        data: vec![0xFF; size as usize],
        used: vec![false; size as usize / SECTOR],
        filled: false,
        security: [[0xFF; PAGE]; 3],
        image: None,
        trouble: None,
        unique_id: id.to_be_bytes(),
        memory_type: if hold_variant { 0x70 } else { 0x40 },
        fixed_quad: if hold_variant { 0 } else { QUAD_ENABLE },
        supply: 3.3,
        status: [0; 3],
        stored_status: [0, if hold_variant { 0 } else { QUAD_ENABLE }, 0x60],
        write_enabled: false,
        volatile_enabled: false,
        locks: [true; 286],
        powered_down: false,
        appetite: Appetite::new(&spec.params),
        reset_enabled: false,
        deaf_until: 0,
        writable_from: 0,
        job: None,
        paused: None,
        selected: false,
        held: false,
        opcode: 0,
        count: 0,
        ignored: true,
        address: 0,
        continuous: None,
        wrap: None,
        page: Box::new([0xFF; PAGE]),
        last: [0; 2],
        programs: 0,
        erases: 0,
    };
    let path = spec.param_str("file", "");
    if !path.is_empty()
        && let Err(error) = chip.open_image(path)
    {
        chip.trouble = Some(format!("{}: flash image {path}: {error}", spec.reference));
    }
    Box::new(chip)
}

/// 7.1.8 and 7.1.9: the part of the array that status bits protect.
fn protected(status: [u8; 3], all: u32) -> Range<u32> {
    let level = status[0] >> 2 & 7;
    let size = match level {
        0 => 0,
        7 => all,
        // a 64th of the chip and its multiples, but no less than a block
        _ if status[0] & SECTORS == 0 => ((all / 64).max(BLOCK) << (level - 1)).min(all),
        1..=3 => (4 << 10) << (level - 1),
        _ => 32 << 10,
    };
    let bottom = status[0] & TOP_BOTTOM != 0;
    let range = if bottom { 0..size } else { all - size..all };
    match (status[1] & COMPLEMENT != 0, bottom) {
        (false, _) => range,
        (true, true) => size..all,
        (true, false) => 0..all - size,
    }
}

/// 7.1.10: 4 KB locks in the first and last block, 64 KB locks between.
fn lock_index(address: u32, size: u32) -> usize {
    let block = address / BLOCK;
    let sector = (address % BLOCK / SECTOR as u32) as usize;
    match block {
        0 => sector,
        last if last == size / BLOCK - 1 => 270 + sector,
        _ => 15 + block as usize,
    }
}

impl W25q128 {
    // ---- storage ----------------------------------------------------------------------------------------
    fn open_image(&mut self, path: &str) -> std::io::Result<()> {
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let mut buffer = Vec::new();
        Read::by_ref(&mut file).take(u64::from(self.size)).read_to_end(&mut buffer)?;
        self.data[..buffer.len()].copy_from_slice(&buffer);
        self.image = Some(file);
        self.count_used();
        Ok(())
    }

    fn count_used(&mut self) {
        self.filled = false;
        self.data.resize(self.size as usize, 0xFF);
        for (used, sector) in self.used.iter_mut().zip(self.data.chunks(SECTOR)) {
            *used = *sector != ERASED[..sector.len()];
        }
    }

    fn read_byte(&self, address: u32) -> u8 {
        self.data.get((address % self.size) as usize).copied().unwrap_or(0xFF)
    }

    fn save(&mut self, range: Range<u32>) {
        let Some(mut file) = self.image.take() else { return };
        let result = (|| {
            let length = file.metadata()?.len();
            if range.end - range.start == self.size {
                return file.set_len(0);
            }
            if u64::from(range.start) >= length && range.clone().all(|a| self.read_byte(a) == 0xFF) {
                return Ok(()); // past the end already means erased
            }
            let start = u64::from(range.start).min(length); // fill the gap
            let bytes: Vec<u8> = (start as u32..range.end).map(|a| self.read_byte(a)).collect();
            file.seek(SeekFrom::Start(start))?;
            file.write_all(&bytes)
        })();
        match result {
            Ok(()) => self.image = Some(file),
            Err(error) => self.trouble = Some(format!("{}: cannot save the flash image: {error}", self.reference)),
        }
    }

    fn program(&mut self, address: u32, data: &[u8]) {
        let address = address as usize;
        for (cell, new) in self.data[address..].iter_mut().zip(data) {
            *cell &= new; // programming only clears bits
        }
        self.used[address / SECTOR] = true;
        self.programs += 1;
        self.save(address as u32..(address + data.len()) as u32);
    }

    fn erase(&mut self, range: Range<u32>) {
        self.data[range.start as usize..range.end as usize].fill(0xFF);
        self.used[range.start as usize / SECTOR..range.end as usize / SECTOR].fill(false);
        self.erases += 1;
        self.save(range);
    }

    // ---- self-timed work --------------------------------------------------------------------------------
    fn begin_job(&mut self, ctx: &mut Ctx, job: Job, time: Ns) {
        self.job = Some((job, ctx.now() + time));
        self.appetite.set(ctx, &[("write", 1.0)]);
        ctx.after(time, JOB_DONE);
    }

    fn finish_job(&mut self, ctx: &mut Ctx) {
        let Some((job, _)) = self.job.take() else { return };
        self.write_enabled = false;
        match job {
            Job::Status(value) => {
                self.status = value;
                self.stored_status = value;
                self.update_hold(ctx);
            }
            Job::Program { address, page } => self.program(address, page.as_slice()),
            Job::Erase(range) => self.erase(range),
            Job::EraseAll => self.erase(0..self.size),
            Job::SecurityProgram { register, page } => {
                self.security[register].iter_mut().zip(page.iter()).for_each(|(cell, new)| *cell &= new);
            }
            Job::SecurityErase(register) => self.security[register] = [0xFF; PAGE],
        }
        self.report_trouble(ctx);
    }

    /// Power loss or reset in the middle of a job leaves it half done.
    fn abort_jobs(&mut self, ctx: &mut Ctx) {
        ctx.cancel(JOB_DONE);
        ctx.cancel(SUSPEND_DONE);
        let jobs = [self.job.take(), self.paused.take()];
        for (job, _) in jobs.into_iter().flatten() {
            match job {
                Job::Program { address, page } => self.program(address, &page[..PAGE / 2]),
                Job::Erase(range) => {
                    let half = (range.end - range.start) / 2 / SECTOR as u32 * SECTOR as u32;
                    self.erase(range.start..range.start + half);
                }
                Job::EraseAll => self.erase(0..self.size / 2),
                _ => {}
            }
            let name = &self.reference;
            ctx.report(Severity::Warning, Kind::Signal, &[name, "its interruption"], || {
                format!("{name} lost power or was reset while writing; the page or sector is now corrupt")
            });
        }
    }

    /// When the chip may be used for the first time. In the moment when a board is switched on nothing draws current yet, and leaks may
    /// hold a rail higher than it ever is again.
    fn look_at_supply(&mut self, ctx: &mut Ctx) {
        let Some(pins) = self.pins else { return };
        let volts = ctx.volts(pins.vcc).unwrap_or(self.supply);
        if (volts - self.supply).abs() > 0.05 {
            let [low, high] = self.sheet.input_levels;
            ctx.set_io(volts, low * volts, high * volts);
            self.limit_signals(ctx, pins, volts);
            self.supply = volts;
        }
        if volts > self.sheet.supply[1] + 0.05 {
            let (name, limit) = (&self.reference, self.sheet.supply[1]);
            ctx.report(Severity::Error, Kind::Limits, &[name], || {
                format!("{name} runs above its {limit:.1} V limit and may be damaged")
            });
        }
    }
    fn limit_signals(&self, ctx: &mut Ctx, pins: Pins, vcc: f64) {
        let signals = [Some(pins.cs), Some(pins.clk), Some(pins.di), Some(pins.data_out), self.wp, self.hold];
        signals.into_iter().flatten().for_each(|pin| ctx.limit_volts(pin, -0.6, vcc + self.sheet.signal_headroom));
    }

    fn report_trouble(&mut self, ctx: &mut Ctx) {
        if let Some(message) = self.trouble.take() {
            ctx.report(Severity::Warning, Kind::Program, &[&self.reference], || message);
        }
    }

    /// Back to the power-on state, 8.2.37.
    fn reset(&mut self) {
        self.status = self.stored_status;
        self.write_enabled = false;
        self.volatile_enabled = false;
        self.locks = [true; 286];
        self.powered_down = false;
        self.reset_enabled = false;
        self.continuous = None;
        self.wrap = None;
    }

    fn status_byte(&self, index: usize) -> u8 {
        let live = match index {
            0 => (u8::from(self.job.is_some()) * BUSY) | (u8::from(self.write_enabled) * WEL),
            1 if self.paused.is_some() => SUSPENDED,
            _ => 0,
        };
        self.status[index] | live
    }

    /// 4.4: /HOLD only works while QE is 0.
    fn update_hold(&mut self, ctx: &mut Ctx) {
        self.held = false;
        if self.status[1] & QUAD_ENABLE != 0 {
            return;
        }
        match self.hold.map(|pin| ctx.level(pin)) {
            Some(Level::Low) => self.held = true,
            Some(Level::High) => {}
            _ => {
                let name = &self.reference;
                ctx.report(Severity::Warning, Kind::Level, &[name], || {
                    format!("{name}: /HOLD floats while QE is 0, so the chip may stop listening at random")
                });
            }
        }
    }

    fn is_protected(&self, range: &Range<u32>) -> bool {
        if self.status[2] & WPS == 0 {
            let fixed = protected(self.status, self.size);
            return fixed.start < range.end && range.start < fixed.end;
        }
        range.clone().step_by(SECTOR).any(|address| self.locks[lock_index(address, self.size)])
    }

    // ---- instructions (chapter 8) -----------------------------------------------------------------------
    /// First byte after CS fell.
    fn decode(&mut self, ctx: &mut Ctx, opcode: u8) {
        self.opcode = opcode;
        self.address = 0;
        if matches!(opcode, 0x02 | 0x32 | 0x42) {
            self.page.fill(0xFF);
        }
        let quad = matches!(opcode, 0x32 | 0x6B | 0x94 | 0xEB);
        let writes =
            matches!(opcode, 0x01 | 0x02 | 0x06 | 0x11 | 0x20 | 0x31 | 0x32 | 0x42 | 0x44 | 0x50 | 0x52 | 0x60 | 0xC7 | 0xD8);
        let busy = self.job.is_some() && !matches!(opcode, 0x05 | 0x35 | 0x15 | 0x75 | 0x66 | 0x99);
        if busy && writes {
            // what the chip ignores has several reasons: the second name keeps them apart, or the first would hide the others
            let name = &self.reference;
            ctx.report(Severity::Warning, Kind::Signal, &[name, "its work"], || {
                format!("{name} ignored instruction {opcode:02X}h: the program or erase before it was still running")
            });
        }
        self.ignored = busy
            || ctx.now() < self.deaf_until
            || (self.powered_down && opcode != 0xAB)
            || (quad && self.status[1] & QUAD_ENABLE == 0)
            || (writes && ctx.now() < self.writable_from);
        if opcode != 0x99 {
            self.reset_enabled = false;
        }
    }

    fn takes_address(&self) -> bool {
        !matches!(self.opcode, 0x01 | 0x11 | 0x31 | 0x05 | 0x15 | 0x35 | 0x9F | 0x4B | 0x77 | 0xAB)
    }
    /// Bytes between the instruction and its data: the address, then dummy and mode bytes, 8.1.2 and 8.1.3.
    fn skip(&self) -> u32 {
        3 + match self.opcode {
            0x0B | 0x3B | 0x6B | 0xBB | 0x92 | 0x48 | 0x5A => 1,
            0xEB | 0x94 => 3,
            _ => 0,
        }
    }

    /// What the chip sends during byte `n` (from 1) after the instruction.
    fn answer(&self, n: u32) -> u8 {
        let skip = self.skip();
        if self.takes_address() && n <= skip {
            return 0xFF;
        }
        let index = n.saturating_sub(skip + 1);
        match self.opcode {
            0x05 => self.status_byte(0),
            0x35 => self.status_byte(1),
            0x15 => self.status_byte(2),
            0x9F => [MANUFACTURER, self.memory_type, self.capacity()][(n as usize - 1) % 3],
            0x4B if n > 4 => self.unique_id[(n as usize - 5) % 8],
            0xAB if n > 3 => self.capacity() - 1,
            0x03 | 0x0B | 0x3B | 0x6B | 0xBB | 0xEB => self.read_byte(self.address),
            0x90 | 0x92 | 0x94 => [MANUFACTURER, self.capacity() - 1][(self.address + index) as usize & 1],
            0x48 => self.security_register().map_or(0xFF, |r| self.security[r][(self.address + index) as usize % PAGE]),
            0x3D => u8::from(self.locks[lock_index(self.address, self.size)]),
            0x5A => {
                let at = (self.address + index) as usize % PAGE;
                let table = at.checked_sub(0x80).and_then(|i| SFDP_TABLE.get(i));
                SFDP_HEADER.get(at).or(table).copied().unwrap_or(0xFF)
            }
            _ => 0xFF,
        }
    }

    /// The chip takes byte `n` in.
    fn take(&mut self, n: u32, mosi: u8) {
        if self.takes_address() && n <= 3 {
            self.address = (self.address << 8 | u32::from(mosi)) & (self.size - 1);
            return;
        }
        let skip = self.skip();
        if n == 4 && matches!(self.opcode, 0xBB | 0xEB) {
            self.continuous = (mosi & 0x30 == 0x20).then_some(self.opcode); // M5-4 = (1, 0)
        }
        match self.opcode {
            0x01 | 0x11 | 0x31 => {
                if let Some(slot) = self.last.get_mut(n as usize - 1) {
                    *slot = mosi;
                }
            }
            0x77 if n == 4 => self.wrap = (mosi & 0x10 == 0).then_some(8 << (mosi >> 5 & 3)), // 8.2.12
            0x03 | 0x0B | 0x3B | 0x6B | 0xBB | 0xEB if n > skip => {
                let next = self.address + 1;
                self.address = match self.wrap.filter(|_| self.opcode == 0xEB) {
                    Some(length) => self.address & !(length - 1) | next & (length - 1),
                    None => next & (self.size - 1),
                };
            }
            0x02 | 0x32 | 0x42 => self.page[(self.address + n - skip - 1) as usize % PAGE] = mosi, // wraps inside the page
            _ => {}
        }
    }

    /// The third byte of the JEDEC number: the size as a power of two.
    fn capacity(&self) -> u8 {
        self.size.trailing_zeros() as u8
    }

    /// 8.2.29: registers 1 to 3 sit at 1000h, 2000h and 3000h.
    fn security_register(&self) -> Option<usize> {
        matches!(self.address >> 8, 0x10 | 0x20 | 0x30).then(|| (self.address >> 12) as usize - 1)
    }

    /// CS rose after a whole instruction with `n` bytes behind it.
    fn execute(&mut self, ctx: &mut Ctx, n: u32) {
        match self.opcode {
            0x06 => self.write_enabled = true,
            0x04 => self.write_enabled = false,
            0x50 => {
                self.volatile_enabled = true;
                return;
            }
            0x66 => self.reset_enabled = true,
            0x99 if self.reset_enabled => {
                self.abort_jobs(ctx);
                self.reset();
                self.update_hold(ctx);
                self.deaf_until = ctx.now() + self.sheet.reset;
            }
            0xB9 => {
                self.powered_down = true;
                self.appetite.set(ctx, &[("power_down", 1.0)]);
                self.deaf_until = ctx.now() + self.sheet.power_down;
            }
            0xAB if self.powered_down => {
                self.powered_down = false;
                self.appetite.set(ctx, &[("standby", 1.0)]);
                self.deaf_until = ctx.now() + self.sheet.wake;
            }
            0x75 if self.paused.is_none() && self.job.as_ref().is_some_and(|(job, _)| job.can_suspend()) => {
                ctx.after(self.sheet.suspend, SUSPEND_DONE);
            }
            0x7A => {
                if let Some((job, left)) = self.paused.take() {
                    self.begin_job(ctx, job, left);
                }
            }
            0x01 if n == 1 || n == 2 => self.write_status(ctx, 0, n as usize),
            0x31 if n == 1 => self.write_status(ctx, 1, 1),
            0x11 if n == 1 => self.write_status(ctx, 2, 1),
            0x02 | 0x32 if n > 3 => {
                let address = self.address & !(PAGE as u32 - 1);
                let job = Job::Program { address, page: self.page.clone() };
                self.modify(ctx, address..address + PAGE as u32, job, self.sheet.page_program);
            }
            0x20 if n == 3 => self.erase_block(ctx, SECTOR as u32, self.sheet.erase_4k),
            0x52 if n == 3 => self.erase_block(ctx, 32 << 10, self.sheet.erase_32k),
            0xD8 if n == 3 => self.erase_block(ctx, BLOCK, self.sheet.erase_64k),
            0x60 | 0xC7 if n == 0 => self.modify(ctx, 0..self.size, Job::EraseAll, self.sheet.erase_chip),
            0x42 | 0x44 if self.write_enabled => {
                // LB1 to LB3 lock the registers for good
                let register = self.security_register().filter(|r| self.status[1] >> (3 + r) & 1 == 0);
                match register {
                    Some(register) if self.opcode == 0x42 && n > 3 => {
                        let job = Job::SecurityProgram { register, page: self.page.clone() };
                        self.begin_job(ctx, job, self.sheet.page_program);
                    }
                    Some(register) if self.opcode == 0x44 && n == 3 => {
                        self.begin_job(ctx, Job::SecurityErase(register), self.sheet.erase_4k);
                    }
                    _ => {}
                }
            }
            0x36 | 0x39 if n == 3 && self.write_enabled => {
                self.locks[lock_index(self.address, self.size)] = self.opcode == 0x36;
                self.write_enabled = false;
            }
            0x7E | 0x98 if self.write_enabled => {
                self.locks = [self.opcode == 0x7E; 286];
                self.write_enabled = false;
            }
            _ => {}
        }
        self.volatile_enabled = false; // 50h counts only for the instruction right after it
    }

    fn erase_block(&mut self, ctx: &mut Ctx, size: u32, time: Ns) {
        let start = self.address & !(size - 1);
        self.modify(ctx, start..start + size, Job::Erase(start..start + size), time);
    }

    fn modify(&mut self, ctx: &mut Ctx, range: Range<u32>, job: Job, time: Ns) {
        let name = &self.reference;
        // 8.2.19: no erase while anything is suspended, no program while a program is suspended
        let blocked = match &self.paused {
            Some((Job::Program { .. }, _)) => true,
            Some(_) => matches!(job, Job::Erase(_) | Job::EraseAll),
            None => false,
        };
        if !self.write_enabled {
            ctx.report(Severity::Warning, Kind::Signal, &[name, "its write enable"], || {
                format!("{name} ignored a program or erase at 0x{:06X}: no write enable (06h) came first", range.start)
            });
        } else if self.is_protected(&range) {
            ctx.report(Severity::Warning, Kind::Signal, &[name, "its protection"], || {
                format!("{name} ignored a program or erase at 0x{:06X}: that area is write-protected", range.start)
            });
        } else if !blocked {
            self.begin_job(ctx, job, time);
        }
    }

    fn write_status(&mut self, ctx: &mut Ctx, first: usize, count: usize) {
        if self.status[1] & SRL != 0 || self.paused.is_some() || !(self.write_enabled || self.volatile_enabled) {
            return;
        }
        // 7.1.1: SRP hands the registers to /WP. With QE = 1 that pin is IO2 instead.
        if self.status[0] & SRP != 0 && self.status[1] & QUAD_ENABLE == 0 {
            let level = self.wp.map_or(Level::Floating, |pin| ctx.level(pin));
            if level != Level::High {
                let name = &self.reference;
                ctx.report(Severity::Warning, Kind::Signal, &[name, "its protection"], || {
                    format!("{name} ignored a status register write: SRP is set and /WP is not high")
                });
                return;
            }
        }
        let mut value = self.status;
        for index in first..first + count {
            let new = self.last[index - first] & WRITABLE[index];
            let fixed = self.status[index] & !WRITABLE[index];
            let one_time = if index == 1 { self.status[1] & 0x38 | self.fixed_quad } else { 0 }; // LB bits never go back
            value[index] = new | fixed | one_time;
        }
        if self.volatile_enabled {
            self.status = value;
            self.update_hold(ctx);
        } else {
            self.begin_job(ctx, Job::Status(value), self.sheet.write_status);
        }
    }
}

impl Part for W25q128 {
    fn start(&mut self, ctx: &mut Ctx) {
        self.report_trouble(ctx);
        let Some(pins) = Pins::find(ctx) else {
            let name = &self.reference;
            ctx.report(Severity::Error, Kind::Library, &[name], || format!("{name}: supply or bus pins are not identified"));
            return;
        };
        // works from the lowest operating voltage up to the absolute maximum
        self.appetite.at(Some(pins.vcc));
        ctx.require_power(pins.vcc, pins.gnd, self.sheet.supply[0], self.sheet.supply_max);
        self.wp = ctx.pin("WP");
        self.hold = ctx.pin("HOLD");
        ctx.limit_volts(pins.vcc, -0.6, self.sheet.supply_max);
        self.pins = Some(pins);
        self.limit_signals(ctx, pins, self.sheet.supply[1]);
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        let Some(pins) = self.pins else { return };
        self.selected = false; // 4.1: CS must fall after power-up before anything is accepted
        if !on {
            self.abort_jobs(ctx);
            ctx.cancel(LOOK_AT_SUPPLY);
            self.appetite.forget();
            return;
        }
        self.appetite.set(ctx, &[("standby", 1.0)]);
        let volts = ctx.volts(pins.vcc).unwrap_or(3.3);
        let [low, high] = self.sheet.input_levels;
        ctx.set_io(volts, low * volts, high * volts);
        self.supply = volts;
        self.limit_signals(ctx, pins, volts);
        ctx.after(self.sheet.first_select, LOOK_AT_SUPPLY);
        if self.filled {
            self.count_used();
        }
        self.reset();
        self.status[1] &= !SRL; // 7.1.1: a power cycle ends the lock-down
        self.stored_status[1] &= !SRL;
        self.update_hold(ctx);
        self.deaf_until = ctx.now() + self.sheet.first_select;
        self.writable_from = ctx.now() + self.sheet.first_write;
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, _level: Level) {
        if self.hold == Some(pin) {
            self.update_hold(ctx);
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        if token == LOOK_AT_SUPPLY {
            self.look_at_supply(ctx);
            return;
        }
        if token == JOB_DONE {
            self.finish_job(ctx);
        } else if let Some((job, end)) = self.job.take() {
            ctx.cancel(JOB_DONE);
            self.paused = Some((job, end.saturating_sub(ctx.now())));
        }
        if self.job.is_none() {
            self.appetite.set(ctx, &[("standby", 1.0)]);
        }
    }

    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        self.pins.is_some().then_some(self as &mut dyn SpiTarget)
    }

    fn contents(&mut self) -> Option<&mut Vec<u8>> {
        self.filled = true;
        Some(&mut self.data)
    }

    fn describe(&self) -> Value {
        json!({
            "jedec_id": format!("{MANUFACTURER:02X}{:02X}{:02X}", self.memory_type, self.capacity()),
            "busy": self.job.is_some(),
            "write_enabled": self.write_enabled,
            "powered_down": self.powered_down,
            "status": [self.status_byte(0), self.status_byte(1), self.status_byte(2)],
            "used_bytes": self.used.iter().filter(|used| **used).count() * SECTOR,
            "size_bytes": self.size,
            "programs": self.programs,
            "erases": self.erases,
        })
    }
}

impl SpiTarget for W25q128 {
    fn pins(&self) -> [PinId; 4] {
        self.pins.map_or([PinId(u32::MAX); 4], |p| [p.cs, p.clk, p.di, p.data_out])
    }
    fn max_hz(&self) -> u32 {
        match self.opcode {
            0x03 if self.count > 0 => self.sheet.max_hz_read,
            _ if self.supply < 3.0 => self.sheet.max_hz_low_supply,
            _ => self.sheet.max_hz,
        }
    }
    fn supports_mode(&self, mode: u8) -> bool {
        matches!(mode, 0 | 3)
    }
    fn select(&mut self, ctx: &mut Ctx, selected: bool) {
        if self.filled {
            self.count_used();
        }
        if !selected && self.selected && self.count > 0 && !self.ignored {
            self.execute(ctx, self.count - 1);
        }
        self.selected = selected;
        self.count = 0;
        if let Some(opcode) = self.continuous.filter(|_| selected && ctx.now() >= self.deaf_until) {
            (self.opcode, self.address, self.count, self.ignored) = (opcode, 0, 1, false);
        }
    }
    fn exchange(&mut self, ctx: &mut Ctx, mosi: u8) -> u8 {
        if !self.selected || self.held {
            return 0xFF;
        }
        let n = self.count;
        self.count = n.saturating_add(1);
        if n == 0 {
            self.decode(ctx, mosi);
            0xFF
        } else if self.ignored {
            0xFF
        } else {
            let out = self.answer(n);
            self.take(n, mosi);
            out
        }
    }
    /// The status registers only change with a job, whose end is a timer of ours, or with another instruction.
    fn is_same_again(&self) -> bool {
        matches!(self.opcode, 0x05 | 0x15 | 0x35) && !self.ignored
    }
    fn next_out(&self, _ctx: &Ctx) -> u8 {
        let silent = !self.selected || self.held || self.count == 0 || self.ignored;
        if silent { 0xFF } else { self.answer(self.count) }
    }
    /// Table 8.1.2 and 8.1.3: which bytes of an instruction travel on two or four lines.
    fn lanes(&self) -> Lanes {
        let n = self.count;
        if n == 0 || self.ignored || self.held {
            return Lanes::default();
        }
        let sends = n > self.skip();
        let (count, reads) = match self.opcode {
            0x3B if sends => (2, false),
            0x6B if sends => (4, false),
            0xBB | 0x92 => (2, !sends),
            0xEB | 0x94 => (4, !sends),
            0x32 if sends => (4, true),
            0x77 => (4, true),
            _ => (1, true),
        };
        Lanes { count, reads }
    }
    fn quad_pins(&self) -> Option<[PinId; 2]> {
        self.wp.zip(self.hold).map(|(wp, hold)| [wp, hold])
    }
}

pub const W25Q128: Model = Model {
    name: "W25Q128",
    roles: &["VCC", "GND", "CS", "CLK", "DI", "DO", "WP", "HOLD"],
    required: &["VCC", "GND", "CS", "CLK", "DI", "DO"],
    supplies: &[("VCC", "GND")],
    shared_output: Some(("DO", "CS")),
    needs: &[
        "supply",
        "supply_max",
        "signal_headroom",
        "input_levels",
        "max_hz",
        "max_hz_low_supply",
        "max_hz_read",
        "first_select_us",
        "first_write_us",
        "power_down_us",
        "wake_us",
        "suspend_us",
        "reset_us",
        "write_status_us",
        "page_program_us",
        "erase_4k_us",
        "erase_32k_us",
        "erase_64k_us",
        "erase_chip_us",
    ],
    ..Model::CHIP
};

board::module! { parts: { &W25Q128 => |spec| Some(new(spec)) } }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protection_table() {
        let range = |sr1: u8, sr2: u8| protected([sr1, sr2, 0], 16 << 20);
        assert!(range(0, 0).is_empty());
        assert_eq!(range(0b00_0001 << 2, 0), 0xFC_0000..0x100_0000); // upper 1/64
        assert_eq!(range(TOP_BOTTOM | 6 << 2, 0), 0..0x80_0000); // lower half
        assert_eq!(range(SECTORS | 2 << 2, 0), 0xFF_E000..0x100_0000); // 8 KB at the top
        assert_eq!(range(SECTORS | TOP_BOTTOM | 4 << 2, 0), 0..0x8000);
        assert_eq!(range(7 << 2, 0), 0..16 << 20);
        assert_eq!(range(0, COMPLEMENT), 0..16 << 20);
        assert_eq!(range(1 << 2, COMPLEMENT), 0..0xFC_0000);
        assert_eq!(range(SECTORS | TOP_BOTTOM | 2 << 2, COMPLEMENT), 0x2000..16 << 20);
        assert!(range(7 << 2, COMPLEMENT).is_empty());
    }

    #[test]
    fn every_lock_bit_is_reachable_once() {
        assert_eq!(lock_index(0xF000, 16 << 20), 15);
        assert_eq!(lock_index(0x1_0000, 16 << 20), 16);
        assert_eq!(lock_index(0xFE_FFFF, 16 << 20), 269);
        assert_eq!(lock_index(0xFF_0000, 16 << 20), 270);
        assert_eq!(lock_index(0xFF_FFFF, 16 << 20), 285);
        // the 2 MB chip has 32 blocks
        assert_eq!((lock_index(0x1E_0000, 2 << 20), lock_index(0x1F_0000, 2 << 20)), (45, 270));
        // W25Q16JV, 7.1.8: BP 1 is a 32nd, 5 half of it, 6 all
        assert_eq!(protected([1 << 2, 0, 0], 2 << 20), 0x1F_0000..0x20_0000);
        assert_eq!(protected([5 << 2, 0, 0], 2 << 20), 0x10_0000..0x20_0000);
        assert_eq!(protected([6 << 2, 0, 0], 2 << 20), 0..0x20_0000);
    }
}
