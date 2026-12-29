//! AT7456E (and MAX7456) on-screen display. References are to the AT7456E data sheet V1.1; the MAX7456 one
//! describes the same registers in more words.
//!
//! The model keeps registers, display memory and fonts. Pixels are drawn by the app from `describe()`.
mod font;
mod picture;

use board::{Ctx, Figures, Kind, Level, Model, Ns, Part, PartSpec, PinId, Screen, Severity, SpiTarget, VideoSignal};
use serde_json::{Value, json};

const US: Ns = 1_000;
const MS: Ns = 1_000_000;

const COLUMNS: usize = 30;
const CELLS: usize = 480;
/// The NVM stores 64 bytes per character, 54 of them pixels (figure 13).
const CHARACTER: usize = 64;

// Registers (table 3)
const VM0: u8 = 0x00;
const VM1: u8 = 0x01;
const HOS: u8 = 0x02;
const VOS: u8 = 0x03;
const DMM: u8 = 0x04;
const DMAH: u8 = 0x05;
const DMAL: u8 = 0x06;
const DMDI: u8 = 0x07;
const CMM: u8 = 0x08;
const CMAH: u8 = 0x09;
const CMAL: u8 = 0x0A;
const CMDI: u8 = 0x0B;
const OSDM: u8 = 0x0C;
const RB0: u8 = 0x10;
const RB15: u8 = 0x1F;
const OSDBL: u8 = 0x6C;

// VM0 bits
const EXTERNAL_SYNC_PIN: u8 = 1 << 7;
const PAL: u8 = 1 << 6;
const OSD_ON: u8 = 1 << 3;
const AT_VSYNC: u8 = 1 << 2;
const RESET_BIT: u8 = 1 << 1;
const BUFFER_OFF: u8 = 1 << 0;
// DMM bits
const FONT_AUTO: u8 = 1 << 7; // AT7456E only
const EIGHT_BIT: u8 = 1 << 6;
const CLEAR: u8 = 1 << 2;
const CLEAR_AT_VSYNC: u8 = 1 << 1;
const AUTO_INCREMENT: u8 = 1 << 0;
/// Attribute bit for characters 256 to 511; bits 7 to 5 are background, blink and invert.
const UPPER_FONT: u8 = 1 << 4;

// Timer tokens
const STARTED: u32 = 0;
const SOFT_RESET_DONE: u32 = 1;
const CLEARED: u32 = 2;
const NVM_DONE: u32 = 3;
const SYNC_CHANGED: u32 = 4;
const FIELD: u32 = 5;
const VSYNC_END: u32 = 6;
const TOKENS: std::ops::Range<u32> = 0..7;

#[derive(Clone, Copy)]
struct Pins {
    supplies: [(PinId, PinId); 3],
    cs: PinId,
    sclk: PinId,
    sdin: PinId,
    sdout: PinId,
    vin: PinId,
    vout: PinId,
    clkin: PinId,
}

impl Pins {
    fn find(ctx: &Ctx) -> Option<Self> {
        Some(Self {
            supplies: [
                (ctx.pin("DVDD")?, ctx.pin("DGND")?),
                (ctx.pin("AVDD")?, ctx.pin("AGND")?),
                (ctx.pin("PVDD")?, ctx.pin("PGND")?),
            ],
            cs: ctx.pin("CS")?,
            sclk: ctx.pin("SCLK")?,
            sdin: ctx.pin("SDIN")?,
            sdout: ctx.pin("SDOUT")?,
            vin: ctx.pin("VIN")?,
            vout: ctx.pin("VOUT")?,
            clkin: ctx.pin("CLKIN")?,
        })
    }
    fn limit_signals(self, ctx: &mut Ctx, highest: f64) {
        for pin in [self.cs, self.sclk, self.sdin, self.sdout] {
            ctx.limit_volts(pin, -0.3, highest);
        }
    }
}

