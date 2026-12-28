//! The board as triangles on the screen: every corner is moved to its place, which takes far less than a picture's time.
use crate::layers::{Kind, Layers};
use crate::live::Board;
use crate::picture::{Ink, Sheets};
use crate::shape::{Patch, Point};
use crate::theme::{Coat, mix};
use eframe::egui;
use egui::epaint::{Mesh, Vertex, WHITE_UV};
use egui::{Color32, Painter, Pos2, Rect, Shape, pos2};
use std::sync::Arc;

/// From millimetres on the board to points on the screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub scale: f32,
    /// Of the top left corner of the board as it is seen.
    pub x: f32,
    pub y: f32,
    /// The back is seen, so left is right. `width` is that of the board.
    pub back: bool,
    pub width: f32,
}

impl Place {
    pub fn to_screen(self, [x, y]: Point) -> Pos2 {
        let x = if self.back { self.width - x } else { x };
        pos2(self.x + x * self.scale, self.y + y * self.scale)
    }
    pub fn to_board(self, at: Pos2) -> Point {
        let x = (at.x - self.x) / self.scale;
        [if self.back { self.width - x } else { x }, (at.y - self.y) / self.scale]
    }
    pub fn rect(self, [left, top, right, bottom]: [f32; 4]) -> Rect {
        Rect::from_two_pos(self.to_screen([left, top]), self.to_screen([right, bottom]))
    }
}

/// Adds a large mesh. `egui` joins everything that has the same clip, and copies a mesh of a hundred thousand corners again whenever the
/// joined one grows.
pub(crate) fn add_alone(painter: &Painter, mesh: &Arc<Mesh>) {
    // a hundredth of a point less is another clip for it, and nothing that anybody could see
    painter.with_clip_rect(painter.clip_rect().shrink(0.01)).add(Shape::Mesh(mesh.clone()));
}

/// Adds the triangles of a patch if any of it is in sight. `pixel` is the size of one in points.
pub(crate) fn lay(out: &mut Mesh, patch: &Patch, colour: Color32, place: &Place, sight: Rect, pixel: f32) {
    lay_no_fainter(out, patch, colour, place, sight, pixel, 0.0);
}

/// The same for drawings that are all lines: from far away they keep a share of their colour, however thin they get.
pub(crate) fn lay_no_fainter(out: &mut Mesh, patch: &Patch, colour: Color32, place: &Place, sight: Rect, pixel: f32, least: f32) {
    if patch.corners.is_empty() || !place.rect(patch.bounds).intersects(sight) {
        return;
    }
    let patch = patch.at(place.scale / pixel);
    let base = out.vertices.len() as u32;
    let half = patch.half * place.scale;
    let (inner, outer) =
        if patch.half > 0.0 { ((half - pixel / 2.0).max(0.0), half + pixel / 2.0) } else { (-pixel / 2.0, pixel / 2.0) };
    // a line thinner than a pixel is drawn as wide as one, but fainter
    let thin = if patch.half > 0.0 { (2.0 * half / pixel).clamp(least, 1.0) } else { 1.0 };
    let colour = if thin < 1.0 { colour.gamma_multiply(thin) } else { colour };
    let (turn, x) = if place.back { (-1.0, place.x + place.width * place.scale) } else { (1.0, place.x) };
    let put = |corner: &crate::shape::Corner, away: f32, color: Color32| Vertex {
        pos: pos2(
            x + turn * (corner.at[0] * place.scale + corner.out[0] * away),
            place.y + corner.at[1] * place.scale + corner.out[1] * away,
        ),
        uv: WHITE_UV,
        color,
    };
    if patch.is_hair {
        let clear = Color32::TRANSPARENT;
        out.vertices
            .extend(patch.corners.iter().flat_map(|a| [put(a, 0.0, colour), put(a, outer, clear), put(a, -outer, clear)]));
    } else {
        out.vertices.extend(
            patch
                .corners
                .as_chunks::<2>()
                .0
                .iter()
                .flat_map(|[a, b]| [put(a, inner, colour), put(b, outer, Color32::TRANSPARENT)]),
        );
    }
    out.indices.extend(patch.triangles.iter().map(|corner| base + corner));
}

/// What decides how the sheets look, to use them again while it is the same.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub place: Place,
    pub sight: Rect,
    pub pixel: f32,
    pub ground: Color32,
    pub coat: Coat,
    /// Net on the board that is chosen.
    pub net: Option<usize>,
    pub pad: Option<(usize, usize)>,
    pub board: (String, u64),
    pub layers: Layers,
}
/// Letters of this height in points can be read.
pub const LEGIBLE: f32 = 8.0;

