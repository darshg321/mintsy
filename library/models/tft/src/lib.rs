//! Colour displays whose controller takes the commands of MIPI's display command set over SPI with a data/command line: ST7789, ILI9341,
//! ST7735 and their relatives. They differ in the size of their picture memory, in how the glass is connected and in the commands from
//! B0h on, which tune voltages and change nothing that can be seen here. Section numbers refer to Sitronix' ST7789VW, version 1.0.
//!
//! The picture is drawn once per frame, and only if something changed.
use board::{Branch, Figures, Kind, Level, Model, Ns, Part, PartSpec, PinId, Screen};
use kit::bus::shell::{self, Device, Io, MS};
use kit::bus::unknown;
use serde_json::{Value, json};

const FRAME: u32 = 0;

/// Bits of MADCTL (9.1.28).
const ROWS_BACKWARD: u8 = 0x80;
const COLUMNS_BACKWARD: u8 = 0x40;
const EXCHANGED: u8 = 0x20;
const BLUE_FIRST: u8 = 0x08;

/// How the bytes of the picture memory come (9.1.32).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pixels {
    Bits12,
    Bits16,
    Bits18,
}

/// Everything that a reset brings back. The picture memory keeps what it holds (table in 9.1.2).
#[derive(Debug, Clone)]
struct Settings {
    awake: bool,
    on: bool,
    inverse: bool,
    eight_colours: bool,
    access: u8,
    pixels: Pixels,
    /// First and last address of the window, and where the next pixel goes. `[column, row]` as the program counts.
    first: [usize; 2],
    last: [usize; 2],
    at: [usize; 2],
    /// 9.1.25: rows above the area that scrolls, and in it; 9.1.29: the row of the memory that is shown first there.
    scroll_area: [usize; 2],
    scroll_start: usize,
}

struct Tft {
    /// Columns and rows of the picture memory, of the glass, and where in the memory the glass begins.
    memory: [usize; 2],
    glass: [usize; 2],
    offset: [usize; 2],
    /// The glass is dark without a voltage at its cells, so it needs the inversion for the right colours, as all IPS panels do.
    normally_dark: bool,
    /// The colour filters come blue first.
    blue_first: bool,
    frame: Ns,
    /// What RDDID answers (9.1.3).
    identity: [u8; 3],
    light_ohms: f64,
    light_volts: f64,
    light_amps: f64,

    data_command: Option<PinId>,
    reset_pin: Option<PinId>,
    /// Backlight of a bare display: its LEDs. A module has a switched light, or one that is always on.
    light: Option<(PinId, PinId, Branch)>,
    light_switch: Option<PinId>,
    light_is_on: bool,

    pixels: Vec<[u8; 3]>,
    settings: Settings,
    command: u8,
    /// Arguments of the command, or the bytes of an unfinished pixel.
    bytes: [u8; 6],
    count: usize,
    /// What a read gets, first byte first.
    answer: [u8; 5],
    answered: usize,
    held_in_reset: bool,
    frame_due: bool,
    pictures: u64,
    screen: Screen,
}

fn pair(figures: Figures, key: &str) -> [usize; 2] {
    figures.range(key).map(|number| number.clamp(0.0, 4096.0) as usize)
}

pub fn new(spec: &PartSpec) -> Option<Box<dyn Part>> {
    let figures = Figures::new(&spec.params);
    let memory = pair(figures, "memory").map(|side| side.max(1));
    let offset = pair(figures, "offset");
    let glass = if figures.value("glass").is_some() { pair(figures, "glass") } else { memory };
    let glass = [0, 1].map(|axis| glass[axis].clamp(1, memory[axis].saturating_sub(offset[axis]).max(1)));
    // The memory comes up with random contents, which is what a display shows that is switched on before it is written.
    let mut state = spec.reference.bytes().fold(0x9E37_79B9_u32, |state, byte| state.rotate_left(5) ^ u32::from(byte)) | 1;
    let mut random = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state.to_le_bytes()
    };
    let pixels = (0..memory[0] * memory[1]).map(|_| random()).map(|[red, green, blue, _]| [red, green, blue]).collect();
    let device = Tft {
        memory,
        glass,
        offset,
        normally_dark: figures.number("normally_dark") == 1.0,
        blue_first: figures.number("blue_first") == 1.0,
        frame: (1e9 / figures.number("frame_hz").max(1.0)) as Ns,
        identity: <[f64; 3]>::try_from(figures.list("identity")).unwrap_or_default().map(|byte| byte as u8),
        light_ohms: figures.number("light_ohms").max(0.1),
        light_volts: figures.number("light_volts"),
        light_amps: figures.number("light_amps").max(1e-4),
        data_command: None,
        reset_pin: None,
        light: None,
        light_switch: None,
        light_is_on: false,
        pixels,
        settings: Settings::new(memory),
        command: 0,
        bytes: [0; 6],
        count: 0,
        answer: [0; 5],
        answered: 0,
        held_in_reset: false,
        frame_due: false,
        pictures: 0,
        screen: Screen { width: glass[0] as u32, height: glass[1] as u32, rgb: vec![0; glass[0] * glass[1] * 3], version: 0 },
    };
    shell::part(spec, &TFT, device)
}

