//! The font a fresh AT7456E carries: an original 12 x 18 set in Betaflight's character layout, so text shows
//! up before anyone uploads a font. (The real chip ships with letters at other codes, data sheet figure 12.)
//!
//! Pixels are stored as in figure 11: two bits each, left to right, top to bottom; 00 black, 10 white,
//! 01 transparent. White shapes get a one pixel black outline.

pub const GLYPH_BYTES: usize = 54;
/// Length of one character in base64.
pub const BASE64_BYTES: usize = 72;
const WIDTH: i32 = 12;
const HEIGHT: i32 = 18;

/// 5 x 7 letters for the ASCII range, drawn at double size.
#[rustfmt::skip]
const LETTERS: [(char, &str); 62] = [
    ('!', "..#.. ..#.. ..#.. ..#.. ..#.. ..... ..#.."), ('"', ".#.#. .#.#. .#.#. ..... ..... ..... ....."),
    ('#', ".#.#. .#.#. ##### .#.#. ##### .#.#. .#.#."), ('%', "##..# ##..# ...#. ..#.. .#... #..## #..##"),
    ('&', ".##.. #..#. #.#.. .#... #.#.# #..#. .##.#"), ('\'', "..#.. ..#.. ..#.. ..... ..... ..... ....."),
    ('(', "...#. ..#.. .#... .#... .#... ..#.. ...#."), (')', ".#... ..#.. ...#. ...#. ...#. ..#.. .#..."),
    ('*', "..... #.#.# .###. ##### .###. #.#.# ....."), ('+', "..... ..#.. ..#.. ##### ..#.. ..#.. ....."),
    (',', "..... ..... ..... ..... ..##. ..#.. .#..."), ('-', "..... ..... ..... ##### ..... ..... ....."),
    ('.', "..... ..... ..... ..... ..... .##.. .##.."), ('/', "....# ....# ...#. ..#.. .#... #.... #...."),
    ('0', ".###. #...# #..## #.#.# ##..# #...# .###."), ('1', "..#.. .##.. ..#.. ..#.. ..#.. ..#.. .###."),
    ('2', ".###. #...# ....# ...#. ..#.. .#... #####"), ('3', ".###. #...# ....# ..##. ....# #...# .###."),
    ('4', "...#. ..##. .#.#. #..#. ##### ...#. ...#."), ('5', "##### #.... ####. ....# ....# #...# .###."),
    ('6', "..##. .#... #.... ####. #...# #...# .###."), ('7', "##### ....# ...#. ..#.. ..#.. ..#.. ..#.."),
    ('8', ".###. #...# #...# .###. #...# #...# .###."), ('9', ".###. #...# #...# .#### ....# ...#. .##.."),
    (':', "..... .##.. .##.. ..... .##.. .##.. ....."), (';', "..... .##.. .##.. ..... .##.. ..#.. .#..."),
    ('<', "...#. ..#.. .#... #.... .#... ..#.. ...#."), ('=', "..... ..... ##### ..... ##### ..... ....."),
    ('>', ".#... ..#.. ...#. ....# ...#. ..#.. .#..."), ('?', ".###. #...# ....# ...#. ..#.. ..... ..#.."),
    ('@', ".###. #...# #.### #.#.# #.### #.... .###."),
    ('A', ".###. #...# #...# ##### #...# #...# #...#"), ('B', "####. #...# #...# ####. #...# #...# ####."),
    ('C', ".###. #...# #.... #.... #.... #...# .###."), ('D', "####. #...# #...# #...# #...# #...# ####."),
    ('E', "##### #.... #.... ####. #.... #.... #####"), ('F', "##### #.... #.... ####. #.... #.... #...."),
    ('G', ".###. #...# #.... #.### #...# #...# .###."), ('H', "#...# #...# #...# ##### #...# #...# #...#"),
    ('I', ".###. ..#.. ..#.. ..#.. ..#.. ..#.. .###."), ('J', "..### ...#. ...#. ...#. ...#. #..#. .##.."),
    ('K', "#...# #..#. #.#.. ##... #.#.. #..#. #...#"), ('L', "#.... #.... #.... #.... #.... #.... #####"),
    ('M', "#...# ##.## #.#.# #.#.# #...# #...# #...#"), ('N', "#...# ##..# ##..# #.#.# #..## #..## #...#"),
    ('O', ".###. #...# #...# #...# #...# #...# .###."), ('P', "####. #...# #...# ####. #.... #.... #...."),
    ('Q', ".###. #...# #...# #...# #.#.# #..#. .##.#"), ('R', "####. #...# #...# ####. #.#.. #..#. #...#"),
    ('S', ".#### #.... #.... .###. ....# ....# ####."), ('T', "##### ..#.. ..#.. ..#.. ..#.. ..#.. ..#.."),
    ('U', "#...# #...# #...# #...# #...# #...# .###."), ('V', "#...# #...# #...# #...# #...# .#.#. ..#.."),
    ('W', "#...# #...# #...# #.#.# #.#.# ##.## #...#"), ('X', "#...# #...# .#.#. ..#.. .#.#. #...# #...#"),
    ('Y', "#...# #...# .#.#. ..#.. ..#.. ..#.. ..#.."), ('Z', "##### ....# ...#. ..#.. .#... #.... #####"),
    ('[', ".###. .#... .#... .#... .#... .#... .###."), ('\\', "#.... #.... .#... ..#.. ...#. ....# ....#"),
    (']', ".###. ...#. ...#. ...#. ...#. ...#. .###."), ('^', "..#.. .#.#. #...# ..... ..... ..... ....."),
    ('_', "..... ..... ..... ..... ..... ..... #####"),
];

