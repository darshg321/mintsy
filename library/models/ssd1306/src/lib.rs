//! SSD1306 OLED controller with its panel, on I2C or 4-wire SPI. Section and table numbers refer to Solomon Systech's
//! SSD1306 revision 1.1 and its application note on the charge pump, revision 0.4.
//!
//! The picture is drawn once per frame, and only if something changed. It is what somebody sees who holds the usual
//! module the right way up: with segments and rows remapped (`A1`, `C8`), as every driver sets them.
use board::{Edge, Figures, Kind, Level, Model, Mount, Ns, Part, PartSpec, PinId, Screen, Severity};
use kit::bus::I2C;
use kit::bus::shell::{self, Device, Io};
use kit::bus::unknown;
use kit::bus::warn::warn_about;
use serde_json::{Value, json};

const COLUMNS: usize = 128;
const PAGES: usize = 8;

const FRAME: u32 = 0;
const SCROLL: u32 = 1;

/// Table 9-1: frames between two scroll steps.
const SCROLL_FRAMES: [Ns; 8] = [5, 64, 128, 256, 3, 4, 25, 2];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Addressing {
    Horizontal,
    Vertical,
    Page,
}

/// Where the next byte of an I2C transfer goes (8.1.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Control {
    Expected,
    /// Data or command, for one byte or for the rest of the transfer.
    Payload {
        data: bool,
        rest: bool,
    },
}

#[derive(Debug, Clone, Copy, Default)]
struct Scroll {
    on: bool,
    left: bool,
    first_page: usize,
    last_page: usize,
    interval: usize,
    /// Rows per step.
    vertical: usize,
    /// Rows scrolled so far.
    shift: usize,
}

/// Everything that a reset brings back (8.5 and the reset values of table 9-1).
struct Settings {
    on: bool,
    all_on: bool,
    inverse: bool,
    contrast: u8,
    pump: bool,
    addressing: Addressing,
    columns: [usize; 2],
    pages: [usize; 2],
    column: usize,
    page: usize,
    start_line: usize,
    offset: usize,
    rows: usize,
    segments_remapped: bool,
    rows_remapped: bool,
    /// Table 10-3: rows alternate between the two sides of the chip; the sides are swapped.
    alternate: bool,
    swapped: bool,
    divider: u8,
    precharge: u8,
    scroll: Scroll,
    /// Rows above the scroll area, and in it.
    scroll_area: [usize; 2],
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            on: false,
            all_on: false,
            inverse: false,
            contrast: 0x7F,
            pump: false,
            addressing: Addressing::Page,
            columns: [0, COLUMNS - 1],
            pages: [0, PAGES - 1],
            column: 0,
            page: 0,
            start_line: 0,
            offset: 0,
            rows: 64,
            segments_remapped: false,
            rows_remapped: false,
            alternate: true,
            swapped: false,
            divider: 1,
            precharge: 0x22,
            scroll: Scroll::default(),
            scroll_area: [0, 64],
        }
    }
}

struct Ssd1306 {
    /// Rows of the panel, and whether they alternate between the sides of the chip.
    height: usize,
    panel_alternates: bool,
    color: [f64; 3],
    /// Hertz of the display clock before the divider.
    oscillator: f64,
    /// Voltages on VCC that light the panel.
    panel_volts: [f64; 2],
    pump_volts: f64,

    data_command: Option<PinId>,
    reset_pin: Option<PinId>,
    panel_supply: Option<PinId>,
    on_spi: bool,

    memory: [[u8; COLUMNS]; PAGES],
    settings: Settings,
    control: Control,
    command: Vec<u8>,
    held_in_reset: bool,
    dark_reported: bool,
    frame_due: bool,
    screen: Screen,
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let height = if figures.number("height") == 32.0 { 32 } else { 64 };
    let color = <[f64; 3]>::try_from(figures.list("color")).unwrap_or([1.0; 3]);
    // The memory comes up with random contents, which is what an uncleared display shows.
    let mut state = spec.reference.bytes().fold(0x9E37_79B9_u32, |state, byte| state.rotate_left(5) ^ u32::from(byte)) | 1;
    let mut memory = [[0; COLUMNS]; PAGES];
    for byte in memory.iter_mut().flatten() {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        *byte = (state >> 11) as u8;
    }
    let device = Ssd1306 {
        height,
        panel_alternates: height == 64,
        color,
        oscillator: figures.number("oscillator_hz").max(1000.0),
        panel_volts: figures.range("panel_volts"),
        pump_volts: figures.number("pump_volts"),
        data_command: None,
        reset_pin: None,
        panel_supply: None,
        on_spi: false,
        memory,
        settings: Settings::default(),
        control: Control::Expected,
        command: Vec::with_capacity(8),
        held_in_reset: false,
        dark_reported: false,
        frame_due: false,
        screen: Screen { width: COLUMNS as u32, height: height as u32, rgb: vec![0; COLUMNS * height * 3], version: 0 },
    };
    shell::part(spec, &SSD1306, device)
}