impl Settings {
    fn new(memory: [usize; 2]) -> Self {
        Self {
            awake: false,
            on: false,
            inverse: false,
            eight_colours: false,
            access: 0,
            pixels: Pixels::Bits18,
            first: [0, 0],
            last: memory.map(|side| side - 1),
            at: [0, 0],
            scroll_area: [0, memory[1]],
            scroll_start: 0,
        }
    }
    /// The next address in the window: along the row, then down (8.9).
    fn step(&mut self) {
        self.at[0] += 1;
        if self.at[0] > self.last[0] {
            self.at[0] = self.first[0];
            self.at[1] += 1;
            if self.at[1] > self.last[1] {
                self.at[1] = self.first[1];
            }
        }
    }
}

/// Five or six bits as eight.
fn wide(value: u8, bits: u32) -> u8 {
    value << (8 - bits) | value >> (2 * bits - 8)
}

impl Tft {
    fn touch(&mut self, io: &mut Io) {
        if !std::mem::replace(&mut self.frame_due, true) {
            io.after(self.frame, FRAME);
        }
    }

    /// Where a pixel lands in the memory (8.12, figure "Memory to display address mapping"). Outside of it nothing is written.
    fn cell(&self, [mut column, mut row]: [usize; 2]) -> Option<usize> {
        let access = self.settings.access;
        if access & EXCHANGED != 0 {
            (column, row) = (row, column);
        }
        let [columns, rows] = self.memory;
        if column >= columns || row >= rows {
            return None;
        }
        let column = if access & COLUMNS_BACKWARD != 0 { columns - 1 - column } else { column };
        let row = if access & ROWS_BACKWARD != 0 { rows - 1 - row } else { row };
        Some(row * columns + column)
    }
    fn put(&mut self, pixel: [u8; 3]) {
        if let Some(cell) = self.cell(self.settings.at) {
            self.pixels[cell] = pixel;
        }
        self.settings.step();
    }

    /// 8.8: the colour formats on this bus.
    fn pixel_byte(&mut self, value: u8) {
        self.bytes[self.count] = value;
        self.count += 1;
        let [first, second, third, ..] = self.bytes;
        match (self.settings.pixels, self.count) {
            (Pixels::Bits16, 2) => {
                self.put([wide(first >> 3, 5), wide((first & 7) << 3 | second >> 5, 6), wide(second & 0x1F, 5)]);
            }
            (Pixels::Bits18, 3) => self.put([first, second, third].map(|colour| wide(colour >> 2, 6))),
            (Pixels::Bits12, 3) => {
                self.put([first >> 4, first & 15, second >> 4].map(|colour| colour * 17));
                self.put([second & 15, third >> 4, third & 15].map(|colour| colour * 17));
            }
            _ => return,
        }
        self.count = 0;
    }

