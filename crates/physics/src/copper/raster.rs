//! Areas of copper as a grid of small cells per layer: which net lies here? And their edges, for exact distances.
use kicad::layout::{Bounds, Point, Shape};

/// Nothing here, or the number of the net plus one.
pub type Cell = u16;

/// All layers have the same grid.
#[derive(Debug, Clone)]
pub struct Raster {
    pub pitch: f64,
    pub origin: Point,
    pub columns: usize,
    pub rows: usize,
    pub layers: Vec<Vec<Cell>>,
}

impl Raster {
    /// Cells may be larger on a large board, so that a layer has at most this many.
    const MOST_CELLS: f64 = 3e6;

    /// With cells of this size if the board is not too large for them.
    pub fn new(bounds: Bounds, layers: usize, finest: f64) -> Self {
        let (width, height) = (bounds.max.x - bounds.min.x, bounds.max.y - bounds.min.y);
        let pitch = (width * height / Self::MOST_CELLS).sqrt().max(finest);
        let cells = |size: f64| (size / pitch).ceil() as usize + 3;
        let (columns, rows) = (cells(width), cells(height));
        // a cell around everything, so that neighbours can be looked at without a check
        let origin = Point::new(bounds.min.x - pitch, bounds.min.y - pitch);
        Self { pitch, origin, columns, rows, layers: vec![vec![0; columns * rows]; layers] }
    }

    pub fn middle(&self, column: usize, row: usize) -> Point {
        Point::new(self.origin.x + (column as f64 + 0.5) * self.pitch, self.origin.y + (row as f64 + 0.5) * self.pitch)
    }

    /// Column and row of the cell with this point.
    pub fn place(&self, p: Point) -> Option<(usize, usize)> {
        let (x, y) = ((p.x - self.origin.x) / self.pitch, (p.y - self.origin.y) / self.pitch);
        (x >= 0.0 && y >= 0.0 && x < self.columns as f64 && y < self.rows as f64).then_some((x as usize, y as usize))
    }

    /// Net of the area at this point.
    pub fn net(&self, layer: usize, p: Point) -> Option<usize> {
        let (column, row) = self.place(p)?;
        (self.layers[layer][row * self.columns + column] as usize).checked_sub(1)
    }

    /// Cells whose middle is on the shape, as column and row.
    pub fn cells_of(&self, shape: &Shape, mut visit: impl FnMut(usize, usize)) {
        if shape.is_empty() {
            return;
        }
        let bounds = shape.bounds;
        let index = |v: f64, start: f64, most: usize| ((v - start) / self.pitch - 0.5).clamp(0.0, most as f64 - 1.0);
        let first = index(bounds.min.y, self.origin.y, self.rows).ceil() as usize;
        let last = index(bounds.max.y, self.origin.y, self.rows).floor() as usize;
        let columns = |from: f64, to: f64| {
            let from = index(from, self.origin.x, self.columns).ceil() as usize;
            from..(index(to, self.origin.x, self.columns).floor() as usize + 1).max(from)
        };
        let radius = shape.radius();
        if shape.is_filled() && radius < self.pitch / 2.0 {
            let points = shape.points();
            let rows = (last + 1).saturating_sub(first);
            let mut crossings: Vec<Vec<f64>> = vec![Vec::new(); rows];
            for (a, b) in points.iter().zip(points.iter().cycle().skip(1)) {
                let (upper, lower) = if a.y <= b.y { (a, b) } else { (b, a) };
                let from = ((upper.y - self.origin.y) / self.pitch - 0.5).ceil().max(first as f64) as usize;
                for row in from..=last {
                    let y = self.middle(0, row).y;
                    if y >= lower.y {
                        break;
                    }
                    crossings[row - first].push(upper.x + (y - upper.y) / (lower.y - upper.y) * (lower.x - upper.x));
                }
            }
            for (offset, mut line) in crossings.into_iter().enumerate() {
                line.sort_by(f64::total_cmp);
                for pair in line.as_chunks::<2>().0 {
                    columns(pair[0], pair[1]).for_each(|column| visit(column, first + offset));
                }
            }
            return;
        }
        for row in first..=last {
            for column in columns(bounds.min.x, bounds.max.x) {
                if shape.covers(self.middle(column, row)) {
                    visit(column, row);
                }
            }
        }
    }

    /// Cells of a net on all layers.
    pub fn count(&self, net: usize) -> usize {
        self.layers.iter().flatten().filter(|cell| **cell as usize == net + 1).count()
    }

    pub fn fill(&mut self, layer: usize, shape: &Shape, net: usize) {
        let mut found = Vec::new();
        self.cells_of(shape, |column, row| found.push(row * self.columns + column));
        for cell in found {
            self.layers[layer][cell] = (net + 1).min(Cell::MAX as usize) as Cell;
        }
    }
}

/// What the edge belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum Beside {
    Area,
    Track,
    Pad,
    Via,
}

#[derive(Debug, Clone, Copy)]
struct Edge {
    a: Point,
    b: Point,
    radius: f64,
    net: Option<usize>,
    kind: Beside,
    track: Option<u32>,
}

/// What is met first when looking in a direction.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Seen {
    pub distance: f64,
    pub net: Option<usize>,
    pub kind: Beside,
    /// Index into the tracks, if it is one.
    pub track: Option<usize>,
}

/// Edges of all copper of one layer, sorted into squares.
#[derive(Debug, Clone)]
pub struct Edges {
    origin: Point,
    columns: usize,
    rows: usize,
    all: Vec<Edge>,
    squares: Vec<Vec<u32>>,
}

