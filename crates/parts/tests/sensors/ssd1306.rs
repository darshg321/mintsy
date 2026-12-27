//! `begin`, `display` and the scroll calls of `Adafruit_SSD1306.cpp`.
use crate::chips_support::{Bench, MS, part, resistor};
use crate::support::{chip, i2c, i2c_among};
use board::Level;
use serde_json::json;

const MODULE: [(&str, &str); 1] = [("VDD", "+3V3")];

/// How the bytes get to the display.
enum Link {
    /// Address
    I2c(u8),
    Spi,
}

struct Oled {
    bench: Bench,
    link: Link,
}

impl Oled {
    fn module(height: u32) -> Self {
        let mut oled =
            Self { bench: i2c(if height == 32 { "OLED-128x32" } else { "OLED-128x64" }, &MODULE), link: Link::I2c(0x3C) };
        oled.begin(height);
        oled
    }
    fn commands(&mut self, bytes: &[u8]) {
        match self.link {
            Link::I2c(address) => assert!(self.bench.i2c_write(address, &[&[0x00], bytes].concat())),
            Link::Spi => {
                self.bench.drive("DC", 0.0);
                self.bench.transfer(bytes);
            }
        }
    }
    fn data(&mut self, bytes: &[u8]) {
        match self.link {
            Link::I2c(address) => {
                for chunk in bytes.chunks(31) {
                    assert!(self.bench.i2c_write(address, &[&[0x40], chunk].concat()));
                }
            }
            Link::Spi => {
                self.bench.drive("DC", 3.3);
                self.bench.transfer(bytes);
            }
        }
    }
    /// `begin(SSD1306_SWITCHCAPVCC)`
    fn begin(&mut self, height: u32) {
        self.commands(&[0xAE, 0xD5, 0x80, 0xA8]);
        self.commands(&[height as u8 - 1]); // the value of a command may come in a transfer of its own
        self.commands(&[0xD3, 0x00, 0x40, 0x8D]);
        self.commands(&[0x14]);
        self.commands(&[0x20, 0x00, 0xA1, 0xC8]);
        self.commands(&[0xDA, if height == 32 { 0x02 } else { 0x12 }]);
        self.commands(&[0x81, 0xCF]);
        self.commands(&[0xD9, 0xF1]);
        self.commands(&[0xDB, 0x40, 0xA4, 0xA6, 0x2E, 0xAF]);
    }
    /// `display()`
    fn display(&mut self, picture: &Picture) {
        self.commands(&[0x22, 0x00, 0xFF, 0x21]);
        self.commands(&[0x00]);
        self.commands(&[127]);
        self.data(&picture.bytes);
        self.bench.wait(20 * MS);
    }
    /// What somebody in front of it sees, rows from the top, `#` for light.
    fn seen(&self) -> Vec<String> {
        let state = self.bench.state("U1");
        let screen = self.bench.fabric.screen("U1").expect("a screen");
        assert_eq!([json!(screen.width), json!(screen.height)], [state["width"].clone(), state["height"].clone()]);
        let rows = screen.rgb.chunks(3 * screen.width as usize);
        rows.map(|row| row.chunks(3).map(|pixel| if pixel == [0; 3] { '.' } else { '#' }).collect()).collect()
    }
}

/// The frame buffer of the library, `drawPixel` with the origin at the top left.
struct Picture {
    bytes: Vec<u8>,
    height: usize,
}
impl Picture {
    fn new(height: usize, points: &[(usize, usize)]) -> Self {
        let mut bytes = vec![0; 128 * height / 8];
        for (x, y) in points {
            bytes[x + y / 8 * 128] |= 1 << (y % 8);
        }
        Self { bytes, height }
    }
    fn rows(&self) -> Vec<String> {
        let lit = |x: usize, y: usize| self.bytes[x + y / 8 * 128] >> (y % 8) & 1 != 0;
        (0..self.height).map(|y| (0..128).map(|x| if lit(x, y) { '#' } else { '.' }).collect()).collect()
    }
}
/// Corners, a line and a lone point: nothing about it is symmetric.
const POINTS: [(usize, usize); 9] = [(0, 0), (1, 0), (2, 0), (0, 1), (127, 0), (5, 9), (6, 10), (7, 11), (100, 27)];

#[test]
fn both_module_sizes_show_the_picture_upright() {
    for height in [64, 32] {
        let mut oled = Oled::module(height);
        let picture = Picture::new(height as usize, &POINTS);
        oled.display(&picture);
        assert_eq!(oled.seen(), picture.rows());
        oled.bench.quiet();
    }
}

