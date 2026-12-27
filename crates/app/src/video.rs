//! Draws the picture in the goggles: camera scene, OSD characters, or static.
use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

pub const COLUMNS: usize = 30;
pub const CHAR_BYTES: usize = 54;
const CHAR_WIDTH: usize = 12;
const CHAR_HEIGHT: usize = 18;
const WIDTH: usize = 720;

/// RGB, 8 bits per channel, no padding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub rgb: Vec<u8>,
}

/// Radians: right wing down, nose up and clockwise seen from above are positive.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Attitude {
    pub roll: f64,
    pub pitch: f64,
    pub yaw: f64,
}

/// What an AT7456E adds to the picture. Terms as in its datasheet.
#[derive(Debug, Clone)]
pub struct Osd {
    /// 30 characters per row, as in the display memory.
    pub characters: Vec<u8>,
    /// Attribute byte per character: bit 7 local background, bit 6 blink, bit 5 invert, bit 4 second half of the
    /// character memory.
    pub attributes: Vec<u8>,
    /// Characters of 54 bytes, two bits per pixel.
    pub font: Arc<Vec<u8>>,
    /// OSD pixels to the right and down.
    pub offset: (i32, i32),
    /// Transparent pixels of every character show the grey background box.
    pub box_everywhere: bool,
    pub box_level: u8,
    /// Black and white level per row.
    pub levels: Vec<[u8; 2]>,
    /// Blinking characters are dark right now.
    pub blink_off: bool,
}

#[derive(Debug, Clone)]
pub enum Background {
    /// The built-in test scene.
    Scene(Attitude),
    Image(Arc<Picture>),
    /// The OSD chip makes its own sync when it has no camera.
    Plain,
    /// Nothing arrives; the seed changes the noise from frame to frame.
    Static(u64),
}

#[derive(Debug, Clone)]
pub struct View {
    pub pal: bool,
    pub background: Background,
    pub overlays: Vec<Osd>,
}

impl View {
    pub fn render(&self) -> Picture {
        let height = if self.pal { 576 } else { 480 };
        let mut picture = match &self.background {
            Background::Scene(attitude) => scene(*attitude, height),
            Background::Image(image) => fit(image, height),
            Background::Plain => Picture { width: WIDTH, height, rgb: vec![96; WIDTH * height * 3] },
            Background::Static(seed) => noise(*seed, height),
        };
        if !matches!(self.background, Background::Static(_)) {
            for osd in &self.overlays {
                osd.draw(&mut picture, self.pal);
            }
        }
        picture
    }
}

impl Osd {
    fn draw(&self, picture: &mut Picture, pal: bool) {
        // 16 rows fill all 288 lines of a PAL field, 13 rows leave 6 of the 240 lines of an NTSC field.
        let (rows, top) = if pal { (16, 0) } else { (13, 6) };
        for (index, character) in self.characters.iter().take(rows * COLUMNS).enumerate() {
            let attribute = self.attributes.get(index).copied().unwrap_or(0);
            if attribute & 0x40 != 0 && self.blink_off {
                continue;
            }
            let start = (usize::from(*character) + usize::from(attribute >> 4 & 1) * 256) * CHAR_BYTES;
            let Some(glyph) = self.font.get(start..start + CHAR_BYTES) else { continue };
            let row = index / COLUMNS;
            let mut levels = self.levels.get(row).copied().unwrap_or([0, 240]);
            if attribute & 0x20 != 0 {
                levels.reverse();
            }
            let has_box = attribute & 0x80 != 0 || self.box_everywhere;
            let (left, top) = (index % COLUMNS * CHAR_WIDTH, top + row * CHAR_HEIGHT);
            for y in 0..CHAR_HEIGHT {
                for x in 0..CHAR_WIDTH {
                    // Character memory: 00 black, 10 white, x1 transparent.
                    let level = match glyph[y * 3 + x / 4] >> (6 - x % 4 * 2) & 3 {
                        0b00 => levels[0],
                        0b10 => levels[1],
                        _ if has_box => self.box_level,
                        _ => continue,
                    };
                    picture.fill((left + x) as i32 + self.offset.0, (top + y) as i32 + self.offset.1, [level; 3]);
                }
            }
        }
    }
}