/// 3 x 5 letters for unit symbols, one octal digit per row.
#[rustfmt::skip]
const SMALL: [(char, u16); 20] = [
    ('A', 0o25755), ('C', 0o34443), ('D', 0o65556), ('F', 0o74644), ('G', 0o34553), ('H', 0o55755), ('I', 0o72227),
    ('K', 0o55655), ('L', 0o44447), ('M', 0o57755), ('N', 0o65555), ('O', 0o25552), ('P', 0o65644), ('Q', 0o25573),
    ('R', 0o65655), ('S', 0o34216), ('T', 0o72222), ('Y', 0o55222), ('/', 0o11244), ('E', 0o74647),
];

fn letter_pixel(letter: char, x: i32, y: i32) -> bool {
    if !(0..5).contains(&x) || !(0..7).contains(&y) {
        return false;
    }
    let rows = LETTERS.iter().find(|(c, _)| *c == letter).map_or("", |(_, rows)| *rows);
    rows.as_bytes().get((y * 6 + x) as usize) == Some(&b'#')
}

/// White pixels of one character, bit 11 is the left column.
#[derive(Clone, Copy, Default)]
struct Canvas([u16; HEIGHT as usize]);

impl Canvas {
    fn dot(&mut self, x: i32, y: i32) {
        if (0..WIDTH).contains(&x) && (0..HEIGHT).contains(&y) {
            self.0[y as usize] |= 1 << (WIDTH - 1 - x);
        }
    }
    fn boxed(mut self, x: i32, y: i32, width: i32, height: i32) -> Self {
        (y..y + height).for_each(|row| (x..x + width).for_each(|column| self.dot(column, row)));
        self
    }
    fn frame(self, x: i32, y: i32, width: i32, height: i32) -> Self {
        self.boxed(x, y, width, 1).boxed(x, y + height - 1, width, 1).boxed(x, y, 1, height).boxed(x + width - 1, y, 1, height)
    }
    fn letter(letter: char) -> Self {
        let mut canvas = Self::default();
        for y in 0..14 {
            (0..10).filter(|x| letter_pixel(letter, x / 2, y / 2)).for_each(|x| canvas.dot(1 + x, 2 + y));
        }
        canvas
    }
    /// Up to three small letters, `tall` times stretched.
    fn small(mut self, text: &str, left: i32, top: i32, tall: i32) -> Self {
        for (index, letter) in text.chars().enumerate() {
            let rows = SMALL.iter().find(|(c, _)| *c == letter).map_or(0, |(_, rows)| *rows);
            for y in 0..5 * tall {
                let bits = rows >> (3 * (4 - y / tall)) & 7;
                (0..3).filter(|x| bits >> (2 - x) & 1 != 0).for_each(|x| self.dot(left + index as i32 * 4 + x, top + y));
            }
        }
        self
    }
    fn unit(text: &str) -> Self {
        let left = (13 - 4 * text.len() as i32) / 2;
        Self::default().small(text, left, 4, 2)
    }
    /// Triangle with its tip at row or column `tip`, growing by `step` for five steps.
    fn triangle(tip: i32, step: i32, vertical: bool) -> Self {
        let mut canvas = Self::default();
        for i in 0..5 {
            for spread in -i..=i + 1 {
                let along = tip + i * step;
                if vertical { canvas.dot(5 + spread, along) } else { canvas.dot(along, 8 + spread) }
            }
        }
        canvas
    }
    /// Arrow for the home direction: `turn` sixteenths of a circle counter-clockwise from "down".
    fn arrow(turn: u8) -> Self {
        let (sine, cosine) = (f64::from(turn) * std::f64::consts::TAU / 16.0).sin_cos();
        let mut canvas = Self::default();
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let (dx, dy) = (f64::from(x) - 5.5, f64::from(y) - 8.5);
                let along = dx * sine + dy * cosine;
                let across = (dx * cosine - dy * sine).abs();
                let head = (0.0..=5.6).contains(&along) && across <= (5.6 - along) * 0.85;
                let shaft = (-5.6..0.0).contains(&along) && across <= 1.2;
                if head || shaft {
                    canvas.dot(x, y);
                }
            }
        }
        canvas
    }
    fn battery(level: i32) -> Self {
        Self::default().boxed(4, 1, 4, 2).frame(2, 3, 8, 14).boxed(4, 15 - 2 * level, 4, 2 * level)
    }
    fn progress(from: i32, to: i32) -> Self {
        Self::default().boxed(0, 4, 12, 1).boxed(0, 13, 12, 1).boxed(from, 6, to - from, 6)
    }
    fn white(&self, x: i32, y: i32) -> bool {
        (0..WIDTH).contains(&x) && (0..HEIGHT).contains(&y) && self.0[y as usize] >> (WIDTH - 1 - x) & 1 != 0
    }
}