#[test]
fn seven_pin_module_over_spi() {
    let pins = [("VDD", "+3V3"), ("GND", "GND"), ("SCL", "SCK"), ("SDA", "MOSI"), ("RES", "RES"), ("DC", "DC"), ("CS", "CS")];
    let mut bench = Bench::new(vec![chip("U1", "SSD1306", &pins)]);
    bench.drive("+3V3", 3.3);
    bench.drive("RES", 0.0);
    bench.wait(10 * MS);
    bench.drive("RES", 3.3);
    bench.wait(MS);
    let mut oled = Oled { bench, link: Link::Spi };
    oled.begin(64);
    let picture = Picture::new(64, &POINTS);
    oled.display(&picture);
    assert_eq!(oled.seen(), picture.rows());
    oled.bench.quiet(); // a display without MISO is no wiring mistake
    oled.bench.drive("RES", 0.0);
    oled.bench.wait(20 * MS);
    assert!(oled.seen().iter().all(|row| !row.contains('#')), "reset switches it off");
}

/// 10.1.3: page, horizontal and vertical addressing, with a window.
#[test]
fn addressing_modes() {
    let mut oled = Oled::module(64);
    oled.display(&Picture::new(64, &[]));
    // the example of figure 10-2: page 2, column 3
    oled.commands(&[0x20, 0x02, 0xB2, 0x03, 0x10]);
    oled.data(&[0x01]);
    oled.commands(&[0xB2, 0x0F, 0x17]);
    oled.data(&[0x02, 0x04]); // column 127, then back to 0 of the same page
    oled.bench.wait(20 * MS);
    assert_eq!(oled.seen(), Picture::new(64, &[(3, 16), (127, 17), (0, 18)]).rows());

    oled.commands(&[0x20, 0x00]);
    oled.display(&Picture::new(64, &[]));
    oled.commands(&[0x20, 0x01, 0x21, 10, 11, 0x22, 1, 2]);
    oled.data(&[0x01, 0x02, 0x04, 0x08, 0x10]); // down, right, down, and round again over the first
    oled.bench.wait(20 * MS);
    assert_eq!(oled.seen(), Picture::new(64, &[(10, 12), (10, 17), (11, 10), (11, 19)]).rows());

    oled.commands(&[0x20, 0x00]);
    oled.display(&Picture::new(64, &[]));
    oled.commands(&[0x21, 10, 11, 0x22, 1, 2]);
    oled.data(&[0x01, 0x02, 0x04, 0x08, 0x10]);
    oled.bench.wait(20 * MS);
    assert_eq!(oled.seen(), Picture::new(64, &[(10, 12), (11, 9), (10, 18), (11, 19)]).rows());
}

#[test]
fn inverse_contrast_all_on_flip_and_start_line() {
    let mut oled = Oled::module(64);
    let picture = Picture::new(64, &POINTS);
    oled.display(&picture);
    let count = |oled: &Oled| oled.bench.state("U1")["lit_pixels"].as_u64().unwrap();
    oled.commands(&[0xA7]);
    oled.bench.wait(20 * MS);
    assert_eq!(count(&oled), 128 * 64 - 9);
    oled.commands(&[0xA6, 0xA5]);
    oled.bench.wait(20 * MS);
    assert_eq!(count(&oled), 128 * 64);
    oled.commands(&[0xA4, 0x40 | 9]); // row 9 comes to the top
    oled.bench.wait(20 * MS);
    let mut rows = picture.rows();
    rows.rotate_left(9);
    assert_eq!(oled.seen(), rows);
    // both ways round: turned by 180 degrees. The columns only follow when the picture is written again
    oled.commands(&[0x40, 0xC0, 0xA0]);
    oled.display(&picture);
    let turned: Vec<String> = picture.rows().iter().rev().map(|row| row.chars().rev().collect()).collect();
    assert_eq!(oled.seen(), turned);
    let bright = |oled: &Oled| *oled.bench.fabric.screen("U1").unwrap().rgb.iter().max().unwrap();
    let before = bright(&oled);
    oled.commands(&[0x81, 0x01]);
    oled.bench.wait(20 * MS);
    assert!(bright(&oled) < before && bright(&oled) > 0);
}

/// 10.1.18: settings for the wrong glass give the pictures that people ask about in forums.
#[test]
fn wrong_com_pins_mix_up_the_rows() {
    let mut oled = Oled::module(64);
    let picture = Picture::new(64, &(0..64).map(|x| (x, 2)).collect::<Vec<_>>());
    oled.commands(&[0xDA, 0x02]);
    oled.display(&picture);
    assert_ne!(oled.seen(), picture.rows());
    assert_eq!(oled.bench.state("U1")["lit_pixels"], json!(64));
    // a 128 x 32 panel with the setting of the big one shows every other row only
    let mut oled = Oled::module(32);
    oled.commands(&[0xDA, 0x12]);
    oled.display(&Picture { bytes: vec![0xFF; 512], height: 32 });
    assert_eq!(oled.bench.state("U1")["lit_pixels"], json!(128 * 16));
}