/// The board under the bodies of its parts, and what is over them.
#[derive(Debug, Default)]
pub struct Painted {
    look: Option<Look>,
    pub under: Arc<Mesh>,
    pub over: Arc<Mesh>,
}

impl Painted {
    /// Lays the sheets again if anything about them is different.
    pub fn update(&mut self, look: Look, board: &Board) {
        if self.look.as_ref() == Some(&look) {
            return;
        }
        let coat = &look.coat;
        // The memory of the last picture is used again when egui is done with it.
        let (under, over) = (Arc::make_mut(&mut self.under), Arc::make_mut(&mut self.over));
        under.clear();
        over.clear();
        let picture = &board.picture;
        let put = |out: &mut Mesh, patch: &Patch, colour: Color32| lay(out, patch, colour, &look.place, look.sight, look.pixel);
        picture.outline.iter().for_each(|patch| put(under, patch, coat.mask));
        let chosen = |net: Option<usize>| look.net.is_some() && net.and_then(|net| board.net_of_copper(net)) == look.net;
        let faded = |colour: Color32| if look.net.is_some() { mix(coat.mask, colour, 0.7) } else { colour };
        let layers = &look.layers;
        // nets with a colour of their own, by their place in the picture
        let colour_of = |net: usize| layers.colours.get(board.net_name(board.net_of_copper(net)?)).copied();
        let own: Vec<Option<Color32>> = (0..picture.nets.len()).map(colour_of).collect();
        let own_of = |net: Option<usize>| net.and_then(|net| own[net]);
        let Sheets { copper, pads, .. } = picture.side(look.place.back);
        let other = &picture.side(!look.place.back).copper;
        let planes = |out: &mut Mesh, sheet: &[(Ink, Patch)], tone: &dyn Fn(Color32) -> Option<Color32>| {
            for (ink, patch) in sheet {
                let Ink::Zone(net) = *ink else { continue };
                let usual = || own_of(net).map_or(coat.zone, |own| mix(coat.mask, own, 0.4));
                let colour = if chosen(net) { mix(coat.mask, coat.pick, 0.42) } else { faded(usual()) };
                if let Some(colour) = tone(colour) {
                    put(out, patch, colour);
                }
            }
        };
        let tracks = |out: &mut Mesh, sheet: &[(Ink, Patch)], wanted: bool, tone: &dyn Fn(Color32) -> Option<Color32>| {
            for (ink, patch) in sheet {
                if let Ink::Track(net) = *ink
                    && chosen(net) == wanted
                    && let Some(colour) = tone(if wanted { coat.pick } else { faded(own_of(net).unwrap_or(coat.track)) })
                {
                    put(out, patch, colour);
                }
            }
        };
        // the other side is bluer, so that it cannot be taken for this one
        let through = |colour: Color32| layers.tone(Kind::Other, mix(colour, Color32::from_rgb(70, 120, 200), 0.45), coat.mask);
        let is_through = layers.is_on(Kind::Other);
        if is_through {
            planes(under, other, &through);
        }
        planes(under, copper, &|colour| layers.tone(Kind::Planes, colour, coat.mask));
        if is_through {
            tracks(under, other, false, &through);
        }
        tracks(under, copper, false, &|colour| layers.tone(Kind::Tracks, colour, coat.mask));
        if look.net.is_some() {
            // tracks on the other side shine through, and those on this side are on top of everything
            tracks(under, other, true, &|colour| Some(mix(coat.mask, colour, 0.6)));
            tracks(under, copper, true, &|colour| Some(colour));
        }
        for (ink, patch) in pads {
            let colour = match *ink {
                Ink::Pad(part, pad) => {
                    let net = board.net_of_pad(part, pad);
                    let is_chosen = look.pad == Some((part, pad)) || look.net.is_some() && net == look.net;
                    let own = || layers.colours.get(board.net_name(net?)).copied();
                    if is_chosen { coat.pick } else { own().unwrap_or(coat.pad) }
                }
                // what is too small to read is only dirt, and the label in the part says the same
                Ink::Mark(part) if picture.parts[part].mark.is_some_and(|height| height * look.place.scale < LEGIBLE) => continue,
                Ink::Silk | Ink::Mark(_) => match layers.tone(Kind::Silk, coat.silk, coat.zone) {
                    Some(colour) => colour,
                    None => continue,
                },
                _ => look.ground,
            };
            put(over, patch, colour);
        }
        self.look = Some(look);
    }
}