/// Symbols of Betaflight's `osd_symbols.h`. Codes without a drawing stay blank.
fn symbol(code: u8) -> Canvas {
    let blank = Canvas::default();
    match code {
        0x01 => blank.boxed(1, 12, 2, 3).boxed(4, 9, 2, 6).boxed(7, 6, 2, 9).boxed(10, 3, 2, 12), // RSSI
        0x02 => Canvas::triangle(2, 1, false),                                                    // right side mark
        0x03 => Canvas::triangle(9, -1, false),                                                   // left side mark, menu cursor
        0x04 => Canvas::unit("THR"),
        0x05 | 0x11 => {
            let mut house = blank.boxed(2, 9, 3, 7).boxed(7, 9, 3, 7).boxed(5, 9, 2, 3); // home
            (0..6).for_each(|i| (5 - i..=6 + i).for_each(|x| house.dot(x, 3 + i)));
            house
        }
        0x06 => Canvas::letter('V'),
        0x07 => Canvas::unit("MAH"),
        0x08 => blank.boxed(4, 1, 4, 4), // stick position high, also the degree sign
        0x09 => blank.boxed(4, 7, 4, 4),
        0x0A => blank.boxed(4, 13, 4, 4),
        0x0B => blank.boxed(5, 5, 2, 8).boxed(2, 8, 8, 2),
        0x0C => Canvas::letter('M'),
        0x0D => blank.frame(1, 3, 3, 3).small("F", 6, 4, 2),
        0x0E => blank.frame(1, 3, 3, 3).small("C", 6, 4, 2),
        0x0F => Canvas::unit("FT"),
        0x10 => Canvas::unit("LOG"),
        0x12 => Canvas::unit("RPM"),
        0x13 => blank.boxed(3, 2, 6, 1).boxed(3, 8, 6, 2).boxed(3, 15, 6, 1), // side bar ticks
        0x14 => Canvas::unit("ROL"),
        0x15 => Canvas::unit("PIT"),
        0x16 => blank.boxed(5, 0, 2, 18),
        0x17 => blank.boxed(0, 8, 12, 2),
        0x18 => Canvas::letter('N'),
        0x19 => Canvas::letter('S'),
        0x1A => Canvas::letter('E'),
        0x1B => Canvas::letter('W'),
        0x1C => blank.boxed(5, 4, 2, 4).boxed(5, 10, 2, 4),
        0x1D => blank.boxed(5, 4, 2, 10),
        0x1E => blank.frame(0, 5, 8, 8).boxed(4, 5, 1, 8).boxed(8, 8, 4, 2), // satellite, two halves
        0x1F => blank.boxed(0, 6, 3, 6).boxed(3, 8, 2, 2).frame(4, 5, 8, 8).boxed(7, 5, 1, 8),
        0x24 => {
            let mut flag = blank;
            (0..12)
                .flat_map(|y| (0..12).map(move |x| (x, y)))
                .filter(|(x, y)| (x / 3 + y / 3) % 2 == 0)
                .for_each(|(x, y)| flag.dot(x, 3 + y));
            flag
        }
        0x60..=0x6F => Canvas::arrow(code - 0x60),
        0x70 => Canvas::unit("SPD"),
        0x71 => Canvas::unit("DST"),
        0x72 => blank.boxed(4, 8, 8, 2),
        0x73 => blank.boxed(0, 8, 2, 2).boxed(5, 5, 2, 8).boxed(3, 8, 6, 2).boxed(10, 8, 2, 2),
        0x74 => blank.boxed(0, 8, 8, 2),
        0x75 => Canvas::triangle(6, 1, true),
        0x76 => Canvas::triangle(11, -1, true),
        0x79 => Canvas::unit("LAP"),
        0x7A => blank.frame(4, 2, 4, 10).boxed(5, 7, 2, 5).boxed(3, 12, 6, 4), // thermometer
        0x7B => Canvas::unit("LQ"),
        0x7D => Canvas::unit("KM"),
        0x7E => Canvas::unit("MI"),
        0x7F => Canvas::unit("ALT"),
        0x80..=0x88 => blank.boxed(0, i32::from(code - 0x80) * 2, 12, 2), // artificial horizon
        0x89 => Canvas::unit("LAT"),
        0x8A => Canvas::progress(12, 12).boxed(0, 4, 2, 10),
        0x8B => Canvas::progress(0, 12),
        0x8C => Canvas::progress(0, 6),
        0x8D => Canvas::progress(12, 12),
        0x8E => Canvas::progress(0, 3),
        0x8F => Canvas::progress(12, 12).boxed(10, 4, 2, 10),
        0x90..=0x96 => Canvas::battery(i32::from(0x96 - code) * 5 / 6),
        0x97 => Canvas::battery(5),
        0x98 => Canvas::unit("LON"),
        0x99 => Canvas::unit("F/S"),
        0x9A => Canvas::letter('A'),
        0x9B => Canvas::unit("ON"),
        0x9C => Canvas::unit("FLY"),
        0x9D => Canvas::unit("MPH"),
        0x9E => blank.small("KM", 2, 3, 1).small("/H", 2, 10, 1),
        0x9F => Canvas::unit("M/S"),
        0x21..=0x5F => Canvas::letter(code as char),
        _ => blank,
    }
}

