//! The configuration logic: how a bitstream gets into the chip after power-on, a reset or a warm boot. (Lattice
//! FPGA-TN-02001, "iCE40 Programming and Configuration"; timing from the data sheets, tables "sysCONFIG
//! Port Timing Specifications".)
use crate::bitstream::{Bitstream, Fault, Loader, Speed, Step, vector};
use crate::figures::Figures;
use crate::pins::{Pins, Port, Pull, WEAK_OHMS};
use board::{Fabric, Ns};
use std::rc::Rc;

const SECOND: u64 = 1_000_000_000;
/// "The iCE40 device then waits a minimum of 10 us before sending the next SPI PROM command" (section 9.4).
const FLASH_WAKES: Ns = 10_000;
/// `SPI_SS` high between two commands: a few clocks. Not documented.
const PAUSE: Ns = 500;
/// `tDONE_IO`: clocks from CDONE going high to the pads coming alive.
const WAKING_CLOCKS: u32 = 49;
/// Section 12: the chip starts over when it finds no synchronisation word "within its timeout period". How long that is
/// the note does not say; this is long enough for every comment in front of a bitstream.
const SYNC_BYTES: usize = 8192;
/// So many bytes without the synchronisation word are a failure and not just clocks in passing.
const LOST_BYTES: usize = 16;

/// What the chip should do now.
pub enum Event {
    /// The image is complete and CDONE goes high.
    Loaded(Box<Bitstream>),
    /// The pads belong to the design from now on.
    Awake,
    Failed(Failure),
}

/// Why there is no image, and what came in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub fault: Fault,
    pub bytes: usize,
    pub master: bool,
    /// The first bytes that came in.
    pub first: Vec<u8>,
}

enum Phase {
    /// No supply, or CRESET is low.
    Held,
    Clearing(Ns),
    Slave,
    Master(Reader),
    /// The one-time programmable memory inside the chip has it; the image is in at this time.
    Inside(Ns),
    /// So many clocks from outside, or this time, until the pads come alive.
    WakingClocks(u32),
    WakingUntil(Ns),
    Done,
    /// After an error in slave mode only a reset helps.
    Refused,
}

/// The master reading its flash.
struct Reader {
    stage: Stage,
    /// The clock runs since then, and this many cycles of it are over when the present byte is.
    from: Ns,
    cycles: u64,
    hz: u32,
    bytes: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Command AB is on its way.
    Wake,
    /// `SPI_SS` is high until then; what comes next.
    Pause(Ns, Next),
    /// Fast read, address, one byte of nothing.
    Command(u8),
    Data,
    /// Command B9.
    Sleep,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Read,
    Sleep,
}

pub struct Config {
    phase: Phase,
    slave: bool,
    loader: Loader,
    /// What came in front of the image, for its comment.
    head: Vec<u8>,
    bytes: usize,
    /// Bits of the byte that is coming in.
    shift: u8,
    bits: u8,
    /// Where the master starts to read.
    address: u32,
    /// Boots from the flash that failed since the last reset.
    pub attempts: u32,
    /// Contents of the memory inside the chip.
    inside: Option<Rc<[u8]>>,
    clear: Ns,
    flash_hz: [u32; 3],
}

/// Mode 3 in all pictures of the note: the clock rests high, data are taken when it rises.
const MODE: u8 = 3;

impl Reader {
    fn new(now: Ns, hz: u32) -> Self {
        Self { stage: Stage::Wake, from: now, cycles: 8, hz, bytes: 0 }
    }
    fn due(&self) -> Ns {
        match self.stage {
            Stage::Pause(until, _) => until,
            _ => self.from + self.cycles * SECOND / u64::from(self.hz),
        }
    }
    /// The next byte starts at `now`, with a new clock.
    fn restart(&mut self, now: Ns, stage: Stage) {
        (self.from, self.cycles, self.stage) = (now, 8, stage);
    }
}

impl Config {
    pub fn new(inside: Option<Rc<[u8]>>, figures: &Figures) -> Self {
        Self {
            phase: Phase::Held,
            slave: false,
            loader: Loader::default(),
            head: Vec::new(),
            bytes: 0,
            shift: 0,
            bits: 0,
            address: 0,
            attempts: 0,
            inside,
            clear: figures.clear,
            flash_hz: figures.flash_hz,
        }
    }

    fn hertz(&self, speed: Speed) -> u32 {
        self.flash_hz[speed as usize]
    }