impl Ssd1306 {
    /// 8.3: one frame is the clocks per row times the rows.
    fn frame_time(&self) -> Ns {
        let Settings { divider, precharge, rows, .. } = self.settings;
        let clocks = u32::from(precharge & 0x0F) + u32::from(precharge >> 4) + 50;
        (f64::from(divider) * f64::from(clocks) * rows as f64 / self.oscillator * 1e9) as Ns
    }

    /// Something visible changed: draw it with the next frame.
    fn touch(&mut self, io: &mut Io) {
        if !std::mem::replace(&mut self.frame_due, true) {
            io.after(self.frame_time(), FRAME);
        }
    }

    // ---- commands (table 9-1) -----------------------------------------------------------------------------
    fn length(command: u8) -> usize {
        match command {
            0x26 | 0x27 => 7,
            0x29 | 0x2A => 6,
            0x21 | 0x22 | 0xA3 => 3,
            0x20 | 0x81 | 0x8D | 0xA8 | 0xD3 | 0xD5 | 0xD9 | 0xDA | 0xDB => 2,
            _ => 1,
        }
    }

    fn command_byte(&mut self, io: &mut Io, value: u8) {
        self.command.push(value);
        if self.command.len() == Self::length(self.command[0]) {
            let command = std::mem::take(&mut self.command);
            self.run(io, &command);
            self.command = command;
            self.command.clear();
            self.touch(io);
        }
    }

    fn run(&mut self, io: &mut Io, command: &[u8]) {
        let set = &mut self.settings;
        let low = usize::from(command[0] & 0x0F);
        let value = command.get(1).copied().unwrap_or(0);
        let last = command.get(2).copied().unwrap_or(0);
        match command[0] {
            0x00..=0x0F => set.column = set.column & 0x70 | low,
            0x10..=0x1F => set.column = (set.column & 0x0F | low << 4) & 0x7F,
            0x20 => {
                set.addressing = match value & 3 {
                    0 => Addressing::Horizontal,
                    1 => Addressing::Vertical,
                    _ => Addressing::Page,
                }
            }
            0x21 => {
                set.columns = [value, last].map(|column| usize::from(column & 0x7F));
                set.column = set.columns[0];
            }
            0x22 => {
                set.pages = [value, last].map(|page| usize::from(page & 7));
                set.page = set.pages[0];
            }
            0x26 | 0x27 | 0x29 | 0x2A => {
                if set.scroll.on {
                    warn_about(io, Kind::Signal, "its scrolling", |name| {
                        format!("{name}: scrolling is set up while it runs, which its datasheet forbids")
                    });
                }
                let vertical = if command[0] >= 0x29 { usize::from(command[5] & 0x3F) } else { 0 };
                set.scroll = Scroll {
                    on: false,
                    left: matches!(command[0], 0x27 | 0x2A),
                    first_page: usize::from(command[2] & 7),
                    interval: usize::from(command[3] & 7),
                    last_page: usize::from(command[4] & 7),
                    vertical,
                    shift: 0,
                };
            }
            0x2E => {
                (set.scroll.on, set.scroll.shift) = (false, 0);
                io.cancel(SCROLL);
            }
            0x2F => {
                set.scroll.on = true;
                self.schedule_scroll(io);
            }
            0x40..=0x7F => set.start_line = usize::from(command[0] & 0x3F),
            0x81 => set.contrast = value,
            0x8D => {
                set.pump = value & 4 != 0;
                self.show_pump(io);
            }
            0xA0 | 0xA1 => set.segments_remapped = low == 1,
            0xA3 => set.scroll_area = [usize::from(value & 0x3F), usize::from(last & 0x7F).max(1)],
            0xA4 | 0xA5 => set.all_on = low == 5,
            0xA6 | 0xA7 => set.inverse = low == 7,
            0xA8 => {
                if value & 0x3F >= 15 {
                    set.rows = usize::from(value & 0x3F) + 1;
                }
            }
            0xAE | 0xAF => {
                set.on = low == 15;
                self.show_pump(io);
            }
            0xB0..=0xB7 => set.page = low,
            0xC0..=0xCF => set.rows_remapped = low & 8 != 0,
            0xD3 => set.offset = usize::from(value & 0x3F),
            0xD5 => set.divider = (value & 0x0F) + 1,
            0xD9 => set.precharge = value,
            0xDA => (set.alternate, set.swapped) = (value & 0x10 != 0, value & 0x20 != 0),
            0xDB | 0xE3 => {}
            other => io.tell(Severity::Info, Kind::Signal, |name| {
                format!("{name} got the command 0x{other:02X}, which its datasheet does not list")
            }),
        }
    }