impl Picture {
    pub fn pixel(&self, x: usize, y: usize) -> [u8; 3] {
        let at = (y * self.width + x) * 3;
        self.rgb.get(at..at + 3).map_or([0; 3], |p| [p[0], p[1], p[2]])
    }
    /// One OSD pixel covers two by two picture pixels.
    fn fill(&mut self, x: i32, y: i32, colour: [u8; 3]) {
        let (Ok(x), Ok(y)) = (usize::try_from(x * 2), usize::try_from(y * 2)) else { return };
        if x + 2 > self.width {
            return;
        }
        for line in [y, y + 1] {
            let at = (line * self.width + x) * 3;
            if let Some(target) = self.rgb.get_mut(at..at + 6) {
                target[..3].copy_from_slice(&colour);
                target[3..].copy_from_slice(&colour);
            }
        }
    }
    pub fn png(&self) -> Result<Vec<u8>, String> {
        let mut out = Cursor::new(Vec::new());
        let encoder = image::codecs::png::PngEncoder::new_with_quality(
            &mut out,
            image::codecs::png::CompressionType::Fast,
            image::codecs::png::FilterType::Up,
        );
        image::ImageEncoder::write_image(
            encoder,
            &self.rgb,
            self.width as u32,
            self.height as u32,
            image::ExtendedColorType::Rgb8,
        )
        .map_err(|e| format!("PNG: {e}"))?;
        Ok(out.into_inner())
    }
    pub fn open(path: &Path) -> Result<Self, String> {
        let image = image::open(path).map_err(|e| format!("{}: {e}", path.display()))?.into_rgb8();
        Ok(Self { width: image.width() as usize, height: image.height() as usize, rgb: image.into_raw() })
    }
}

/// Scales an image to fill the frame, cutting off what sticks out. Picture pixels are treated as square, which
/// is close enough for a camera stand-in.
fn fit(image: &Picture, height: usize) -> Picture {
    let mut rgb = Vec::with_capacity(WIDTH * height * 3);
    let scale = (image.width as f64 / WIDTH as f64).min(image.height as f64 / height as f64);
    let left = (image.width as f64 - WIDTH as f64 * scale) / 2.0;
    let top = (image.height as f64 - height as f64 * scale) / 2.0;
    for y in 0..height {
        let from_y = (top + (y as f64 + 0.5) * scale) as usize;
        for x in 0..WIDTH {
            let from_x = (left + (x as f64 + 0.5) * scale) as usize;
            rgb.extend(image.pixel(from_x.min(image.width.saturating_sub(1)), from_y.min(image.height.saturating_sub(1))));
        }
    }
    Picture { width: WIDTH, height, rgb }
}

fn noise(seed: u64, height: usize) -> Picture {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut rgb = Vec::with_capacity(WIDTH * height * 3);
    let mut line = vec![0_u8; WIDTH / 2];
    for y in 0..height {
        if y % 2 == 0 {
            for grey in &mut line {
                // xorshift64
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                *grey = 24 + (state >> 40) as u8 % 128;
            }
        }
        rgb.extend(line.iter().flat_map(|grey| [*grey; 6]));
    }
    Picture { width: WIDTH, height, rgb }
}

const SKY: [f64; 3] = [146.0, 168.0, 186.0];
const HAZE: [f64; 3] = [188.0, 196.0, 198.0];
const GROUND: [f64; 3] = [88.0, 98.0, 80.0];
const GRID: [f64; 3] = [164.0, 172.0, 150.0];
/// The line due north, so that a turn is visible.
const NORTH: [f64; 3] = [214.0, 206.0, 178.0];
/// Eye height above the ground and distance between grid lines, in metres.
const EYE: f64 = 6.0;
const CELL: f64 = 4.0;
/// Tangent of half the horizontal view angle: 105 degrees, a typical FPV lens.
const HALF_WIDTH: f64 = 1.3;

