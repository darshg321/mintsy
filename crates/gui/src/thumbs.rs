//! Small pictures of boards for the list of projects: made once, on another thread, and then shown like any picture.
use crate::link::{Drawn, Link};
use crate::paint::{Place, lay};
use crate::picture::{Ink, Picture};
use crate::shape::Point;
use crate::theme::{self, Coat};
use eframe::egui;
use egui::epaint::Mesh;
use egui::{Color32, ColorImage, Pos2, Rect, TextureHandle, TextureOptions, Ui, pos2, vec2};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Pixels: enough for a fine screen, where a point has two.
const SIZE: [usize; 2] = [176, 120];

/// The colours that a small picture is made with.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Paper {
    /// What the board file says about its colours counts more, unless `is_own` says no.
    pub coat: Coat,
    pub is_own: bool,
    /// Behind the holes.
    pub ground: Color32,
}

#[derive(Default)]
pub struct Thumbs(HashMap<PathBuf, Thumb>);

struct Thumb {
    paper: Paper,
    drawn: Drawn,
    texture: Option<TextureHandle>,
}

impl Thumbs {
    /// The board of this file, or nothing yet.
    pub fn show(&mut self, ui: &Ui, link: &Link, file: &Path, paper: Paper, room: Rect) {
        let thumb = match self.0.get_mut(file) {
            Some(thumb) if thumb.paper == paper => thumb,
            _ => {
                let new = Thumb { paper, drawn: link.draw(file, move |picture| paint(picture, paper)), texture: None };
                self.0.entry(file.to_owned()).insert_entry(new).into_mut()
            }
        };
        if let Some(image) = thumb.drawn.take() {
            thumb.texture = Some(ui.ctx().load_texture("a small board", image, TextureOptions::LINEAR));
        }
        if let Some(texture) = &thumb.texture {
            let size = texture.resolution_vec2();
            let size = size * (room.width() / size.x).min(room.height() / size.y);
            let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
            ui.painter().image(texture.id(), Rect::from_center_size(room.center(), size), whole, Color32::WHITE);
        }
    }
    /// The file may be another one than before.
    pub fn forget(&mut self, file: &Path) {
        self.0.remove(file);
    }
}

fn paint(picture: &Picture, paper: Paper) -> ColorImage {
    let [width, height] = SIZE.map(|size| size as f32);
    let scale = ((width - 2.0) / picture.width.max(1.0)).min((height - 2.0) / picture.height.max(1.0));
    let (x, y) = ((width - picture.width * scale) / 2.0, (height - picture.height * scale) / 2.0);
    let place = Place { scale, x, y, back: false, width: picture.width };
    let sheets = picture.side(false);
    let coat = if paper.is_own {
        paper.coat
    } else {
        theme::coat(sheets.mask_colour.as_deref(), sheets.silk_colour.as_deref(), &paper.coat)
    };
    let mut mesh = Mesh::default();
    let mut put =
        |patch, colour| lay(&mut mesh, patch, colour, &place, Rect::from_min_size(Pos2::ZERO, vec2(width, height)), 1.0);
    picture.outline.iter().for_each(|patch| put(patch, coat.mask));
    let sheet = |ink: &Ink| match ink {
        Ink::Zone(_) => Some((0, coat.zone)),
        Ink::Track(_) => Some((1, coat.track)),
        _ => None,
    };
    for wanted in [0, 1] {
        for (ink, patch) in &sheets.copper {
            if let Some((_, colour)) = sheet(ink).filter(|(order, _)| *order == wanted) {
                put(patch, colour);
            }
        }
    }
    for part in picture.parts.iter().filter(|part| !part.back) {
        fan(&mut mesh, &part.body, place, coat.body.gamma_multiply(0.72));
    }
    for (ink, patch) in &sheets.pads {
        let colour = match ink {
            Ink::Pad(..) => coat.pad,
            Ink::Silk => coat.silk,
            // names of parts are only dust at this size
            Ink::Mark(_) => continue,
            _ => paper.ground,
        };
        lay(&mut mesh, patch, colour, &place, Rect::from_min_size(Pos2::ZERO, vec2(width, height)), 1.0);
    }
    raster(&mesh)
}
fn fan(mesh: &mut Mesh, corners: &[Point], place: Place, colour: Color32) {
    let base = mesh.vertices.len() as u32;
    for corner in corners {
        mesh.colored_vertex(place.to_screen(*corner), colour);
    }
    for corner in 2..corners.len() as u32 {
        mesh.add_triangle(base, base + corner - 1, base + corner);
    }
}