    // ---- picture memory (10.1.3) --------------------------------------------------------------------------
    fn data_byte(&mut self, io: &mut Io, value: u8) {
        let set = &mut self.settings;
        if set.scroll.on {
            warn_about(io, Kind::Signal, "its memory", |name| {
                format!("{name}: its memory is written while it scrolls, which the datasheet forbids (10.2.4)")
            });
        }
        // 10.1.8: the remap takes effect when data is written
        let segment = if set.segments_remapped { COLUMNS - 1 - set.column } else { set.column };
        self.memory[set.page][segment] = value;
        // One step of a pointer in its window; true when it went back to the start.
        let step = |pointer: &mut usize, [first, last]: [usize; 2], end: usize| {
            let wraps = *pointer == last || *pointer == end;
            *pointer = if wraps { first } else { *pointer + 1 };
            wraps
        };
        match set.addressing {
            Addressing::Page => set.column = (set.column + 1) % COLUMNS,
            Addressing::Horizontal => {
                if step(&mut set.column, set.columns, COLUMNS - 1) {
                    step(&mut set.page, set.pages, PAGES - 1);
                }
            }
            Addressing::Vertical => {
                if step(&mut set.page, set.pages, PAGES - 1) {
                    step(&mut set.column, set.columns, COLUMNS - 1);
                }
            }
        }
        self.touch(io);
    }

    // ---- scrolling (10.2) ---------------------------------------------------------------------------------
    fn schedule_scroll(&self, io: &mut Io) {
        io.cancel(SCROLL);
        io.after(SCROLL_FRAMES[self.settings.scroll.interval] * self.frame_time(), SCROLL);
    }
    fn scroll(&mut self, io: &mut Io) {
        let Scroll { left, first_page, last_page, vertical, .. } = self.settings.scroll;
        for page in self.memory.iter_mut().take(last_page + 1).skip(first_page) {
            // right is where the columns count to, also when they are remapped: so drivers name it and so it looks
            if left == self.settings.segments_remapped { page.rotate_right(1) } else { page.rotate_left(1) }
        }
        let rows = self.settings.scroll_area[1];
        self.settings.scroll.shift = (self.settings.scroll.shift + vertical) % rows;
        self.schedule_scroll(io);
        self.touch(io);
    }

    // ---- the panel ----------------------------------------------------------------------------------------
    /// The pump lifts VCC to 7.5 V while the display is on.
    fn show_pump(&mut self, io: &mut Io) {
        let Some(pin) = self.panel_supply else { return };
        if self.settings.pump && self.settings.on {
            io.drive(pin, self.pump_volts, 200.0);
        } else {
            io.release(pin);
        }
    }

    fn has_panel_voltage(&self, io: &Io) -> bool {
        let outside = self.panel_supply.and_then(|pin| io.volts(pin));
        self.settings.pump || outside.is_some_and(|volts| (self.panel_volts[0]..=self.panel_volts[1]).contains(&volts))
    }