fn scene(attitude: Attitude, height: usize) -> Picture {
    let (sr, cr) = attitude.roll.sin_cos();
    let (sp, cp) = attitude.pitch.sin_cos();
    let (sy, cy) = attitude.yaw.sin_cos();
    // Body axes (forward, right, down) in world coordinates (north, east, down).
    let forward = [cp * cy, cp * sy, -sp];
    let right = [sr * sp * cy - cr * sy, sr * sp * sy + cr * cy, sr * cp];
    let down = [cr * sp * cy + sr * sy, cr * sp * sy - sr * cy, cr * cp];
    let half_height = HALF_WIDTH * 0.75; // a 4:3 picture
    let mut rgb = Vec::with_capacity(WIDTH * height * 3);
    for y in 0..height {
        let v = ((y as f64 + 0.5) / height as f64 * 2.0 - 1.0) * half_height;
        for x in 0..WIDTH {
            let u = ((x as f64 + 0.5) / WIDTH as f64 * 2.0 - 1.0) * HALF_WIDTH;
            let ray = [0, 1, 2].map(|i| forward[i] + u * right[i] + v * down[i]);
            let length = (ray[0] * ray[0] + ray[1] * ray[1] + ray[2] * ray[2]).sqrt();
            let colour = ground_or_sky(ray, length);
            rgb.extend(colour.map(|c| c as u8));
        }
    }
    Picture { width: WIDTH, height, rgb }
}

fn ground_or_sky(ray: [f64; 3], length: f64) -> [f64; 3] {
    let slope = ray[2] / length; // sine of the angle below the horizon
    if slope <= 0.002 {
        return mix(HAZE, SKY, (-slope * 5.0).clamp(0.0, 1.0));
    }
    let distance = EYE / slope;
    let (north, east) = (ray[0] / length * distance, ray[1] / length * distance);
    // Ground covered by one picture pixel. Lines keep their brightness by getting wider and fainter.
    let pixel = distance * HALF_WIDTH * 2.0 / WIDTH as f64;
    let line = |offset: f64, stretch: f64, width: f64| {
        let blur = pixel * stretch;
        let edge = (offset.abs() - width / 2.0) / blur.max(1e-6);
        (0.5 - edge).clamp(0.0, 1.0) * (width / blur).min(1.0)
    };
    let cell = |value: f64| value - (value / CELL).round() * CELL;
    // Seen at a flat angle, a pixel covers much more ground along the view than across it.
    let along = 1.0 / slope;
    let flat = ray[0].hypot(ray[1]).max(1e-9);
    let (toward_north, toward_east) = ((ray[0] / flat).abs(), (ray[1] / flat).abs());
    let across_rows = 1.0 + (along - 1.0) * toward_north;
    let across_columns = 1.0 + (along - 1.0) * toward_east;
    let grid = line(cell(north), across_rows, 0.12).max(line(cell(east), across_columns, 0.12));
    let mut colour = mix(GROUND, GRID, grid);
    if north > 0.0 {
        colour = mix(colour, NORTH, line(east, across_columns, 0.4));
    }
    mix(colour, HAZE, 1.0 - (-distance / 90.0).exp())
}

