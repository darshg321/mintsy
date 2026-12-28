//! The drivers of Adafruit (ST7789, rotations included) and of the Bus Pirate, as byte sequences.
#![allow(clippy::unwrap_used)]
use board::Level;
use serde_json::json;
use testbench::{Bench, MS, chip, register, resistor};

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255; 3];
const BLACK: [u8; 3] = [0; 3];

struct Display(Bench);

impl Display {
    /// A bare display with its 12 contacts; its light hangs on a 5 V supply through a resistor.
    fn new() -> Self {
        register(&tft::MODULE);
        let pins = [
            ("GND", "GND"),
            ("LEDK", "LIGHT"),
            ("LEDA", "+5V"),
            ("VDD", "+3V3"),
            ("DC", "DC"),
            ("CS", "CS"),
            ("SCK", "SCK"),
            ("SDI", "MOSI"),
            ("RES", "RES"),
        ];
        let mut bench = Bench::new(vec![chip("U1", "TFT_20_QT200H1201", &pins), resistor("R1", 27.0, "LIGHT", "SWITCH")]);
        bench.drive("SWITCH", 0.0);
        bench.drive("+5V", 5.0);
        bench.drive("+3V3", 3.3);
        bench.drive("RES", 0.0);
        bench.wait(MS);
        bench.drive("RES", 3.3);
        bench.wait(120 * MS);
        Self(bench)
    }
    fn command(&mut self, command: u8, arguments: &[u8]) {
        self.0.drive("DC", 0.0);
        self.0.transfer(&[command]);
        self.0.drive("DC", 3.3);
        self.0.transfer(arguments);
    }
    /// As `generic_st7789` of the library, up to the rotation.
    fn begin(&mut self) {
        self.command(0x01, &[]);
        self.0.wait(150 * MS);
        self.command(0x11, &[]);
        self.0.wait(10 * MS);
        self.command(0x3A, &[0x55]);
        self.command(0x36, &[0x08]);
        self.command(0x21, &[]);
        self.command(0x13, &[]);
        self.command(0x29, &[]);
        self.command(0x36, &[0x00]);
    }
    fn window(&mut self, [x, y]: [u16; 2], [wide, high]: [u16; 2]) {
        for (command, first, size) in [(0x2A, x, wide), (0x2B, y, high)] {
            self.command(command, &[first.to_be_bytes(), (first + size - 1).to_be_bytes()].concat());
        }
    }
    fn fill(&mut self, at: [u16; 2], size: [u16; 2], colour: [u8; 2]) {
        self.window(at, size);
        self.command(0x2C, &colour.repeat(usize::from(size[0]) * usize::from(size[1])));
    }
    fn size(&mut self) -> [u32; 2] {
        self.0.wait(20 * MS);
        let screen = self.0.fabric.screen("U1").unwrap();
        [screen.width, screen.height]
    }
    fn pixel(&mut self, x: usize, y: usize) -> [u8; 3] {
        self.0.wait(20 * MS);
        let screen = self.0.fabric.screen("U1").unwrap();
        screen.rgb[(y * screen.width as usize + x) * 3..][..3].try_into().unwrap()
    }
}

#[test]
fn colours_in_a_window() {
    let mut display = Display::new();
    display.begin();
    display.fill([0, 0], [240, 320], [0, 0]);
    display.window([10, 20], [2, 2]);
    // red, green, then on the next row blue and white: five bits, six bits, five bits
    display.command(0x2C, &[0xF8, 0x00, 0x07, 0xE0, 0x00, 0x1F, 0xFF, 0xFF]);
    assert_eq!(display.size(), [240, 320]);
    let seen = [(10, 20), (11, 20), (10, 21), (11, 21), (12, 20), (10, 22)].map(|(x, y)| display.pixel(x, y));
    assert_eq!(seen, [RED, GREEN, BLUE, WHITE, BLACK, BLACK]);
    // the pointer goes back to the start of the window behind its end, and a new write starts there too
    display.command(0x2C, &[0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x1F]);
    assert_eq!([display.pixel(10, 20), display.pixel(11, 20)], [BLUE, WHITE]);
    // 3Ah: 18 bits come in three bytes, 12 bits as two pixels in three
    display.command(0x3A, &[0x66]);
    display.command(0x2C, &[0xFC, 0, 0, 0, 0xFC, 0]);
    assert_eq!([display.pixel(10, 20), display.pixel(11, 20)], [RED, GREEN]);
    display.command(0x3A, &[0x33]);
    display.command(0x2C, &[0x0F, 0x0F, 0x00]);
    assert_eq!([display.pixel(10, 20), display.pixel(11, 20)], [GREEN, RED]);
    // an IPS panel without its inversion shows the opposite of everything; blue first swaps red and blue
    display.command(0x36, &[0x08]);
    assert_eq!([display.pixel(10, 20), display.pixel(11, 20)], [GREEN, BLUE]);
    display.command(0x20, &[]);
    assert_eq!(display.pixel(10, 20), [255, 0, 255]);
    display.0.quiet();
}

