//! The picture that leaves the chip, as somebody sees it who has a screen behind it.
use super::font::GLYPH_BYTES;
use super::{At7456e, CHARACTER, COLUMNS, PAL, State, VM0, VM1};

/// Pixels of a character: section "Character memory".
const WIDE: usize = 12;
const HIGH: usize = 18;
/// What the camera sees is not simulated. Its picture is an even grey.
const CAMERA: u8 = 96;

impl At7456e {
    /// Draws the picture of this moment, without blinking and where the offset registers have their middle. True if it changed.
    pub(super) fn draw(&mut self) -> bool {
        let rows = if self.register(VM0) & PAL != 0 { 16 } else { 13 };
        let (width, height) = (COLUMNS * WIDE, rows * HIGH);
        // VM1 bits 6 to 4: grey of the background, in steps of 7 % of white
        let grey = u8::try_from(u32::from(self.register(VM1) >> 4 & 7) * 7 * 255 / 100).unwrap_or(u8::MAX);
        let on = self.state != State::Off && self.state != State::NoClock;
        let behind = match self.locked {
            _ if on && self.internal_sync() => grey,
            Some(_) => CAMERA,
            None => 0,
        };
        self.draft.clear();
        self.draft.resize(width * height * 3, behind);
        // without a signal of either kind there is nothing to put letters on
        if on && self.drawing && (self.locked.is_some() || self.internal_sync()) {
            for cell in 0..rows * COLUMNS {
                self.draw_cell(cell, width, grey);
            }
        }
        let size = (width as u32, height as u32);
        if (self.screen.width, self.screen.height) == size && self.screen.rgb == self.draft {
            return false;
        }
        (self.screen.width, self.screen.height) = size;
        std::mem::swap(&mut self.screen.rgb, &mut self.draft);
        self.screen.version += 1;
        true
    }

    fn draw_cell(&mut self, cell: usize, width: usize, grey: u8) {
        let attributes = self.attributes[cell];
        let (own_background, inverted) = (attributes & 0x80 != 0, attributes & 0x20 != 0);
        let character = usize::from(self.display[cell]) + 256 * usize::from(attributes >> 4 & 1);
        let Some(glyph) = self.font.get(character * CHARACTER..).and_then(|glyph| glyph.first_chunk::<GLYPH_BYTES>()) else {
            return;
        };
        let start = (cell / COLUMNS * HIGH * width + cell % COLUMNS * WIDE) * 3;
        for (index, byte) in glyph.iter().enumerate() {
            for slot in 0..4 {
                let pixel = index * 4 + slot;
                let colour = match (byte >> (6 - 2 * slot) & 3, inverted) {
                    (0, false) | (2, true) => 0,
                    (2, false) | (0, true) => 255,
                    _ if own_background => grey,
                    _ => continue,
                };
                let at = start + (pixel / WIDE * width + pixel % WIDE) * 3;
                self.draft[at..at + 3].fill(colour);
            }
        }
    }
}