/// `startscrollright(0, 0)` and `startscrolldiagright(0, 7)`
#[test]
fn scrolling() {
    let mut oled = Oled::module(64);
    oled.display(&Picture::new(64, &[(20, 3), (20, 12)]));
    oled.commands(&[0x26, 0x00, 0x00, 0x00, 0x00, 0x00, 0xFF, 0x2F]);
    oled.bench.wait(1000 * MS);
    let rows = oled.seen();
    let moved = rows[3].find('#').unwrap();
    // one column every 5 frames; a frame is 1 x (1 + 15 + 50) x 64 clocks of 370 kHz
    assert_eq!(moved, 20 + (1000.0 / (5.0 * 66.0 * 64.0 / 370.0)) as usize);
    assert_eq!(rows[12].find('#'), Some(20), "page 1 stays");
    oled.commands(&[0x2E]);
    oled.display(&Picture::new(64, &[(20, 30)]));
    oled.commands(&[0xA3, 0x00, 64, 0x2A, 0x00, 0x00, 0x00, 0x07, 0x01, 0x2F]);
    oled.bench.wait(300 * MS);
    let rows = oled.seen();
    let y = rows.iter().position(|row| row.contains('#')).unwrap();
    let x = rows[y].find('#').unwrap();
    assert!(y < 30 && x < 20 && 30 - y == 20 - x, "up and to the left: {x} {y}");
    oled.data(&[0]);
    assert!(oled.bench.found("display-written-while-scrolling"));
}

#[test]
fn mistakes() {
    // without the charge pump it stays dark
    let mut oled = Oled { bench: i2c("OLED-128x64", &MODULE), link: Link::I2c(0x3C) };
    oled.commands(&[0xAF]);
    oled.bench.wait(20 * MS);
    assert!(oled.bench.found("display-no-panel-voltage"));
    assert_eq!(oled.bench.state("U1")["lit_pixels"], json!(0));
    // a display that was never cleared shows noise
    oled.commands(&[0xAE, 0x8D, 0x14, 0xAF]);
    oled.bench.wait(20 * MS);
    let lit = oled.bench.state("U1")["lit_pixels"].as_u64().unwrap();
    assert!((3000..5200).contains(&lit), "{lit}");
    assert_eq!(oled.bench.i2c_receive(0x3C, 1).unwrap(), [0], "on");
}

/// Modules bring their pull-ups, and a regulator that keeps the bus at 3.3 V when they run from 5 V.
#[test]
fn module_pulls_the_bus_up() {
    for supply in [3.3, 5.0] {
        let pins = [("VDD", "VIN"), ("GND", "GND"), ("SCL", "SCK"), ("SDA", "MOSI")];
        let mut bench = Bench::new(vec![chip("U1", "OLED-128x64", &pins)]);
        bench.drive("VIN", supply);
        bench.wait(10 * MS);
        for net in ["SCK", "MOSI"] {
            crate::support::near(bench.fabric.volts(bench.pin(net)).unwrap(), 3.3, 0.01);
        }
        assert!(bench.i2c_write(0x3C, &[0x00, 0xAF]));
    }
}

/// The bare controller: straps for I2C, its own address pin, and VCC from outside or from the pump.
#[test]
fn bare_chip() {
    let pins = [("VDD", "+3V3"), ("BS0", "GND"), ("BS1", "+3V3"), ("BS2", "GND"), ("CS", "GND"), ("DC", "+3V3"), ("RES", "RES")];
    let mut all = pins.to_vec();
    all.push(("VPANEL", "VCC"));
    let supply = |volts: f64| part("X1", "Battery", "", json!({ "volts": volts, "ohms": 10 }), &[("POS", "VX"), ("NEG", "GND")]);
    for lit in [false, true] {
        let others = if lit { vec![supply(12.0), resistor("R9", 1.0, "VX", "VCC")] } else { vec![] };
        let mut bench = i2c_among("SSD1306", &all, others);
        bench.drive("RES", 3.3);
        bench.drive("+3V3", 3.3);
        bench.wait(MS);
        let mut oled = Oled { bench, link: Link::I2c(0x3D) };
        oled.commands(&[0xA5, 0xAF]);
        oled.bench.wait(20 * MS);
        assert_eq!(oled.bench.state("U1")["lit_pixels"], json!(if lit { 8192 } else { 0 }));
        assert_eq!(oled.bench.level("RES"), Level::High);
    }
}