/// Boot logo, 24 x 4 characters from A0h: the project's name in 6 x 8 pixel blocks.
fn logo_pixel(x: i32, y: i32) -> bool {
    const NAME: [char; 8] = ['B', 'O', 'A', 'R', 'D', 'S', 'I', 'M'];
    let (column, row) = (x.div_euclid(6), (y - 8).div_euclid(8));
    usize::try_from(column / 6).ok().and_then(|i| NAME.get(i)).is_some_and(|c| x >= 0 && letter_pixel(*c, column % 6, row))
}

/// Pack 12 x 18 pixels, adding the outline.
fn pack(white: impl Fn(i32, i32) -> bool) -> [u8; GLYPH_BYTES] {
    let mut bytes = [0; GLYPH_BYTES];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let near = || (-1..=1).any(|dy| (-1..=1).any(|dx| white(x + dx, y + dy)));
            let pixel = if white(x, y) { 0b10 } else { u8::from(!near()) };
            bytes[(y * 3 + x / 4) as usize] |= pixel << (6 - 2 * (x % 4));
        }
    }
    bytes
}

/// `characters` glyphs, `stride` bytes apart. The upper 256 repeat the lower ones, as on the real chip.
pub fn default_font(characters: usize, stride: usize) -> Vec<u8> {
    let mut font = vec![0x55; characters * stride];
    for (index, slot) in font.chunks_exact_mut(stride).enumerate() {
        let code = index as u8;
        let glyph = if code >= 0xA0 {
            let (column, row) = (i32::from(code - 0xA0) % 24, i32::from(code - 0xA0) / 24);
            pack(|x, y| logo_pixel(column * WIDTH + x, row * HEIGHT + y))
        } else {
            let canvas = symbol(code);
            pack(|x, y| canvas.white(x, y))
        };
        slot[..GLYPH_BYTES].copy_from_slice(&glyph);
    }
    font
}