/// Pins only the 28-pin package has, or that may be left open.
#[derive(Clone, Copy, Default)]
struct ExtraPins {
    reset: Option<PinId>,
    los: Option<PinId>,
    sag: Option<PinId>,
    vsync: Option<PinId>,
    sync_in: Option<PinId>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Off,
    /// No 27 MHz clock: nothing runs.
    NoClock,
    /// RESET pin low.
    Held,
    Starting,
    SoftReset,
    Ready,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Address,
    Write,
    Read,
    /// Second byte of a 16-bit display memory read (figure 20).
    ReadAttribute,
    /// Auto-increment was on when CS fell: every byte is data (figure 21).
    Stream,
}

/// The figures of its entry in `library/`, times in nanoseconds.
#[derive(Debug, Clone, Copy)]
struct Sheet {
    supply: [f64; 2],
    supply_max: f64,
    signal_headroom: f64,
    input_volts: [f64; 2],
    spi_max_hz: u32,
    start_up: Ns,
    soft_reset: Ns,
    clear: Ns,
    nvm_write: Ns,
    nvm_read: Ns,
    sync: Ns,
    clock_hz: f64,
}

impl Sheet {
    fn read(spec: &PartSpec) -> Self {
        let figures = Figures::new(&spec.params);
        Self {
            supply: figures.range("supply"),
            supply_max: figures.number("supply_max"),
            signal_headroom: figures.number("signal_headroom"),
            input_volts: figures.range("input_volts"),
            spi_max_hz: figures.number("spi_max_hz") as u32,
            start_up: figures.micros("start_up_us"),
            soft_reset: figures.micros("soft_reset_us"),
            clear: figures.micros("clear_us"),
            nvm_write: figures.micros("nvm_write_us"),
            nvm_read: figures.micros("nvm_read_us"),
            sync: figures.micros("sync_us"),
            clock_hz: figures.number("clock_hz"),
        }
    }
}

pub struct At7456e {
    sheet: Sheet,
    reference: String,
    pins: Option<Pins>,
    extra: ExtraPins,
    /// 512 characters, 256 on a MAX7456.
    characters: usize,

    state: State,
    /// Text is on the picture. Follows `VM0` bit 3 at once or, with bit 2 set, from the next field on.
    drawing: bool,
    clock_ok: bool,
    registers: [u8; 128],
    phase: Phase,
    address: u8,
    early_access: bool,

    display: [u8; CELLS],
    attributes: [u8; CELLS],
    font: Vec<u8>,
    font_text: String,
    font_version: u32,
    shadow: [u8; CHARACTER],
    nvm_busy: bool,

    /// Standard of the locked input, `None` while sync is lost.
    locked: Option<bool>,
    /// What `VIN` or `SYNC_IN` carries right now, before the 32-line filter.
    incoming: Option<bool>,
    field_origin: Ns,
    /// The picture when it was last looked at, and room for the next one.
    screen: Screen,
    draft: Vec<u8>,
}

pub fn new(spec: &PartSpec) -> Box<dyn Part> {
    let small = spec.param_str("part_number", &spec.value).to_uppercase().contains("MAX7456");
    let characters = if spec.param_f64("chars", if small { 256.0 } else { 512.0 }) > 256.0 { 512 } else { 256 };
    let mut sheet = Sheet::read(spec);
    if small {
        sheet.supply[0] = 4.75; // the MAX7456 is a 5 V part
    }
    let mut chip = At7456e {
        sheet,
        reference: spec.reference.clone(),
        pins: None,
        extra: ExtraPins::default(),
        characters,
        state: State::Off,
        drawing: false,
        clock_ok: false,
        registers: [0; 128],
        phase: Phase::Address,
        address: 0,
        early_access: false,
        display: [0; CELLS],
        attributes: [0; CELLS],
        font: font::default_font(characters, CHARACTER),
        font_text: "A".repeat(characters * font::BASE64_BYTES),
        font_version: 1,
        shadow: [0; CHARACTER],
        nvm_busy: false,
        locked: None,
        incoming: None,
        field_origin: 0,
        screen: Screen::default(),
        draft: Vec::new(),
    };
    for index in 0..characters {
        chip.publish_character(index);
    }
    Box::new(chip)
}

impl At7456e {
    fn register(&self, address: u8) -> u8 {
        self.registers[address as usize & 0x7F]
    }