fn mix(from: [f64; 3], to: [f64; 3], share: f64) -> [f64; 3] {
    [0, 1, 2].map(|i| from[i] + (to[i] - from[i]) * share)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font() -> Arc<Vec<u8>> {
        let mut font = vec![0x55; 256 * CHAR_BYTES]; // transparent
        font[CHAR_BYTES..CHAR_BYTES * 2].fill(0xAA); // character 1: white block
        font[CHAR_BYTES] = 0x00; // with four black pixels in its corner
        Arc::new(font)
    }
    fn osd(at: usize, attribute: u8) -> Osd {
        let mut osd = Osd {
            characters: vec![0; 480],
            attributes: vec![0; 480],
            font: font(),
            offset: (0, 0),
            box_everywhere: false,
            box_level: 50,
            levels: Vec::new(),
            blink_off: false,
        };
        osd.characters[at] = 1;
        osd.attributes[at] = attribute;
        osd
    }
    fn view(background: Background, overlays: Vec<Osd>) -> View {
        View { pal: true, background, overlays }
    }
    fn brightness(picture: &Picture, x: usize, y: usize) -> u32 {
        picture.pixel(x, y).iter().map(|c| u32::from(*c)).sum()
    }

    #[test]
    fn characters_land_on_their_cell() {
        let picture = view(Background::Plain, vec![osd(COLUMNS * 2 + 3, 0)]).render();
        let (left, top) = (3 * 24, 2 * 36);
        assert_eq!(picture.pixel(left, top), [0; 3], "black corner");
        assert_eq!(picture.pixel(left + 7, top + 1), [0; 3], "four pixels wide");
        assert_eq!(picture.pixel(left + 8, top), [240; 3]);
        assert_eq!(picture.pixel(left + 23, top + 35), [240; 3]);
        for (x, y) in [(left - 1, top), (left + 24, top), (left, top - 1), (left, top + 36)] {
            assert_eq!(picture.pixel(x, y), [96; 3], "transparent around the character");
        }
    }

    #[test]
    fn attributes_invert_and_blink() {
        let mut inverted = view(Background::Plain, vec![osd(0, 0x20)]);
        assert_eq!(inverted.render().pixel(8, 0), [0; 3]);
        inverted.overlays = vec![osd(0, 0x40)];
        assert_eq!(inverted.render().pixel(8, 0), [240; 3]);
        inverted.overlays[0].blink_off = true;
        assert_eq!(inverted.render().pixel(8, 0), [96; 3]);
        // A background box fills what is transparent, only behind its own character.
        let boxed = view(Background::Scene(Attitude::default()), vec![osd(1, 0x80)]);
        let mut empty = boxed.clone();
        empty.overlays[0].characters[1] = 0;
        assert_eq!((empty.render().pixel(24, 0), boxed.render().pixel(24 + 8, 0)), ([50; 3], [240; 3]));
        assert_ne!(empty.render().pixel(23, 0), [50; 3]);
    }

    #[test]
    fn offset_moves_the_overlay() {
        let mut shifted = osd(0, 0);
        shifted.offset = (-4, 3);
        let picture = view(Background::Plain, vec![shifted]).render();
        assert_eq!((picture.pixel(0, 6), picture.pixel(0, 5)), ([240; 3], [96; 3]));
        assert_eq!(picture.pixel(719, 6), [96; 3], "nothing wraps around");
    }

    #[test]
    fn ntsc_has_13_rows() {
        let mut ntsc = view(Background::Plain, vec![osd(12 * COLUMNS, 0)]);
        ntsc.pal = false;
        let picture = ntsc.render();
        assert_eq!((picture.width, picture.height), (720, 480));
        assert_eq!(picture.pixel(10, 12 + 12 * 36), [240; 3]);
        ntsc.overlays = vec![osd(13 * COLUMNS, 0)];
        assert!(ntsc.render().rgb.iter().all(|c| *c == 96), "row 14 is not shown");
    }

    #[test]
    fn horizon_follows_the_attitude() {
        let scene = |roll: f64, pitch: f64| view(Background::Scene(Attitude { roll, pitch, yaw: 0.3 }), Vec::new()).render();
        let level = scene(0.0, 0.0);
        assert!(brightness(&level, 200, 280) > brightness(&level, 200, 560), "sky above, ground below");
        let nose_down = scene(0.0, -60_f64.to_radians());
        assert!(brightness(&nose_down, 200, 100) < brightness(&level, 200, 100), "looking at the ground");
        // Rolled right, the ground comes up on the right side.
        let rolled = scene(60_f64.to_radians(), 0.0);
        assert!(brightness(&rolled, 700, 288) < brightness(&rolled, 20, 288));
    }

    #[test]
    fn static_ignores_the_osd_and_repeats_by_seed() {
        let a = view(Background::Static(7), vec![osd(0, 0)]).render();
        assert_eq!(a, view(Background::Static(7), Vec::new()).render());
        assert_ne!(a, view(Background::Static(8), Vec::new()).render());
    }

    #[test]
    fn images_fill_the_frame_and_png_round_trips() {
        let image = Picture { width: 2, height: 1, rgb: vec![10, 20, 30, 200, 210, 220] };
        let picture = view(Background::Image(Arc::new(image)), Vec::new()).render();
        assert_eq!((picture.pixel(100, 300), picture.pixel(600, 300)), ([10, 20, 30], [200, 210, 220]));
        let decoded = image::load_from_memory(&picture.png().unwrap()).unwrap().into_rgb8();
        assert_eq!(decoded.into_raw(), picture.rgb);
    }
}