/// `setRotation` of the library writes these values. Each is a turn by another quarter, and whoever looks at the display turns it too:
/// the first pixel is always at the top left, and the second beside it.
#[test]
fn rotations_of_the_library() {
    for (access, size) in [(0xC0, [240, 320]), (0xA0, [320, 240]), (0x00, [240, 320]), (0x60, [320, 240])] {
        let mut display = Display::new();
        display.begin();
        display.command(0x36, &[access]);
        display.fill([0, 0], size, [0, 0]);
        display.fill([0, 0], [30, 1], [0xF8, 0]);
        display.fill([0, 1], [1, 20], [0, 0x1F]);
        assert_eq!(display.size(), size.map(u32::from), "{access:#x}");
        let corner = [(0, 0), (29, 0), (30, 0), (0, 1), (0, 20), (0, 21), (1, 1)].map(|(x, y)| display.pixel(x, y));
        assert_eq!(corner, [RED, RED, BLACK, BLUE, BLUE, BLACK, BLACK], "{access:#x}");
    }
}

/// With rows and columns exchanged and nothing else, the memory is written down the columns. The glass stays as it is.
#[test]
fn exchanged_axes_alone_are_no_turn() {
    let mut display = Display::new();
    display.begin();
    display.command(0x36, &[0x20]);
    display.fill([0, 0], [320, 240], [0, 0]);
    display.fill([100, 3], [2, 1], [0xF8, 0]);
    assert_eq!(display.size(), [240, 320]);
    assert_eq!([(3, 100), (3, 101), (4, 100), (100, 3)].map(|(x, y)| display.pixel(x, y)), [RED, RED, BLACK, BLACK]);
}

#[test]
fn it_shows_nothing_asleep_off_or_without_its_light() {
    let mut display = Display::new();
    display.begin();
    display.fill([0, 0], [240, 320], [0xFF, 0xFF]);
    assert_eq!(display.pixel(5, 5), WHITE);
    let amps = display.0.fabric.volts(display.0.pin("LIGHT")).unwrap() / 27.0;
    assert!((0.04..0.09).contains(&amps), "{amps}");
    for (off, on) in [(0x28, 0x29), (0x10, 0x11)] {
        display.command(off, &[]);
        assert_eq!(display.pixel(5, 5), BLACK);
        display.command(on, &[]);
        assert_eq!(display.pixel(5, 5), WHITE);
    }
    display.0.drive("SWITCH", 5.0);
    assert_eq!(display.pixel(5, 5), BLACK);
    assert_eq!(display.0.state("U1")["backlight"], json!(false));
    display.0.drive("SWITCH", 0.0);
    assert_eq!(display.pixel(5, 5), WHITE);
    // switched off by a transistor that lets go
    display.0.release("SWITCH");
    assert_eq!(display.pixel(5, 5), BLACK);
    display.0.quiet();
    display.0.drive("SWITCH", 0.0);
    assert_eq!(display.pixel(5, 5), WHITE);
    // the reset line puts it to sleep and leaves the memory alone
    display.0.drive("RES", 0.0);
    assert_eq!(display.pixel(5, 5), BLACK);
    display.0.drive("RES", 3.3);
    display.0.wait(120 * MS);
    display.begin();
    assert_eq!(display.pixel(5, 5), WHITE);
}

/// 33h and 37h: the rows between the fixed ones move up, and come in again below.
#[test]
fn scrolling() {
    let mut display = Display::new();
    display.begin();
    display.fill([0, 0], [240, 320], [0, 0]);
    display.fill([0, 5], [240, 1], [0xF8, 0]);
    display.fill([0, 20], [240, 1], [0, 0x1F]);
    display.command(0x33, &[0, 10, 1, 0x2C, 0, 10]); // 10 fixed, 300 move, 10 fixed
    display.command(0x37, &[0, 15]);
    assert_eq!([5, 15, 20].map(|y| display.pixel(0, y)), [RED, BLUE, BLACK]);
    display.command(0x37, &[0, 21]);
    assert_eq!([5, 10, 309].map(|y| display.pixel(0, y)), [RED, BLACK, BLUE]);
}

/// 9.1.3: the identity is 85h 85h 52h, one clock late.
#[test]
fn it_says_who_it_is() {
    register(&tft::MODULE);
    let pins = [("GND", "GND"), ("VDD", "+3V3"), ("DC", "DC"), ("CS", "CS"), ("SCK", "SCK"), ("SDI", "MOSI"), ("SDO", "MISO")];
    let mut bench = Bench::new(vec![chip("U1", "ST7789", &pins)]);
    bench.drive("+3V3", 3.3);
    bench.wait(130 * MS);
    let mut display = Display(bench);
    display.0.drive("CS", 0.0);
    display.0.drive("DC", 0.0);
    display.0.byte(0x04);
    display.0.drive("DC", 3.3);
    let bytes = [0; 4].map(|zero| display.0.byte(zero));
    assert_eq!((u32::from_be_bytes(bytes) >> 7) & 0xFF_FFFF, 0x85_8552);
    display.0.drive("CS", 3.3);
    assert_ne!(display.0.level("CS"), Level::Low);
}