/// Standard base64 of a multiple of three bytes.
pub fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::with_capacity(bytes.len() / 3 * 4);
    for group in bytes.as_chunks::<3>().0 {
        let word = u32::from(group[0]) << 16 | u32::from(group[1]) << 8 | u32::from(group[2]);
        for shift in [18, 12, 6, 0] {
            text.push(ALPHABET[(word >> shift & 63) as usize] as char);
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_vector() {
        assert_eq!(base64(b"foobar"), "Zm9vYmFy"); // RFC 4648
    }

    /// Prints with `cargo test font -- --nocapture`; checks that what Betaflight writes is visible.
    #[test]
    fn glyphs_are_drawn() {
        let font = default_font(256, GLYPH_BYTES);
        let blank = [0x55; GLYPH_BYTES];
        let glyph = |code: usize| &font[code * GLYPH_BYTES..(code + 1) * GLYPH_BYTES];
        assert_eq!(glyph(0x00), blank);
        assert_eq!(glyph(0x20), blank);
        for code in (0x21..=0x5F).chain(0x60..=0x76).chain(0x79..=0x7B).chain(0x7D..=0x9F).chain(1..=0x1F) {
            assert_ne!(glyph(code), blank, "character {code:#04x} is empty");
        }
        for line in [
            &b"ARMED 12.4V"[..],
            &[0x01, 0x04, 0x07, 0x0D, 0x0E, 0x11, 0x1E, 0x1F, 0x24, 0x73, 0x7A],
            &[0x60, 0x62, 0x64, 0x68, 0x6C, 0x90, 0x93, 0x96, 0x9E, 0x84, 0xA0],
        ] {
            for row in 0..HEIGHT as usize {
                let pixels = line
                    .iter()
                    .flat_map(|c| (0..12).map(move |x| glyph(usize::from(*c))[row * 3 + x / 4] >> (6 - 2 * (x % 4)) & 3));
                println!("{}", pixels.map(|p| [' ', '.', '#', '.'][usize::from(p)]).collect::<String>());
            }
        }
    }
}