    /// Row of the memory that lights the row `line` of the glass, counted from COM0, if any does.
    fn memory_row(&self, line: usize) -> Option<usize> {
        let set = &self.settings;
        // the glass connects its rows to pins, and the chip gives its rows to pins (table 10-3)
        let pin = if self.panel_alternates { line / 2 + 32 * (line % 2) } else { line };
        let pin = if set.swapped { pin ^ 32 } else { pin };
        let com = if set.alternate { 2 * (pin % 32) + pin / 32 } else { pin };
        // tables 10-1 and 10-2
        let row = if set.rows_remapped { 64 + set.rows - 1 - com + set.offset } else { com + set.offset } % 64;
        if row >= set.rows {
            return None;
        }
        let row = (row + set.start_line) % 64;
        let [fixed, area] = set.scroll_area;
        let scrolls = (fixed..fixed + area).contains(&row);
        Some(if scrolls { (fixed + (row - fixed + set.scroll.shift) % area) % 64 } else { row })
    }

    fn draw(&mut self, io: &mut Io) {
        let lit = self.settings.on && !self.held_in_reset && self.has_panel_voltage(io);
        if self.settings.on && !lit && !self.held_in_reset && !std::mem::replace(&mut self.dark_reported, true) {
            io.warn(Kind::Power, |name| format!("{name} is switched on but stays dark: nothing supplies its panel voltage"));
        }
        // the light follows the current, which follows the contrast; the eye and the picture format do not (gamma 2.2)
        let brightness = 255.0 * ((f64::from(self.settings.contrast) + 1.0) / 256.0).powf(1.0 / 2.2);
        let color = self.color.map(|share| (share * brightness).round() as u8);
        let mut rgb = std::mem::take(&mut self.screen.rgb);
        for (y, line) in rgb.as_chunks_mut::<{ 3 * COLUMNS }>().0.iter_mut().enumerate() {
            let row = self.memory_row(self.height - 1 - y).filter(|_| lit);
            for (x, pixel) in line.as_chunks_mut::<3>().0.iter_mut().enumerate() {
                let on = row.is_some_and(|row| {
                    let bit = self.memory[row / 8][COLUMNS - 1 - x] >> (row % 8) & 1 != 0;
                    self.settings.all_on || bit != self.settings.inverse
                });
                *pixel = if on { color } else { [0; 3] };
            }
        }
        self.screen.rgb = rgb;
        self.screen.version += 1;
    }

    fn initialize(&mut self, io: &mut Io) {
        self.settings = Settings::default();
        self.command.clear();
        self.control = Control::Expected;
        self.dark_reported = false;
        io.cancel(SCROLL);
        self.show_pump(io);
        self.touch(io);
    }
}

