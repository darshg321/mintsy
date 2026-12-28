//! What a line looks like when the board is cut across it, and the division of its surfaces into small strips.

/// Copper seen from its end. Millimetres; `y` counts up from the plane, or from anywhere if there is none.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Conductor {
    /// Edges of the foot, `left < right`.
    pub left: f64,
    pub right: f64,
    pub bottom: f64,
    pub thickness: f64,
    /// How much narrower the top is on each side, from etching.
    pub slant: f64,
    /// Held at zero volts: part of the return.
    pub ground: bool,
}

/// A horizontal layer that has no end to the sides.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dielectric {
    pub bottom: f64,
    pub top: f64,
    /// Relative permittivity.
    pub er: f64,
    /// Loss tangent.
    pub loss: f64,
}

/// Solder mask on the topmost dielectric. It follows the copper.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mask {
    pub on_board: f64,
    pub on_copper: f64,
    pub er: f64,
    pub loss: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Section {
    /// An endless plane at y = 0.
    pub plane: bool,
    /// A second plane at this height.
    pub roof: Option<f64>,
    pub dielectrics: Vec<Dielectric>,
    pub mask: Option<Mask>,
    pub conductors: Vec<Conductor>,
    /// Twice as fine for each step up; 0 is good for about 0.5 %, and -1 for about 2 % in a tenth of the time.
    pub fineness: i32,
}

/// Permittivity and loss tangent on one side of a surface.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Medium {
    pub er: f64,
    pub loss: f64,
}

const AIR: Medium = Medium { er: 1.0, loss: 0.0 };

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Surface {
    /// On this conductor, with the medium it touches.
    Conductor(usize, Medium),
    /// Between two media; the first one is on the left when going from start to end.
    Boundary(Medium, Medium),
}

/// A flat strip with an even charge.
#[derive(Debug, Clone, Copy)]
pub struct Strip {
    pub start: (f64, f64),
    pub end: (f64, f64),
    pub surface: Surface,
}

#[derive(Debug, Clone)]
pub struct Mesh {
    pub plane: bool,
    pub strips: Vec<Strip>,
    /// For each conductor its number among the signals, `None` for ground.
    pub signals: Vec<Option<usize>>,
}

impl Mesh {
    /// The same copper in air.
    pub fn emptied(&self) -> Self {
        let bare = |strip: &Strip| match strip.surface {
            Surface::Conductor(index, _) => Some(Strip { surface: Surface::Conductor(index, AIR), ..*strip }),
            Surface::Boundary(..) => None,
        };
        Self { plane: self.plane, strips: self.strips.iter().filter_map(bare).collect(), signals: self.signals.clone() }
    }
}

impl Conductor {
    fn top(&self) -> f64 {
        self.bottom + self.thickness
    }
}

impl Section {
    pub fn is_sound(&self) -> bool {
        let solid = |c: &Conductor| c.right - c.left > 2.0 * c.slant && c.slant >= 0.0 && c.thickness > 0.0;
        let apart =
            |a: &Conductor, b: &Conductor| a.right < b.left || b.right < a.left || a.top() < b.bottom || b.top() < a.bottom;
        let inside = |c: &Conductor| (!self.plane || c.bottom > 0.0) && self.roof.is_none_or(|roof| c.top() < roof);
        let all_apart = self.conductors.iter().enumerate().all(|(at, a)| self.conductors[..at].iter().all(|b| apart(a, b)));
        let has_return = self.plane || self.roof.is_some() || self.conductors.iter().any(|c| c.ground);
        has_return && all_apart && self.conductors.iter().all(|c| solid(c) && inside(c))
    }

    /// Permittivity and loss tangent of the thickest dielectric that loses anything.
    pub fn main_dielectric(&self) -> Option<(f64, f64)> {
        let lossy = self.dielectrics.iter().filter(|layer| layer.loss > 0.0 && layer.er > 1.0);
        let thickest = lossy.max_by(|a, b| (a.top - a.bottom).total_cmp(&(b.top - b.bottom))).map(|layer| (layer.er, layer.loss));
        thickest.or(self.mask.filter(|mask| mask.loss > 0.0 && mask.er > 1.0).map(|mask| (mask.er, mask.loss)))
    }

    /// Height of the topmost dielectric without the mask.
    fn board_top(&self) -> f64 {
        self.dielectrics.iter().map(|layer| layer.top).fold(f64::NEG_INFINITY, f64::max)
    }