/// Fills the triangles of a mesh as a graphics card does, for pictures that nobody waits for.
fn raster(mesh: &Mesh) -> ColorImage {
    let [width, height] = SIZE;
    let mut pixels = vec![[0.0_f32; 4]; width * height];
    let cross = |a: Pos2, b: Pos2, c: Pos2| (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
    for corners in mesh.indices.as_chunks::<3>().0 {
        let [a, b, c] = corners.map(|corner| &mesh.vertices[corner as usize]);
        let area = cross(a.pos, b.pos, c.pos);
        if area.abs() < 1e-6 {
            continue;
        }
        let colours = [a, b, c].map(|corner| corner.color.to_array().map(f32::from));
        // the pixels whose middle can be inside
        let span = |a: f32, b: f32, c: f32, most: usize| {
            let first = (a.min(b).min(c) - 0.5).ceil().max(0.0) as usize;
            let last = (a.max(b).max(c) - 0.5).floor();
            first..if last < 0.0 { 0 } else { (last as usize + 1).min(most) }
        };
        for y in span(a.pos.y, b.pos.y, c.pos.y, height) {
            for x in span(a.pos.x, b.pos.x, c.pos.x, width) {
                let at = pos2(x as f32 + 0.5, y as f32 + 0.5);
                let shares = [cross(b.pos, c.pos, at), cross(c.pos, a.pos, at), cross(a.pos, b.pos, at)].map(|own| own / area);
                if shares.iter().any(|share| *share < 0.0) {
                    continue;
                }
                let ink: [f32; 4] = std::array::from_fn(|i| (0..3).map(|corner| shares[corner] * colours[corner][i]).sum());
                let below = &mut pixels[y * width + x];
                *below = std::array::from_fn(|i| ink[i] + below[i] * (1.0 - ink[3] / 255.0));
            }
        }
    }
    let pixels = pixels.into_iter().map(|pixel| pixel.map(|part| part.round().clamp(0.0, 255.0) as u8));
    ColorImage::new(SIZE, pixels.map(|[r, g, b, a]| Color32::from_rgba_premultiplied(r, g, b, a)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triangles_cover_what_is_inside_them_and_let_light_through() {
        let mut mesh = Mesh::default();
        fan(
            &mut mesh,
            &[[10.0, 10.0], [30.0, 10.0], [30.0, 20.0], [10.0, 20.0]],
            Place { scale: 1.0, x: 0.0, y: 0.0, back: false, width: 40.0 },
            Color32::from_rgb(200, 100, 0),
        );
        fan(
            &mut mesh,
            &[[20.0, 0.0], [40.0, 0.0], [40.0, 40.0], [20.0, 40.0]],
            Place { scale: 1.0, x: 0.0, y: 0.0, back: false, width: 40.0 },
            Color32::from_rgba_premultiplied(0, 0, 128, 128),
        );
        let image = raster(&mesh);
        let at = |x: usize, y: usize| image.pixels()[y * SIZE[0] + x].to_array();
        assert_eq!((at(9, 15), at(10, 10), at(19, 19)), ([0; 4], [200, 100, 0, 255], [200, 100, 0, 255]));
        assert_eq!(at(15, 20), [0; 4]);
        assert_eq!(at(25, 15), [100, 50, 128, 255], "half of what is below shines through");
        assert_eq!(at(35, 30), [0, 0, 128, 128]);
        assert_eq!(at(30, 15), at(35, 30), "to the edge and no farther");
    }
}