    // ---- reset and power --------------------------------------------------------------------------------
    fn default_registers(&mut self) {
        let factory = self.registers[OSDBL as usize]; // survives a soft reset
        self.registers = [0; 128];
        self.drawing = false;
        for (address, value) in [(VM1, 0x47), (HOS, 0x20), (VOS, 0x10), (OSDM, 0x1B), (OSDBL, factory)] {
            self.registers[address as usize] = value;
        }
        self.registers[RB0 as usize..=RB15 as usize].fill(0x01);
        self.display = [0; CELLS];
        self.attributes = [0; CELLS];
    }

    fn stop_everything(&mut self, ctx: &mut Ctx) {
        for token in TOKENS {
            ctx.cancel(token);
        }
        self.nvm_busy = false;
        self.locked = None;
        self.incoming = None;
        self.phase = Phase::Address;
    }

    /// Power-on or hardware reset, once supplies are up.
    fn power_on_reset(&mut self, ctx: &mut Ctx, pins: Pins) {
        self.stop_everything(ctx);
        self.registers[OSDBL as usize] = 0x1B; // bits 3-0 are a factory value, any of 16
        self.default_registers();
        self.early_access = false;
        let name = &self.reference;
        let clock = ctx.crystal_hz(pins.clkin);
        self.clock_ok = clock.is_some_and(|hz| (hz / self.sheet.clock_hz - 1.0).abs() < 1e-3);
        match clock {
            None => {
                self.state = State::NoClock;
                ctx.report(Severity::Error, Kind::Silent, &[name, "clock"], || {
                    format!("{name} has no clock: it does not answer and gives no video")
                });
            }
            // each of these has a third name: what is wrong with the picture has several causes, and none may hide another
            Some(hz) if !self.clock_ok => ctx.report(Severity::Error, Kind::Signal, &[name, "its clock"], || {
                format!("{name} runs from {:.3} MHz instead of 27 MHz: it cannot lock its text to the picture", hz / 1e6)
            }),
            Some(_) => {}
        }
        if clock.is_some() {
            let reset = self.extra.reset.map(|pin| ctx.level(pin));
            if reset == Some(Level::Low) {
                self.state = State::Held;
            } else {
                if reset == Some(Level::Floating) {
                    let name = &self.reference;
                    ctx.report(Severity::Warning, Kind::Level, &[name], || {
                        format!("{name}: RESET floats, so the chip may reset at random")
                    });
                }
                self.state = State::Starting;
                ctx.after(self.sheet.start_up, STARTED);
            }
        }
        self.update_output(ctx, pins);
    }

    fn soft_reset(&mut self, ctx: &mut Ctx, pins: Pins) {
        for token in [CLEARED, NVM_DONE] {
            ctx.cancel(token);
        }
        self.nvm_busy = false;
        self.default_registers();
        self.registers[VM0 as usize] = RESET_BIT;
        self.state = State::SoftReset;
        ctx.after(self.sheet.soft_reset, SOFT_RESET_DONE);
        self.update_output(ctx, pins);
    }

    // ---- video ------------------------------------------------------------------------------------------
    fn sync_pin(&self, pins: Pins) -> PinId {
        let external = self.register(VM0) & EXTERNAL_SYNC_PIN != 0;
        self.extra.sync_in.filter(|_| external).unwrap_or(pins.vin)
    }

    /// Follow the sync source; the lock itself moves 32 lines later.
    fn check_input(&mut self, ctx: &mut Ctx, pins: Pins) {
        let signal = ctx.video(self.sync_pin(pins));
        let incoming = signal.as_ref().map(|signal| signal.pal);
        if incoming != self.incoming {
            // Page 10: the input clamp needs a 0.1 uF capacitor. Parts in the path go by their reference: C17
            let is_capacitor = |hop: &String| hop.strip_prefix('C').is_some_and(|n| n.starts_with(|c: char| c.is_ascii_digit()));
            if signal.is_some_and(|signal| !signal.path.iter().any(is_capacitor)) && self.register(VM0) & EXTERNAL_SYNC_PIN == 0 {
                let name = &self.reference;
                ctx.report(Severity::Warning, Kind::Signal, &[name, "its input"], || {
                    format!("{name} cannot clamp the picture: the camera is not coupled to VIN through a capacitor")
                });
            }
            self.incoming = incoming;
            ctx.cancel(SYNC_CHANGED);
            ctx.after(self.sheet.sync, SYNC_CHANGED);
        }
    }