impl Device for Ssd1306 {
    /// In I2C mode D/C# is the lowest address bit.
    const ADDRESS_PINS: &'static [&'static str] = &["DC"];
    const SPI_MODES: &'static [u8] = &[0, 3];
    const CS_SELECTS_SPI: bool = false;
    const ANALOG_PINS: &'static [&'static str] = &["VPANEL", "VBAT", "VCOMH", "IREF", "C1P", "C1N", "C2P", "C2N", "VBREF"];

    fn attach(&mut self, io: &mut Io) {
        self.data_command = io.pin("DC");
        self.reset_pin = io.pin("RES");
        self.panel_supply = io.pin("VPANEL");
        if let Some(pin) = self.panel_supply {
            io.limit_volts(pin, -0.3, 16.0); // table 11-1
        }
    }

    fn reset(&mut self, io: &mut Io) {
        // Table 7-1. Boards that do not show the straps: a wired chip select means SPI.
        let strap = |name: &str| io.pin(name).map(|pin| io.level(pin) == Level::High);
        self.on_spi = match strap("BS1") {
            Some(i2c) => !i2c,
            None => io.pin("CS").is_some_and(|pin| io.is_soldered(pin)) && io.pin("SCK").is_none(),
        };
        self.held_in_reset = self.reset_pin.is_some_and(|pin| io.level(pin) == Level::Low);
        self.frame_due = false;
        self.initialize(io);
    }
    fn power_off(&mut self, _io: &mut Io) {
        self.settings.on = false;
        self.screen.rgb.fill(0);
        self.screen.version += 1;
    }

    fn level(&mut self, io: &mut Io, pin: PinId, level: Level) {
        if Some(pin) == self.reset_pin {
            self.held_in_reset = level == Level::Low;
            if self.held_in_reset {
                self.initialize(io);
            }
        }
    }

    // ---- I2C ----------------------------------------------------------------------------------------------
    fn selects(&mut self, _address: u8, _read: bool) -> Option<bool> {
        (self.on_spi || self.held_in_reset).then_some(false)
    }
    fn begin(&mut self, _io: &mut Io, _read: bool) -> bool {
        self.control = Control::Expected;
        true
    }
    fn write(&mut self, io: &mut Io, value: u8) -> bool {
        match self.control {
            Control::Expected => self.control = Control::Payload { data: value & 0x40 != 0, rest: value & 0x80 == 0 },
            Control::Payload { data, rest } => {
                if data {
                    self.data_byte(io, value);
                } else {
                    self.command_byte(io, value);
                }
                if !rest {
                    self.control = Control::Expected;
                }
            }
        }
        true
    }
    /// Table 9-2: bit 6 is set while the display is off.
    fn read(&mut self, _io: &mut Io) -> u8 {
        u8::from(!self.settings.on) << 6
    }

    // ---- SPI (8.1.3) --------------------------------------------------------------------------------------
    fn exchange(&mut self, io: &mut Io, mosi: u8) -> u8 {
        if self.held_in_reset || !self.on_spi {
            return 0xFF;
        }
        match self.data_command.map(|pin| io.level(pin)) {
            Some(Level::High) => self.data_byte(io, mosi),
            Some(Level::Low) => self.command_byte(io, mosi),
            _ => io.warn(Kind::Level, |name| format!("{name}: its D/C pin floats, so it cannot tell commands from picture data")),
        }
        0xFF
    }

    fn timer(&mut self, io: &mut Io, token: u32) {
        if token == SCROLL {
            self.scroll(io);
        } else {
            self.frame_due = false;
            self.draw(io);
        }
    }

    fn drawing(&self) -> [(&'static str, f64); 2] {
        if !self.settings.on {
            return [("sleep", 1.0), ("", 0.0)];
        }
        // Each lit pixel gets the segment current while its row has its turn, one of 64. The charge pump doubles the voltage of the
        // supply and so takes twice the current of the panel.
        let lit = self.screen.rgb.as_chunks::<3>().0.iter().filter(|pixel| **pixel != [0; 3]).count() as f64;
        let share = f64::from(self.settings.contrast) / 255.0 * if self.settings.pump { 2.0 } else { 0.0 };
        [("on", 1.0), ("segment", lit / 64.0 * share)]
    }
    fn describe(&self) -> Value {
        json!({
            "on": self.settings.on,
            "width": self.screen.width,
            "height": self.screen.height,
            "contrast": self.settings.contrast,
            "inverse": self.settings.inverse,
            "charge_pump": self.settings.pump,
            "scrolling": self.settings.scroll.on,
            "lit_pixels": self.screen.rgb.as_chunks::<3>().0.iter().filter(|pixel| **pixel != [0; 3]).count(),
        })
    }
    fn set(&mut self, _io: &mut Io, key: &str, _value: &Value) -> Result<(), String> {
        unknown(key)
    }
    fn screen(&mut self) -> Option<&Screen> {
        Some(&self.screen)
    }
    /// Of the two modules that everybody sells. The long one, 0.91 inch, has its pins at the left, with SDA above: so it lies on the
    /// Bitaxe, whose photo shows it (upside down, for which its program turns the picture), and in the footprint of the Corne.
    /// The other one, 0.96 inch, has them above, with GND or VCC at the left and SDA at the right.
    fn mount(&self) -> Option<Mount> {
        Some(if self.height == 32 {
            Mount { pins: Edge::Left, from: "SDA", to: "GND" }
        } else {
            Mount { pins: Edge::Top, from: "GND", to: "SDA" }
        })
    }
}

pub const SSD1306: Model = Model {
    name: "SSD1306",
    roles: &[
        "VDD", "GND", "SCL", "SDA", "CS", "DC", "RES", "BS0", "BS1", "BS2", "VPANEL", "VBAT", "VCOMH", "VBREF", "IREF", "C1P",
        "C1N", "C2P", "C2N", "D2", "D3", "D4", "D5", "D6", "D7", "RD", "WR", "NC",
    ],
    needs: &[
        "supply",
        "supply_max",
        "signal_headroom",
        "input_levels",
        "i2c_addresses",
        "spi_max_hz",
        "start_up_us",
        "height",
        "oscillator_hz",
        "panel_volts",
        "pump_volts",
    ],
    ..I2C
};

board::module! { parts: { &SSD1306 => new } }