    /// Reset or no supply: the pads rest and CDONE is low.
    pub fn hold(&mut self) {
        self.phase = Phase::Held;
        self.attempts = 0;
    }
    pub fn is_held(&self) -> bool {
        matches!(self.phase, Phase::Held)
    }
    /// The chip leaves reset. `slave`: `SPI_SS` is low at this moment.
    pub fn begin(&mut self, now: Ns, slave: bool) {
        (self.slave, self.address) = (slave, 0);
        self.clear(now);
    }
    /// `SB_WARMBOOT`: as master, with the start address in the table of the applet.
    pub fn warm_boot(&mut self, now: Ns, select: u8) {
        (self.slave, self.address, self.attempts) = (false, vector(select), 0);
        self.clear(now);
    }
    fn clear(&mut self, now: Ns) {
        self.phase = Phase::Clearing(now + self.clear);
        self.forget();
    }
    fn forget(&mut self) {
        self.loader = Loader::default();
        self.head.clear();
        (self.bytes, self.shift, self.bits) = (0, 0, 0);
    }

    /// When `step` wants to be called.
    pub fn due(&self) -> Option<Ns> {
        match &self.phase {
            Phase::Clearing(until) | Phase::Inside(until) | Phase::WakingUntil(until) => Some(*until),
            Phase::Master(reader) => Some(reader.due()),
            _ => None,
        }
    }

    pub fn step(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) -> Option<Event> {
        if self.due().is_none_or(|due| due > now) {
            return None;
        }
        match &mut self.phase {
            Phase::Clearing(_) if self.slave => {
                // "High indicates housekeeping done" (figure 13.2)
                pins.set_port(board, Port::Output, Pull::High);
                self.phase = Phase::Slave;
                None
            }
            Phase::Clearing(_) => {
                if let Some(image) = &self.inside {
                    let clocks = image.len() as u64 * 8;
                    self.phase = Phase::Inside(now + clocks * SECOND / u64::from(self.flash_hz[0]));
                    return None;
                }
                pins.set_port(board, Port::Clock, Pull::High);
                pins.set_port(board, Port::Output, Pull::High);
                pins.set_port(board, Port::Select, Pull::Low);
                self.phase = Phase::Master(Reader::new(now, self.flash_hz[0]));
                None
            }
            Phase::Inside(_) => {
                let image = self.inside.clone().unwrap_or_default();
                Some(match Bitstream::parse(&image) {
                    Ok(image) => {
                        self.wake_at(now, self.hertz(image.speed));
                        Event::Loaded(Box::new(image))
                    }
                    Err(fault) => {
                        self.phase = Phase::Refused;
                        Event::Failed(Failure {
                            fault,
                            bytes: image.len(),
                            master: false,
                            first: image.iter().copied().take(4).collect(),
                        })
                    }
                })
            }
            Phase::Master(_) => self.read(now, pins, board),
            Phase::WakingUntil(_) => {
                self.phase = Phase::Done;
                Some(Event::Awake)
            }
            _ => None,
        }
    }

    fn wake_at(&mut self, now: Ns, hz: u32) {
        self.phase = Phase::WakingUntil(now + u64::from(WAKING_CLOCKS) * SECOND / u64::from(hz));
    }

    /// The next step of the master.
    fn read(&mut self, now: Ns, pins: &mut Pins, board: &mut Fabric) -> Option<Event> {
        let Phase::Master(reader) = &mut self.phase else { return None };
        let [clock, output, input] = [Port::Clock, Port::Output, Port::Input].map(|port| pins.port(port));
        let hz = reader.hz;
        let exchange = |board: &mut Fabric, value: u8| board.spi_transfer(clock, output, input, value, hz, MODE);
        match reader.stage {
            Stage::Wake => {
                exchange(board, 0xAB);
                pins.set_port(board, Port::Select, Pull::High);
                reader.stage = Stage::Pause(now + FLASH_WAKES, Next::Read);
            }
            Stage::Pause(_, next) => {
                pins.set_port(board, Port::Select, Pull::Low);
                let stage = if next == Next::Read { Stage::Command(0) } else { Stage::Sleep };
                reader.restart(now, stage);
            }
            Stage::Command(at) => {
                let [_, high, middle, low] = self.address.to_be_bytes();
                exchange(board, [0x0B, high, middle, low, 0][usize::from(at.min(4))]);
                reader.cycles += 8;
                reader.stage = if at >= 4 { Stage::Data } else { Stage::Command(at + 1) };
            }
            Stage::Data => {
                let byte = exchange(board, 0);
                reader.cycles += 8;
                reader.bytes += 1;
                return self.take_from_flash(now, byte, pins, board);
            }
            Stage::Sleep => {
                exchange(board, 0xB9);
                pins.set_port(board, Port::Select, Pull::High);
                let hz = reader.hz;
                self.wake_at(now, hz);
                // the image was announced before
            }
        }
        None
    }