    /// Table 1: does the chip make its own raster?
    fn internal_sync(&self) -> bool {
        match self.register(VM0) >> 4 & 3 {
            2 => false,
            3 => true,
            _ => self.locked.is_none(),
        }
    }

    fn update_output(&mut self, ctx: &mut Ctx, pins: Pins) {
        let vm0 = self.register(VM0);
        let running = matches!(self.state, State::Ready | State::SoftReset);
        let signal = if !running || vm0 & BUFFER_OFF != 0 {
            None
        } else if self.internal_sync() {
            Some(VideoSignal { source: self.reference.clone(), pal: vm0 & PAL != 0, ..VideoSignal::default() })
        } else {
            ctx.video(pins.vin).map(|mut signal| {
                let own_pin = format!("{}.VIN", self.reference);
                if signal.path.last() != Some(&own_pin) {
                    signal.path.push(own_pin);
                }
                signal
            })
        };
        let signal = signal.map(|mut signal| {
            signal.path.push(format!("{}.VOUT", self.reference));
            if self.drawing && self.clock_ok {
                signal.overlays.push(self.reference.clone());
            }
            signal
        });
        ctx.set_video(pins.vout, signal);
        if let Some(los) = self.extra.los {
            // Open drain: high through the pull-up means sync is lost
            if running && self.locked.is_some() { ctx.drive(los, 0.0, 40.0) } else { ctx.release(los) }
        }
    }

    fn field_time(&self) -> Ns {
        let pal = if self.internal_sync() { self.register(VM0) & PAL != 0 } else { self.locked == Some(true) };
        if pal { 20 * MS } else { 16_683_333 }
    }

    /// VSYNC falls. Commands that wait for the vertical blanking run here.
    fn field(&mut self, ctx: &mut Ctx) {
        self.field_origin = ctx.now();
        ctx.after(self.field_time(), FIELD);
        if let Some(pin) = self.extra.vsync {
            ctx.drive(pin, 0.0, 40.0);
            ctx.after(192 * US, VSYNC_END); // three lines
        }
        let wanted = self.register(VM0) & OSD_ON != 0;
        if self.drawing != wanted
            && let Some(pins) = self.pins
        {
            self.drawing = wanted;
            self.update_output(ctx, pins);
        }
        if self.register(DMM) & (CLEAR | CLEAR_AT_VSYNC) == CLEAR | CLEAR_AT_VSYNC {
            self.registers[DMM as usize] &= !CLEAR_AT_VSYNC;
            self.clear_display(ctx);
        }
    }

    fn status(&self, now: Ns) -> u8 {
        if self.state != State::Ready {
            return 1 << 6;
        }
        let line = (now - self.field_origin) % (64 * US);
        let vsync_high = now - self.field_origin >= 192 * US;
        let hsync_high = line >= 4_700;
        u8::from(self.nvm_busy) << 5
            | u8::from(vsync_high) << 4
            | u8::from(hsync_high) << 3
            | u8::from(self.locked.is_none()) << 2
            | u8::from(self.locked == Some(false)) << 1
            | u8::from(self.locked == Some(true))
    }

    // ---- display memory ---------------------------------------------------------------------------------
    fn clear_display(&mut self, ctx: &mut Ctx) {
        self.display = [0; CELLS];
        self.attributes = [0; CELLS];
        self.registers[DMM as usize] &= !AUTO_INCREMENT;
        ctx.after(self.sheet.clear, CLEARED);
    }

    fn cell(&self) -> usize {
        usize::from(self.register(DMAH) & 1) << 8 | usize::from(self.register(DMAL))
    }