    fn command_byte(&mut self, io: &mut Io, value: u8) {
        (self.command, self.count, self.answered) = (value, 0, 0);
        let set = &mut self.settings;
        match value {
            0x01 => {
                self.initialize(io);
                io.restart(5 * MS); // 9.1.2
            }
            0x10 => set.awake = false,
            0x11 => set.awake = true,
            0x20 => set.inverse = false,
            0x21 => set.inverse = true,
            0x28 => set.on = false,
            0x29 => set.on = true,
            0x2C => set.at = set.first,
            0x38 => set.eight_colours = false,
            0x39 => set.eight_colours = true,
            _ => {}
        }
        // Reads of more than one byte begin with one clock without data, so all of it comes one bit late (8.4.3).
        let late = |bytes: [u8; 3]| {
            let all = u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]) << 7;
            let [a, b, c, d] = all.to_be_bytes();
            [a, b, c, d, 0]
        };
        let set = &self.settings;
        let power = 0x08 | u8::from(set.awake) << 4 | u8::from(set.on) << 2 | u8::from(set.awake && set.on) << 7;
        self.answer = match value {
            0x04 => late(self.identity),
            0x0A => [power, 0, 0, 0, 0],
            0x0B => [set.access, 0, 0, 0, 0],
            0x0C => [set.pixels.code(), 0, 0, 0, 0],
            0x0D => [u8::from(set.inverse) << 5, 0, 0, 0, 0],
            0xDA => [self.identity[0], 0, 0, 0, 0],
            0xDB => [self.identity[1], 0, 0, 0, 0],
            0xDC => [self.identity[2], 0, 0, 0, 0],
            _ => [0; 5],
        };
        self.touch(io);
    }

    /// Arguments. A command that gets fewer than it wants keeps what it had, which is what 8.3 says about a break.
    fn data_byte(&mut self, io: &mut Io, value: u8) {
        if matches!(self.command, 0x2C | 0x3C) {
            self.pixel_byte(value);
            self.touch(io);
            return;
        }
        let Some(place) = self.bytes.get_mut(self.count) else { return };
        *place = value;
        self.count += 1;
        let set = &mut self.settings;
        let word = |at: usize| usize::from(u16::from_be_bytes([self.bytes[at], self.bytes[at + 1]]));
        match (self.command, self.count) {
            (0x2A | 0x2B, 4) => {
                let axis = usize::from(self.command == 0x2B);
                let (first, last) = (word(0), word(2));
                if first > last {
                    let what = ["columns", "rows"][axis];
                    io.warn(Kind::Signal, |name| {
                        format!("{name}: the window for its picture ends before it begins ({what}), which the datasheet forbids")
                    });
                    return;
                }
                (set.first[axis], set.last[axis], set.at[axis]) = (first, last, first);
            }
            (0x33, 6) => set.scroll_area = [word(0).min(self.memory[1]), word(2)],
            (0x37, 2) => set.scroll_start = word(0),
            (0x36, 1) => set.access = value,
            (0x3A, 1) => {
                set.pixels = match value & 7 {
                    3 => Pixels::Bits12,
                    5 => Pixels::Bits16,
                    _ => Pixels::Bits18,
                }
            }
            _ => return,
        }
        self.touch(io);
    }

    // ---- the glass ----------------------------------------------------------------------------------------
    /// Row of the memory in a row of the glass, both counted in the memory (8.13).
    fn shown_row(&self, row: usize) -> usize {
        let [fixed, area] = self.settings.scroll_area;
        let end = (fixed + area).min(self.memory[1]);
        if (fixed..end).contains(&row) && self.settings.scroll_start >= fixed {
            fixed + (row - fixed + self.settings.scroll_start - fixed) % (end - fixed)
        } else {
            row
        }
    }

    /// How bright the light behind the glass is, from 0 to 1.
    fn light(&self, io: &Io) -> f64 {
        if let Some((_, _, branch)) = self.light {
            return if self.light_is_on { (io.branch_amps(branch) / self.light_amps).clamp(0.0, 1.0) } else { 0.0 };
        }
        // a module pulls its switch up, so an open one is on
        f64::from(u8::from(self.light_switch.is_none_or(|pin| io.level(pin) != Level::Low)))
    }

    /// The LEDs behind the glass conduct from their forward voltage on.
    fn settle_light(&mut self, io: &mut Io) {
        let Some((anode, cathode, branch)) = self.light else { return };
        let volts = |pin| io.volts(pin).unwrap_or(0.0);
        // with its other end open it carries nothing and stays closed, or the two ends would chase each other for ever
        let on = if self.light_is_on {
            io.branch_amps(branch) > -1e-9
        } else {
            volts(anode) - volts(cathode) > self.light_volts + 1e-6
        };
        if on != self.light_is_on {
            self.light_is_on = on;
            if on {
                io.close_branch(branch, self.light_ohms, self.light_volts);
            } else {
                io.open_branch(branch);
            }
        }
    }

    /// Which pixel of the glass is at a place of the picture. The picture stands as the program thinks it does: with rows and columns
    /// exchanged somebody has turned the display to look at it. Only turns count: what is a mirror image on the glass stays one.
    fn turned(&self) -> (bool, bool, bool) {
        let access = self.settings.access;
        let [exchanged, columns, rows] = [EXCHANGED, COLUMNS_BACKWARD, ROWS_BACKWARD].map(|bit| access & bit != 0);
        if exchanged ^ columns ^ rows { (false, false, false) } else { (exchanged, columns, rows) }
    }

    fn draw(&mut self, io: &mut Io) {
        let settings = &self.settings;
        let light = self.light(io);
        let shows = settings.awake && settings.on && !self.held_in_reset && light > 0.0;
        // the light follows the current; the eye and the picture format do not (gamma 2.2)
        let brightness = (light.powf(1.0 / 2.2) * 256.0) as u32;
        let flips = settings.inverse != self.normally_dark;
        // what a colour in the memory looks like
        let shade: [u8; 256] = std::array::from_fn(|colour| {
            let colour = match settings.eight_colours {
                true if colour & 0x80 != 0 => 0xFF, // 9.1.31
                true => 0,
                false => colour as u8,
            };
            let colour = if flips { !colour } else { colour };
            if shows { ((u32::from(colour) * brightness) >> 8) as u8 } else { 0 }
        });
        let swaps = (settings.access & BLUE_FIRST != 0) != self.blue_first;
        let (exchanged, columns_back, rows_back) = self.turned();
        let [wide, high] = if exchanged { [self.glass[1], self.glass[0]] } else { self.glass };
        let mut rgb = std::mem::take(&mut self.screen.rgb);
        for y in 0..high {
            for x in 0..wide {
                let (column, row) = if exchanged { (y, x) } else { (x, y) };
                let column = if columns_back { self.glass[0] - 1 - column } else { column };
                let row = if rows_back { self.glass[1] - 1 - row } else { row };
                let row = self.shown_row(row + self.offset[1]);
                let [first, second, third] = self.pixels[row * self.memory[0] + column + self.offset[0]];
                let [red, blue] = if swaps { [third, first] } else { [first, third] };
                let pixel = [red, second, blue].map(|colour| shade[usize::from(colour)]);
                rgb[(y * wide + x) * 3..][..3].copy_from_slice(&pixel);
            }
        }
        (self.screen.width, self.screen.height) = (wide as u32, high as u32);
        self.screen.rgb = rgb;
        self.screen.version += 1;
        self.pictures += 1;
    }

    fn initialize(&mut self, io: &mut Io) {
        self.settings = Settings::new(self.memory);
        (self.command, self.count, self.answered) = (0, 0, 0);
        self.touch(io);
    }
}