    fn layer_at(&self, y: f64) -> Medium {
        let found = self.dielectrics.iter().find(|layer| (layer.bottom..layer.top).contains(&y));
        found.map_or(AIR, |layer| Medium { er: layer.er, loss: layer.loss })
    }

    /// What touches copper at this height. Copper on the board is covered by the mask.
    fn medium(&self, y: f64) -> Medium {
        match self.mask {
            Some(mask) if y > self.board_top() => Medium { er: mask.er, loss: mask.loss },
            _ => self.layer_at(y),
        }
    }

    pub fn mesh(&self) -> Mesh {
        let mut next = 0;
        let mut number = |ground: bool| {
            next += usize::from(!ground);
            (!ground).then(|| next - 1)
        };
        let mut signals: Vec<_> = self.conductors.iter().map(|c| number(c.ground)).collect();
        let mut strips = Vec::new();
        for (index, conductor) in self.conductors.iter().enumerate() {
            self.outline(index, conductor, &mut strips);
        }
        let (left, right) = self.sides();
        if let Some(roof) = self.roof {
            // fields end within a few heights beside the copper, so a wide strip is as good as an endless plane
            let under = self.layer_at(roof - 1e-9 * roof.abs());
            let surface = Surface::Conductor(signals.len(), under);
            signals.push(None);
            let middle = self.span();
            self.cut((left, roof), (middle.0, roof), 14, Grade::End, surface, &mut strips);
            self.cut((middle.0, roof), (middle.1, roof), 24, Grade::Even, surface, &mut strips);
            self.cut((middle.1, roof), (right, roof), 14, Grade::Start, surface, &mut strips);
        }
        self.boundaries((left, right), &mut strips);
        Mesh { plane: self.plane, strips, signals }
    }

    /// Leftmost and rightmost copper.
    fn span(&self) -> (f64, f64) {
        let edges = |pick: fn(&Conductor) -> f64| self.conductors.iter().map(pick);
        (edges(|c| c.left).fold(f64::INFINITY, f64::min), edges(|c| c.right).fold(f64::NEG_INFINITY, f64::max))
    }

    /// How far to the sides surfaces are followed.
    fn sides(&self) -> (f64, f64) {
        let (left, right) = self.span();
        let height = self.conductors.iter().map(Conductor::top).fold(0.0, f64::max).max(self.roof.unwrap_or(0.0));
        let far = 10.0 * if self.plane { height.max((right - left) / 4.0) } else { height.max(right - left) };
        (left - far, right + far)
    }

    fn outline(&self, index: usize, c: &Conductor, strips: &mut Vec<Strip>) {
        let (bottom, top) = (c.bottom, c.top());
        let hair = 1e-6 * c.thickness;
        // little happens on a ground beside the traces, except at its edge
        let (wide, side) = if c.ground { (16, 6) } else { (28, 12) };
        // at the surface of a dielectric the copper lies on it, not in it
        let below = self.medium(bottom - hair);
        self.cut((c.left, bottom), (c.right, bottom), wide, Grade::Both, Surface::Conductor(index, below), strips);
        let above = self.medium(top + hair);
        let (top_left, top_right) = (c.left + c.slant, c.right - c.slant);
        self.cut((top_left, top), (top_right, top), wide, Grade::Both, Surface::Conductor(index, above), strips);
        let mut heights = vec![bottom, top];
        heights.extend(self.dielectrics.iter().flat_map(|l| [l.bottom, l.top]).filter(|y| *y > bottom + hair && *y < top - hair));
        heights.sort_by(f64::total_cmp);
        heights.dedup();
        for part in heights.windows(2) {
            let surface = Surface::Conductor(index, self.medium(f64::midpoint(part[0], part[1])));
            let inset = |y: f64| c.slant * (y - bottom) / c.thickness;
            let (from, to) = (inset(part[0]), inset(part[1]));
            self.cut((c.left + from, part[0]), (c.left + to, part[1]), side, Grade::Both, surface, strips);
            self.cut((c.right - from, part[0]), (c.right - to, part[1]), side, Grade::Both, surface, strips);
        }
    }