    fn write_cell(&mut self, value: u8) {
        let mode = self.register(DMM);
        if mode & AUTO_INCREMENT != 0 && value == 0xFF {
            self.registers[DMM as usize] &= !AUTO_INCREMENT; // the escape character
            return;
        }
        let cell = self.cell();
        if cell < CELLS {
            if mode & EIGHT_BIT == 0 {
                self.display[cell] = value;
                self.attributes[cell] = (mode & 0x38) << 2; // DMM[5:3] to attribute bits 7 to 5
            } else if self.register(DMAH) & 2 == 0 {
                self.display[cell] = value;
            } else {
                let usable = if self.characters > 256 { 0xE0 | UPPER_FONT } else { 0xE0 };
                self.attributes[cell] = value & usable;
            }
        }
        if mode & AUTO_INCREMENT != 0 {
            let next = (cell + 1) & 0x1FF;
            self.registers[DMAL as usize] = next as u8;
            self.registers[DMAH as usize] = self.register(DMAH) & !1 | (next >> 8) as u8;
        }
    }

    // ---- character memory -------------------------------------------------------------------------------
    fn character(&self) -> usize {
        usize::from(self.register(CMAH)) | usize::from(self.register(CMAL) & 0x40) << 2
    }

    /// Keep the base64 copy for `describe()` up to date: 54 bytes are exactly 72 characters.
    fn publish_character(&mut self, index: usize) {
        let text = font::base64(&self.font[index * CHARACTER..index * CHARACTER + font::GLYPH_BYTES]);
        self.font_text.replace_range(index * font::BASE64_BYTES..(index + 1) * font::BASE64_BYTES, &text);
    }

    fn write_shadow(&mut self, value: u8) {
        let at = self.register(CMAL) & 0x3F;
        self.shadow[at as usize] = value;
        if self.register(DMM) & FONT_AUTO != 0 {
            self.registers[CMAL as usize] = self.register(CMAL) & 0x40 | (at + 1) & 0x3F;
            if at as usize + 1 >= font::GLYPH_BYTES {
                self.registers[DMM as usize] &= !FONT_AUTO; // all 54 bytes are in
            }
        }
    }

    fn nvm_command(&mut self, ctx: &mut Ctx, value: u8) {
        let time = match value >> 4 {
            0xA => self.sheet.nvm_write,
            0x5 => self.sheet.nvm_read,
            _ => return,
        };
        self.registers[CMM as usize] = value;
        self.nvm_busy = true;
        ctx.after(time, NVM_DONE);
    }

    fn finish_nvm(&mut self) {
        self.nvm_busy = false;
        let index = self.character();
        let cells = index * CHARACTER..(index + 1) * CHARACTER;
        if self.register(CMM) >> 4 == 0xA {
            self.font[cells].copy_from_slice(&self.shadow);
            self.font_version += 1;
            self.publish_character(index);
        } else {
            self.shadow.copy_from_slice(&self.font[cells]);
        }
        self.registers[CMM as usize] = 0;
    }

    // ---- registers --------------------------------------------------------------------------------------
    fn write_register(&mut self, ctx: &mut Ctx, address: u8, value: u8) {
        let Some(pins) = self.pins else { return };
        let clearing = self.register(DMM) & CLEAR != 0;
        let font_locked = self.nvm_busy || self.register(VM0) & OSD_ON != 0;
        // Notes 1 to 3 under table 3 say when a register may be written.
        match address {
            VM0 if !clearing && !self.nvm_busy => {
                if value & RESET_BIT != 0 {
                    return self.soft_reset(ctx, pins);
                }
                self.registers[VM0 as usize] = value;
                if value & AT_VSYNC == 0 {
                    self.drawing = value & OSD_ON != 0;
                }
                self.check_input(ctx, pins);
                self.update_output(ctx, pins);
            }
            DMM if !clearing => {
                let usable = if self.characters > 256 { 0xFF } else { 0x7F };
                self.registers[DMM as usize] = value & usable;
                if value & (CLEAR | CLEAR_AT_VSYNC) == CLEAR {
                    self.clear_display(ctx);
                }
            }
            DMAH | DMAL if !clearing => self.registers[address as usize] = value,
            DMDI if !clearing => {
                self.registers[DMDI as usize] = value;
                self.write_cell(value);
            }
            CMM if !font_locked => self.nvm_command(ctx, value),
            CMM => {
                let name = &self.reference;
                ctx.report(Severity::Warning, Kind::Signal, &[name, "its font"], || {
                    format!("{name} ignored a font command, because it was not ready for one")
                });
            }
            CMAH if !font_locked => self.registers[CMAH as usize] = value,
            CMAL if !font_locked => {
                // Bit 6 only exists with 512 characters; firmware uses it to tell the chips apart
                self.registers[CMAL as usize] = if self.characters > 256 { value } else { value & 0x3F };
            }
            CMDI if !font_locked => {
                self.registers[CMDI as usize] = value;
                self.write_shadow(value);
            }
            VM1 | HOS | VOS | OSDM | RB0..=RB15 => self.registers[address as usize] = value,
            OSDBL => self.registers[OSDBL as usize] = value & 0x10 | self.register(OSDBL) & 0x0F,
            _ => {}
        }
    }