impl Pixels {
    fn code(self) -> u8 {
        match self {
            Self::Bits12 => 0x33,
            Self::Bits16 => 0x55,
            Self::Bits18 => 0x66,
        }
    }
}

impl Device for Tft {
    const SPI_MODES: &'static [u8] = &[0, 3];
    const ANALOG_PINS: &'static [&'static str] = &["LEDA", "LEDK", "BL"];

    fn attach(&mut self, io: &mut Io) {
        self.data_command = io.pin("DC");
        self.reset_pin = io.pin("RES");
        self.light_switch = io.pin("BL").filter(|pin| io.is_soldered(*pin));
        if let (Some(anode), Some(cathode)) = (io.pin("LEDA"), io.pin("LEDK")) {
            self.light = Some((anode, cathode, io.branch(anode, cathode)));
            io.watch_volts(anode);
            io.watch_volts(cathode);
        }
    }
    fn reset(&mut self, io: &mut Io) {
        self.held_in_reset = self.reset_pin.is_some_and(|pin| io.level(pin) == Level::Low);
        self.frame_due = false;
        self.settle_light(io);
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
        } else if Some(pin) == self.light_switch {
            self.touch(io);
        }
    }
    fn volts(&mut self, io: &mut Io, _pin: PinId) {
        self.settle_light(io);
        self.touch(io);
    }

    fn exchange(&mut self, io: &mut Io, mosi: u8) -> u8 {
        if self.held_in_reset {
            return 0xFF;
        }
        let out = self.next_out();
        match self.data_command.map(|pin| io.level(pin)) {
            Some(Level::High) => {
                self.answered += 1;
                self.data_byte(io, mosi);
            }
            Some(Level::Low) => self.command_byte(io, mosi),
            _ => io.warn(Kind::Level, |name| format!("{name}: its D/C pin floats, so it cannot tell commands from picture data")),
        }
        out
    }
    fn next_out(&self) -> u8 {
        self.answer.get(self.answered).copied().unwrap_or(0)
    }

    fn timer(&mut self, io: &mut Io, _token: u32) {
        self.frame_due = false;
        self.draw(io);
    }
    fn drawing(&self) -> [(&'static str, f64); 2] {
        [(if self.settings.awake { "awake" } else { "sleep" }, 1.0), ("", 0.0)]
    }
    fn describe(&self) -> Value {
        json!({
            "on": self.settings.on && self.settings.awake,
            "width": self.screen.width,
            "height": self.screen.height,
            "inverse": self.settings.inverse,
            "backlight": self.light.is_none() || self.light_is_on,
            "pictures": self.pictures,
        })
    }
    fn set(&mut self, _io: &mut Io, key: &str, _value: &Value) -> Result<(), String> {
        unknown(key)
    }
    fn screen(&mut self) -> Option<&Screen> {
        Some(&self.screen)
    }
}

pub const TFT: Model = Model {
    name: "Tft",
    roles: &["VDD", "GND", "SCK", "SDI", "SDO", "CS", "DC", "RES", "BL", "LEDA", "LEDK", "NC"],
    required: &["VDD", "GND", "SCK", "SDI", "DC"],
    supplies: &[("VDD", "GND")],
    needs: &[
        "supply",
        "supply_max",
        "signal_headroom",
        "input_levels",
        "spi_max_hz",
        "start_up_us",
        "memory",
        "frame_hz",
        "identity",
    ],
    ..Model::CHIP
};

board::module! { parts: { &TFT => new } }