    /// Surfaces between dielectrics, outside the copper.
    fn boundaries(&self, sides: (f64, f64), strips: &mut Vec<Strip>) {
        let mut heights: Vec<f64> = self.dielectrics.iter().flat_map(|layer| [layer.bottom, layer.top]).collect();
        heights.sort_by(f64::total_cmp);
        heights.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
        for y in heights {
            let hair = 1e-6 * (1.0 + y.abs());
            let is_plane = self.plane && y < hair || self.roof.is_some_and(|roof| (y - roof).abs() < hair);
            let (over, under) = (self.medium(y + hair), self.medium(y - hair));
            if is_plane || over == under {
                continue;
            }
            // copper in the way: it touches both media itself
            let blocks = |c: &&Conductor| c.bottom < y + hair && c.top() > y - hair;
            let mut covered: Vec<(f64, f64)> = self
                .conductors
                .iter()
                .filter(blocks)
                .map(|c| {
                    let inset = c.slant * ((y - c.bottom) / c.thickness).clamp(0.0, 1.0);
                    (c.left + inset, c.right - inset)
                })
                .collect();
            covered.sort_by(|a, b| a.0.total_cmp(&b.0));
            let surface = Surface::Boundary(over, under);
            let mut from = (sides.0, false);
            for (left, right) in covered {
                self.cut((from.0, y), (left, y), 26, if from.1 { Grade::Both } else { Grade::End }, surface, strips);
                from = (right, true);
            }
            self.cut((from.0, y), (sides.1, y), 26, if from.1 { Grade::Start } else { Grade::Even }, surface, strips);
        }
        if let Some(mask) = self.mask {
            self.mask_surface(&mask, sides, strips);
        }
    }

    fn mask_surface(&self, mask: &Mask, sides: (f64, f64), strips: &mut Vec<Strip>) {
        let board = self.board_top();
        let hair = 1e-6 * (1.0 + board.abs());
        let mut copper: Vec<&Conductor> = self.conductors.iter().filter(|c| c.top() > board + hair).collect();
        copper.sort_by(|a, b| a.left.total_cmp(&b.left));
        let surface = Surface::Boundary(AIR, Medium { er: mask.er, loss: mask.loss });
        let low = board + mask.on_board;
        let mut corners = vec![(sides.0, low)];
        for (at, c) in copper.iter().enumerate() {
            // the mask leans against the copper about as far as it is thick, or meets its neighbour in the middle
            let gap = |other: Option<&&Conductor>, distance: fn(&Conductor, &Conductor) -> f64| {
                other.map_or(f64::INFINITY, |other| distance(c, other) / 2.0).min(mask.on_board.max(mask.on_copper))
            };
            let before = gap(at.checked_sub(1).and_then(|before| copper.get(before)), |c, o| c.left - o.right);
            let after = gap(copper.get(at + 1), |c, o| o.left - c.right);
            let high = c.top() + mask.on_copper;
            corners.extend([(c.left - before, low), (c.left + c.slant, high), (c.right - c.slant, high), (c.right + after, low)]);
        }
        corners.push((sides.1, low));
        let last = corners.len() - 2;
        for (at, pair) in corners.windows(2).enumerate() {
            let (count, grade) = match at {
                0 => (26, Grade::End),
                at if at == last => (26, Grade::Start),
                at if at % 4 == 2 => (24, Grade::Both),
                at if at % 4 == 0 => (12, Grade::Both),
                _ => (6, Grade::Even),
            };
            if (pair[1].0 - pair[0].0).hypot(pair[1].1 - pair[0].1) > hair {
                self.cut(pair[0], pair[1], count, grade, surface, strips);
            }
        }
    }

    fn cut(&self, from: (f64, f64), to: (f64, f64), count: usize, grade: Grade, surface: Surface, strips: &mut Vec<Strip>) {
        let count = if self.fineness >= 0 { count << self.fineness } else { (count >> -self.fineness).max(3) };
        // Boundary: the first medium lies on the left when going from start to end. Here every line goes to the
        // right, so the left side is the upper one.
        let at = |step: usize| {
            let part = grade.place(step as f64 / count as f64);
            (from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part)
        };
        strips.extend((0..count).map(|step| Strip { start: at(step), end: at(step + 1), surface }));
    }
}

/// Where the strips are finest: charge crowds at edges.
#[derive(Debug, Clone, Copy)]
enum Grade {
    Even,
    Start,
    End,
    Both,
}

impl Grade {
    fn place(self, part: f64) -> f64 {
        /// Charge crowds in the corners like r to the power of -1/3, so the strips there are far smaller than the copper is wide.
        const POWER: i32 = 4;
        const CORNER: i32 = 3;
        match self {
            Self::Even => part,
            Self::Start => part.powi(POWER),
            Self::End => 1.0 - (1.0 - part).powi(POWER),
            Self::Both if part < 0.5 => (2.0 * part).powi(CORNER) / 2.0,
            Self::Both => 1.0 - (2.0 - 2.0 * part).powi(CORNER) / 2.0,
        }
    }
}