    fn read_register(&self, now: Ns, address: u8) -> u8 {
        match address >> 4 {
            0xA => self.status(now),
            0xB => {
                let (cell, mode) = (self.cell().min(CELLS - 1), self.register(DMM));
                if mode & EIGHT_BIT != 0 && self.register(DMAH) & 2 != 0 { self.attributes[cell] } else { self.display[cell] }
            }
            0xC => self.shadow[usize::from(self.register(CMAL) & 0x3F)],
            _ => self.register(address),
        }
    }

    /// Text rows for people and tests; anything that is not plain ASCII in Betaflight's font layout becomes a dot.
    fn text(&self, rows: usize) -> Vec<String> {
        let letter = |c: &u8| match c {
            0x00 | 0x20 => ' ',
            0x21..=0x5F => *c as char,
            _ => '.',
        };
        self.display
            .chunks(COLUMNS)
            .take(rows)
            .map(|row| row.iter().map(letter).collect::<String>().trim_end().to_string())
            .collect()
    }
}

impl Part for At7456e {
    fn start(&mut self, ctx: &mut Ctx) {
        let Some(pins) = Pins::find(ctx) else {
            let name = &self.reference;
            ctx.report(Severity::Error, Kind::Library, &[name], || {
                format!("{name}: supply, bus, clock or video pins are not identified")
            });
            return;
        };
        for (supply, ground) in pins.supplies {
            ctx.require_power(supply, ground, self.sheet.supply[0], self.sheet.supply_max); // operating minimum to absolute maximum
            ctx.limit_volts(supply, -0.3, self.sheet.supply_max);
        }
        let [reset, los, sag, vsync, sync_in] = ["RESET", "LOS", "SAG", "VSYNC", "SYNC_IN"].map(|name| ctx.pin(name));
        self.extra = ExtraPins { reset, los, sag, vsync, sync_in };
        self.pins = Some(pins);
        ctx.feed_rest(pins.supplies[0].0);
        pins.limit_signals(ctx, self.sheet.supply[1] + self.sheet.signal_headroom);
    }

    fn on_power(&mut self, ctx: &mut Ctx, on: bool) {
        let Some(pins) = self.pins else { return };
        if !on {
            self.stop_everything(ctx);
            self.state = State::Off;
            ctx.set_video(pins.vout, None);
            return;
        }
        let volts = pins.supplies.map(|(supply, _)| ctx.volts(supply).unwrap_or(5.0));
        let [low, high] = self.sheet.input_volts;
        ctx.set_io(volts[0], low, high);
        pins.limit_signals(ctx, volts[0] + self.sheet.signal_headroom);
        if volts.iter().any(|v| *v > self.sheet.supply[1] + 0.05) {
            let (name, limit) = (&self.reference, self.sheet.supply[1]);
            ctx.report(Severity::Error, Kind::Limits, &[name], || {
                format!("{name} runs above its {limit:.2} V limit and may be damaged")
            });
        }
        if self.extra.sag.is_some_and(|pin| !ctx.is_soldered(pin)) {
            // Pin description: "must be connected to VOUT if not used", and table 2 for the usual capacitor
            let name = &self.reference;
            ctx.report(Severity::Error, Kind::Signal, &[name, "its SAG"], || {
                format!("{name}: SAG is open, so its video amplifier has no feedback")
            });
        }
        self.power_on_reset(ctx, pins);
    }

    fn on_level(&mut self, ctx: &mut Ctx, pin: PinId, level: Level) {
        let Some(pins) = self.pins else { return };
        if self.extra.reset != Some(pin) || matches!(self.state, State::Off | State::NoClock) {
            return;
        }
        if level == Level::Low {
            self.stop_everything(ctx);
            self.state = State::Held;
            self.update_output(ctx, pins);
        } else if self.state == State::Held {
            self.power_on_reset(ctx, pins);
        }
    }