    fn take_from_flash(&mut self, now: Ns, byte: u8, pins: &mut Pins, board: &mut Fabric) -> Option<Event> {
        let step = self.push(byte);
        let hz = self.hertz(self.loader.speed());
        let Phase::Master(reader) = &mut self.phase else { return None };
        if hz != reader.hz {
            reader.hz = hz;
            reader.restart(now, Stage::Data);
        }
        let fault = match step {
            Step::More if self.loader.synchronised() || reader.bytes < SYNC_BYTES => return None,
            Step::More => Fault::NoSync,
            Step::Done => {
                pins.set_port(board, Port::Select, Pull::High);
                let image = Box::new(self.loader.finish(&self.head));
                if image.no_sleep {
                    self.wake_at(now, hz);
                } else {
                    reader.stage = Stage::Pause(now + PAUSE, Next::Sleep);
                }
                return Some(Event::Loaded(image));
            }
            Step::Jump(jump) => {
                let selected = if jump.cold_boot { pins.cold_boot_image() } else { None };
                self.address = selected.map_or(jump.address, vector);
                pins.set_port(board, Port::Select, Pull::High);
                reader.stage = Stage::Pause(now + PAUSE, Next::Read);
                reader.bytes = 0;
                reader.hz = self.flash_hz[0];
                self.forget();
                return None;
            }
            Step::Fault(fault) => fault,
        };
        let failure = Failure { fault, bytes: reader.bytes, master: true, first: self.first() };
        // "attempts to restart the configuration process from the very beginning". The note speaks of six attempts; the
        // UP5K on a real board with crossed data lines went on and on.
        self.attempts = self.attempts.saturating_add(1);
        for port in [Port::Clock, Port::Output, Port::Select] {
            pins.set_port(board, port, Pull::Up(WEAK_OHMS));
        }
        self.address = 0;
        self.clear(now);
        Some(Event::Failed(failure))
    }

    fn first(&self) -> Vec<u8> {
        self.head.iter().copied().take(4).collect()
    }
    fn push(&mut self, byte: u8) -> Step {
        self.bytes += 1;
        if !self.loader.synchronised() {
            self.head.push(byte);
        }
        self.loader.push(byte)
    }

    // ---- slave ---------------------------------------------------------------------------------------------
    /// `SPI_SCK` rises. `selected`: `SPI_SS` is low, `data`: `SPI_SI` is high.
    pub fn clock(&mut self, selected: bool, data: bool) -> Option<Event> {
        match &mut self.phase {
            Phase::Slave if selected => {
                self.shift = self.shift << 1 | u8::from(data);
                self.bits += 1;
                if self.bits < 8 {
                    return None;
                }
                self.bits = 0;
                let byte = self.shift;
                match self.push(byte) {
                    Step::More => None,
                    Step::Done => {
                        self.phase = Phase::WakingClocks(WAKING_CLOCKS);
                        Some(Event::Loaded(Box::new(self.loader.finish(&self.head))))
                    }
                    // a slave cannot go to another address
                    Step::Jump(jump) => Some(self.refuse(Fault::BadJump { address: jump.address })),
                    Step::Fault(fault) => Some(self.refuse(fault)),
                }
            }
            Phase::WakingClocks(left) => {
                *left -= 1;
                if *left > 0 {
                    return None;
                }
                self.phase = Phase::Done;
                Some(Event::Awake)
            }
            _ => None,
        }
    }
    /// The clock at `SPI_SCK` runs by itself from now on.
    pub fn free_clock(&mut self, now: Ns, hz: f64) {
        if let Phase::WakingClocks(left) = self.phase {
            self.phase = Phase::WakingUntil(now + (f64::from(left) / hz.max(1.0) * 1e9) as Ns);
        }
    }
    /// `SPI_SS` went high. Whoever sends an image does that at its end, so it should have been recognised.
    pub fn deselected(&mut self) -> Option<Event> {
        self.bits = 0;
        if !matches!(self.phase, Phase::Slave) || self.bytes < LOST_BYTES {
            return None;
        }
        let fault = if self.loader.synchronised() { Fault::Short(self.bytes) } else { Fault::NoSync };
        let failure = Failure { fault, bytes: self.bytes, master: false, first: self.first() };
        // more may follow: the chip itself does not care
        Some(Event::Failed(failure))
    }
    fn refuse(&mut self, fault: Fault) -> Event {
        self.phase = Phase::Refused;
        Event::Failed(Failure { fault, bytes: self.bytes, master: false, first: self.first() })
    }
    /// It is clearing its memory as a slave: whatever is clocked in now is lost.
    pub fn is_deaf(&self) -> bool {
        self.slave && matches!(self.phase, Phase::Clearing(_))
    }

    /// One word for the status.
    pub fn state(&self) -> &'static str {
        match self.phase {
            Phase::Held => "held in reset",
            Phase::Clearing(_) => "clearing its memory",
            Phase::Slave => "waiting for a bitstream (SPI slave)",
            Phase::Master(_) => "reading the flash",
            Phase::Inside(_) => "reading its own memory",
            Phase::WakingClocks(_) | Phase::WakingUntil(_) => "configured, starting",
            Phase::Done => "configured",
            Phase::Refused => "refused the bitstream",
        }
    }
}