const SQUARE: f64 = 1.0;

impl Edges {
    pub fn new(bounds: Bounds) -> Self {
        let cells = |size: f64| (size / SQUARE).ceil() as usize + 1;
        let (columns, rows) = (cells(bounds.max.x - bounds.min.x), cells(bounds.max.y - bounds.min.y));
        Self { origin: bounds.min, columns, rows, all: Vec::new(), squares: vec![Vec::new(); columns * rows] }
    }

    fn squares(&self, a: Point, b: Point, margin: f64) -> impl Iterator<Item = usize> + use<> {
        let index = |v: f64, start: f64, most: usize| ((v - start) / SQUARE).clamp(0.0, most as f64 - 1.0) as usize;
        let (left, right) = (a.x.min(b.x) - margin, a.x.max(b.x) + margin);
        let (top, bottom) = (a.y.min(b.y) - margin, a.y.max(b.y) + margin);
        let columns = index(left, self.origin.x, self.columns)..=index(right, self.origin.x, self.columns);
        let rows = index(top, self.origin.y, self.rows)..=index(bottom, self.origin.y, self.rows);
        let width = self.columns;
        rows.flat_map(move |row| columns.clone().map(move |column| row * width + column))
    }

    pub fn add(&mut self, shape: &Shape, net: Option<usize>, kind: Beside, track: Option<usize>) {
        let points = shape.points();
        let mut add = |a: Point, b: Point| {
            let index = self.all.len() as u32;
            for square in self.squares(a, b, shape.radius()) {
                self.squares[square].push(index);
            }
            self.all.push(Edge { a, b, radius: shape.radius(), net, kind, track: track.map(|track| track as u32) });
        };
        if points.len() == 1 {
            add(points[0], points[0]);
        }
        points.windows(2).for_each(|pair| add(pair[0], pair[1]));
        if shape.is_filled() && points.len() > 2 {
            add(points[points.len() - 1], points[0]);
        }
    }

    /// Tracks whose middle passes a point within a distance: index, the nearest point of the middle, and its direction there.
    pub fn tracks_near(&self, at: Point, reach: f64) -> Vec<(usize, Point, Point)> {
        let mut found: Vec<(usize, Point, Point)> = Vec::new();
        for square in self.squares(at, at, reach) {
            for edge in self.squares[square].iter().map(|index| &self.all[*index as usize]) {
                let Some(track) = edge.track.map(|track| track as usize) else { continue };
                let (x, y) = (edge.b.x - edge.a.x, edge.b.y - edge.a.y);
                let length = x.hypot(y);
                if length == 0.0 {
                    continue;
                }
                let along = ((at.x - edge.a.x) * x + (at.y - edge.a.y) * y) / (length * length);
                let foot = Point::new(edge.a.x + along * x, edge.a.y + along * y);
                // only where it really runs beside the point
                if !(0.0..=1.0).contains(&along) || foot.distance(at) > reach {
                    continue;
                }
                let direction = Point::new(x / length, y / length);
                match found.iter_mut().find(|(known, ..)| *known == track) {
                    Some(known) if known.1.distance(at) <= foot.distance(at) => {}
                    Some(known) => *known = (track, foot, direction),
                    None => found.push((track, foot, direction)),
                }
            }
        }
        found
    }

    /// The first copper of another net when looking from a point in a direction (of length 1).
    pub fn look(&self, from: Point, direction: Point, reach: f64, own: Option<usize>) -> Option<Seen> {
        let to = Point::new(from.x + direction.x * reach, from.y + direction.y * reach);
        let mut best: Option<Seen> = None;
        for square in self.squares(from, to, 0.0) {
            for edge in self.squares[square].iter().map(|index| &self.all[*index as usize]) {
                if edge.net == own && own.is_some() {
                    continue;
                }
                if let Some(distance) = edge.hit(from, direction)
                    && distance <= reach
                    && best.is_none_or(|best| distance < best.distance)
                {
                    best = Some(Seen { distance, net: edge.net, kind: edge.kind, track: edge.track.map(|track| track as usize) });
                }
            }
        }
        best
    }
}

impl Edge {
    /// Where a ray meets the edge. The round ends of a pen are only met where the ray passes the line itself or its end point.
    fn hit(&self, from: Point, direction: Point) -> Option<f64> {
        let (ex, ey) = (self.b.x - self.a.x, self.b.y - self.a.y);
        let (ax, ay) = (self.a.x - from.x, self.a.y - from.y);
        let turn = direction.x * ey - direction.y * ex;
        let length = ex.hypot(ey);
        if turn.abs() > 1e-3 * length && length > 0.0 {
            let ahead = (ax * ey - ay * ex) / turn;
            let along = (ax * direction.y - ay * direction.x) / turn;
            let margin = self.radius / length;
            if (-margin..=1.0 + margin).contains(&along) {
                let distance = ahead - self.radius * length / turn.abs();
                return (distance > 0.0).then_some(distance);
            }
            return None;
        }
        // a disc, or an edge that points towards us: the nearer end counts
        let end = |x: f64, y: f64| {
            let (ahead, aside) = (x * direction.x + y * direction.y, (x * direction.y - y * direction.x).abs());
            (aside <= self.radius).then(|| ahead - (self.radius * self.radius - aside * aside).sqrt()).filter(|d| *d > 0.0)
        };
        [end(ax, ay), end(ax + ex, ay + ey)].into_iter().flatten().min_by(f64::total_cmp)
    }
}