    fn on_video(&mut self, ctx: &mut Ctx, _pin: PinId) {
        if let Some(pins) = self.pins
            && matches!(self.state, State::Ready | State::SoftReset)
        {
            self.check_input(ctx, pins);
            self.update_output(ctx, pins);
        }
    }

    fn on_timer(&mut self, ctx: &mut Ctx, token: u32) {
        let Some(pins) = self.pins else { return };
        match token {
            STARTED => {
                self.state = State::Ready;
                self.check_input(ctx, pins);
                self.update_output(ctx, pins);
                self.field(ctx);
            }
            SOFT_RESET_DONE => {
                self.registers[VM0 as usize] &= !RESET_BIT;
                self.state = State::Ready;
                self.check_input(ctx, pins);
                self.update_output(ctx, pins);
            }
            CLEARED => self.registers[DMM as usize] &= !CLEAR,
            NVM_DONE => self.finish_nvm(),
            SYNC_CHANGED => {
                self.locked = self.incoming;
                self.update_output(ctx, pins);
            }
            FIELD => self.field(ctx),
            _ => {
                if let Some(pin) = self.extra.vsync {
                    ctx.release(pin);
                }
            }
        }
    }

    fn spi(&mut self) -> Option<&mut dyn SpiTarget> {
        self.pins.is_some().then_some(self as &mut dyn SpiTarget)
    }

    fn screen(&mut self) -> Option<&Screen> {
        self.draw();
        Some(&self.screen)
    }
    /// Everything needed to draw the overlay. A cell shows `font` character `chars[i] + 256 * (attributes[i] >> 4 & 1)`;
    /// attribute bits 7, 6, 5 are local background, blink, invert. `font` is base64, 72 letters (54 bytes) per
    /// character, two bits per pixel from the top left: 0 black, 2 white, 1 and 3 transparent. It only changes
    /// together with `font_version`.
    fn describe(&self) -> Value {
        let (vm0, vm1) = (self.register(VM0), self.register(VM1));
        let pal = vm0 & PAL != 0;
        let rows = if pal { 16 } else { 13 };
        let state = match self.state {
            State::Off => "off",
            State::NoClock => "no clock",
            State::Held => "held in reset",
            State::Starting | State::SoftReset => "resetting",
            State::Ready => "ready",
        };
        // VM1[3:0]: blink time in fields, then the on : off ratio
        let blink = u64::from(2 * (vm1 >> 2 & 3) + 2) * if pal { 20 } else { 17 };
        let (on, off) = [(1, 1), (1, 2), (1, 3), (3, 1)][usize::from(vm1 & 3)];
        let brightness: Vec<[u8; 2]> = self.registers[RB0 as usize..=RB15 as usize]
            .iter()
            .map(|rb| [[0, 10, 20, 30][usize::from(rb >> 2 & 3)], [120, 100, 90, 80][usize::from(rb & 3)]])
            .collect();
        json!({
            "state": state,
            "osd_on": self.state == State::Ready && self.drawing,
            "sync": if self.internal_sync() { "internal" } else { "external" },
            "input": self.locked.map(|pal| if pal { "pal" } else { "ntsc" }),
            "standard": if pal { "pal" } else { "ntsc" },
            "rows": rows,
            "columns": COLUMNS,
            "chars": self.display[..rows * COLUMNS],
            "attributes": self.attributes[..rows * COLUMNS],
            "text": self.text(rows),
            "offset_x": i32::from(self.register(HOS) & 0x3F) - 32, // pixels, right is positive
            "offset_y": i32::from(self.register(VOS) & 0x1F) - 16, // pixels, down is positive
            "background_everywhere": vm1 & 0x80 != 0 || self.internal_sync(),
            "background_percent": u32::from(vm1 >> 4 & 7) * 7,
            "blink_on_ms": blink * on,
            "blink_off_ms": blink * off,
            "brightness": brightness, // per row: [black, white] in percent of OSD white
            "font_version": self.font_version,
            "font": self.font_text,
        })
    }
}

impl SpiTarget for At7456e {
    fn pins(&self) -> [PinId; 4] {
        self.pins.map_or([PinId(u32::MAX); 4], |p| [p.cs, p.sclk, p.sdin, p.sdout])
    }
    fn max_hz(&self) -> u32 {
        self.sheet.spi_max_hz
    }
    fn supports_mode(&self, mode: u8) -> bool {
        matches!(mode, 0 | 3) // data in on the rising edge, out on the falling edge
    }
    fn select(&mut self, _ctx: &mut Ctx, selected: bool) {
        let stream = selected && self.register(DMM) & (AUTO_INCREMENT | FONT_AUTO) != 0;
        self.phase = if stream { Phase::Stream } else { Phase::Address };
    }
    fn next_out(&self, ctx: &Ctx) -> u8 {
        let ready = self.state == State::Ready;
        match self.phase {
            Phase::Read if ready || self.address >> 4 == 0xA => self.read_register(ctx.now(), self.address),
            // Firmware polls the soft reset bit; nothing else can be read during a reset
            Phase::Read if self.state == State::SoftReset && self.address & 0x7F == VM0 => RESET_BIT,
            Phase::Read => 0,
            Phase::ReadAttribute => self.attributes[self.cell().min(CELLS - 1)] >> 1, // one bit lower than in 8-bit mode
            _ => 0xFF,
        }
    }
    fn exchange(&mut self, ctx: &mut Ctx, mosi: u8) -> u8 {
        let out = self.next_out(ctx);
        let ready = self.state == State::Ready;
        match self.phase {
            Phase::Address => {
                self.address = mosi;
                self.phase = if mosi & 0x80 != 0 { Phase::Read } else { Phase::Write };
                if self.state == State::Starting && !self.early_access {
                    self.early_access = true;
                    let name = &self.reference;
                    ctx.report(Severity::Warning, Kind::Silent, &[name, "start-up"], || {
                        format!("{name} was addressed within 50 ms of power-up or reset and ignored it")
                    });
                }
            }
            Phase::Write => {
                self.phase = Phase::Address;
                if ready {
                    self.write_register(ctx, self.address, mosi);
                }
            }
            Phase::Read => {
                let display = self.address >> 4 == 0xB && self.register(DMM) & EIGHT_BIT == 0;
                self.phase = if display { Phase::ReadAttribute } else { Phase::Address };
            }
            Phase::ReadAttribute => self.phase = Phase::Address,
            Phase::Stream => {
                if !ready {
                    return out;
                }
                if self.register(DMM) & FONT_AUTO != 0 {
                    self.write_shadow(mosi);
                } else {
                    self.write_cell(mosi);
                }
                if self.register(DMM) & (AUTO_INCREMENT | FONT_AUTO) == 0 {
                    self.phase = Phase::Address;
                }
            }
        }
        out
    }
}

pub const AT7456E: Model = Model {
    name: "AT7456E",
    roles: &[
        "DVDD", "AVDD", "PVDD", "DGND", "AGND", "PGND", "CS", "SCLK", "SDIN", "SDOUT", "RESET", "VIN", "VOUT", "SAG", "LOS",
        "VSYNC", "HSYNC", "SYNC_IN", "CLKIN", "XFB", "CLKOUT", "EP", "NC",
    ],
    required: &["DVDD", "AVDD", "PVDD", "DGND", "AGND", "PGND", "CS", "SCLK", "SDIN", "SDOUT", "VIN", "VOUT", "CLKIN", "XFB"],
    supplies: &[("DVDD", "DGND"), ("AVDD", "AGND"), ("PVDD", "PGND")],
    outputs: &["VOUT", "CLKOUT"],
    shared_output: Some(("SDOUT", "CS")),
    needs: &[
        "supply",
        "supply_max",
        "signal_headroom",
        "input_volts",
        "spi_max_hz",
        "start_up_us",
        "soft_reset_us",
        "clear_us",
        "nvm_write_us",
        "nvm_read_us",
        "sync_us",
        "clock_hz",
    ],
    ..Model::CHIP
};

board::module! { parts: { &AT7456E => |spec| Some(new(spec)) } }
