//! Filled areas of a net cut into squares, small at the edges and around pads, large in between, as finite elements of first order.
//! Where a large square has small neighbours it is cut into triangles around its middle, so that no node hangs in the air. For
//! resistance such elements are the same as a net of resistors between their corners (Duffin 1959): the conductance along an
//! edge of a triangle is half the cotangent of the angle opposite to it.
use crate::copper::{Copper, Raster, Touch};
use kicad::layout::{NetId, Point};

/// A square of copper.
#[derive(Debug, Clone, Copy)]
pub struct Tile {
    /// Its middle.
    pub at: Point,
    pub size_mm: f64,
    pub layer: usize,
    /// Around the square, from the corner with the smallest coordinates along x first.
    pub corners: [End; 4],
}

/// What a link runs between.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum End {
    Joint(u32),
    /// A node of the mesh.
    Point(u32),
}

/// Copper between two ends, as its width over its length.
#[derive(Debug, Clone, Copy)]
pub struct Link {
    pub ends: (End, End),
    pub layer: usize,
    pub width_per_length: f64,
    /// Middle of the square it stands for. Whatever weighs a link must be the same for all links of a square: some of them are negative, and only
    /// together they are a piece of copper.
    pub at: Point,
}

#[derive(Debug, Clone, Default)]
pub struct Mesh {
    pub tiles: Vec<Tile>,
    pub points: Vec<Point>,
    pub links: Vec<Link>,
}

/// Largest square, in cells of the raster.
const LARGEST: usize = 32;
/// In a net with more cells than this the outlines are drawn with coarser steps, except near its pads: a ground over a whole board is wide
/// everywhere else that matters.
const MANY: usize = 200_000;
const AROUND_PADS_MM: f64 = 0.8;
/// Copper that is not there.
const NOTHING: u32 = u32::MAX;
const FREE: u32 = u32::MAX - 1;
/// Cells with a number belong to that joint.
/// Width over length of two pieces that lie on each other.
const TOGETHER: f64 = 1e5;

/// A part of the raster.
struct Window {
    left: usize,
    top: usize,
    columns: usize,
    rows: usize,
    owners: Vec<u32>,
}

impl Mesh {
    pub fn new(copper: &Copper, net: NetId, touching: &[Touch]) -> Self {
        let mut mesh = Self::default();
        let raster = &copper.raster;
        let block = match raster.count(net) {
            count if count > 4 * MANY => 4,
            count if count > MANY => 2,
            _ => 1,
        };
        for layer in 0..copper.raster.layers.len() {
            let areas = copper.nets[net].areas.iter().filter(|area| copper.areas[**area].layer == layer);
            let bounds = areas.map(|area| copper.areas[*area].shape.bounds).reduce(kicad::layout::Bounds::joined);
            let Some(bounds) = bounds else { continue };
            let (Some(first), Some(last)) = (raster.place(bounds.min), raster.place(bounds.max)) else { continue };
            // one cell around it, which the raster always has
            let (left, top) = (first.0.saturating_sub(1), first.1.saturating_sub(1));
            let (columns, rows) = ((last.0 + 2).min(raster.columns) - left, (last.1 + 2).min(raster.rows) - top);
            let own = (net + 1) as crate::copper::Cell;
            let cells = (0..rows).flat_map(|row| (0..columns).map(move |column| (top + row) * raster.columns + left + column));
            let owners = cells.map(|cell| if raster.layers[layer][cell] == own { FREE } else { NOTHING }).collect();
            let mut window = Window { left, top, columns, rows, owners };
            let here = touching.iter().filter(|touch| copper.areas[touch.area].layer == layer);
            mesh.claim(&mut window, raster, layer, here);
            window.snap(block, (AROUND_PADS_MM / raster.pitch) as u16);
            let squares = window.squares();
            mesh.elements(&window, raster, layer, &squares);
        }
        mesh
    }

    /// Gives the cells under pads, vias and the ends of tracks to their joints.
    fn claim<'t>(&mut self, window: &mut Window, raster: &Raster, layer: usize, touching: impl Iterator<Item = &'t Touch>) {
        for touch in touching {
            let mine = touch.joint as u32;
            let (mut any, mut others) = (false, Vec::new());
            raster.cells_of(&touch.shape, |column, row| {
                let Some(owner) = window.owner(column, row) else { return };
                match *owner {
                    FREE => {
                        *owner = mine;
                        any = true;
                    }
                    NOTHING => {}
                    other if other == mine => any = true,
                    other => others.push(other),
                }
            });
            if !any && others.is_empty() {
                // smaller than a cell, or only its edge touches: the nearest cell
                let (low, high) = (touch.shape.bounds.min, touch.shape.bounds.max);
                let middle = Point::new(f64::midpoint(low.x, high.x), f64::midpoint(low.y, high.y));
                if let Some((column, row)) = raster.place(middle).and_then(|place| window.nearest(place)) {
                    match window.owner(column, row) {
                        Some(owner) if *owner == FREE => *owner = mine,
                        Some(owner) => others.push(*owner),
                        None => {}
                    }
                }
            }
            others.sort_unstable();
            others.dedup();
            let together = |other: &u32| Link {
                ends: (End::Joint(*other), End::Joint(mine)),
                layer,
                width_per_length: TOGETHER,
                at: touch.shape.points()[0],
            };
            self.links.extend(others.iter().map(together));
        }
    }

    /// Nodes at the corners of the squares, and the links that stand for the squares.
    fn elements(&mut self, window: &Window, raster: &Raster, layer: usize, squares: &[Square]) {
        let wide = window.columns + 1;
        let mut nodes: Vec<Option<End>> = vec![None; wide * (window.rows + 1)];
        // a corner belongs to a pad if at least half of the copper around it does: so the steps of a round pad are cut off
        let around = |corner: usize| {
            let (column, row) = (corner % wide, corner / wide);
            let cells = [(1, 1), (0, 1), (1, 0), (0, 0)].map(|(x, y)| Some((column.checked_sub(x)?, row.checked_sub(y)?)));
            let inside = cells.into_iter().flatten().filter(|(column, row)| *column < window.columns && *row < window.rows);
            inside.map(|(column, row)| window.owners[row * window.columns + column]).filter(|owner| *owner != NOTHING)
        };
        let corners_of = |cell: usize| {
            let corner = cell / window.columns * wide + cell % window.columns;
            [corner, corner + 1, corner + wide, corner + wide + 1]
        };
        let claimed: Vec<(usize, u32)> =
            window.owners.iter().copied().enumerate().filter(|(_, owner)| *owner < FREE).collect();
        for corner in claimed.iter().flat_map(|(cell, _)| corners_of(*cell)) {
            let copper = around(corner).count();
            let owner = around(corner)
                .filter(|owner| *owner < FREE)
                .max_by_key(|owner| (around(corner).filter(|o| o == owner).count(), u32::MAX - owner));
            nodes[corner] = owner.filter(|owner| 2 * around(corner).filter(|o| o == owner).count() >= copper).map(End::Joint);
        }
        for (cell, owner) in &claimed {
            let corners = corners_of(*cell);
            // a contact of a single cell
            if !corners.iter().any(|at| nodes[*at] == Some(End::Joint(*owner))) {
                for at in corners {
                    nodes[at] = Some(End::Joint(*owner));
                }
            }
        }
        let place = |column: f64, row: f64| {
            Point::new(
                raster.origin.x + (window.left as f64 + column) * raster.pitch,
                raster.origin.y + (window.top as f64 + row) * raster.pitch,
            )
        };
        for square in squares {
            for (column, row) in square.corners() {
                nodes[row * wide + column].get_or_insert_with(|| {
                    self.points.push(place(column as f64, row as f64));
                    End::Point(self.points.len() as u32 - 1)
                });
            }
        }
        for square in squares {
            let around = square.corners().map(|(column, row)| nodes[row * wide + column].unwrap_or(End::Point(0)));
            let half = square.size as f64 / 2.0;
            let at = place(square.column as f64 + half, square.row as f64 + half);
            self.tiles.push(Tile { at, size_mm: square.size as f64 * raster.pitch, layer, corners: around });
            // nodes of smaller neighbours on the sides, with their distance from the corner
            let corners = square.corners();
            let mut ring: Vec<(End, usize, usize)> = Vec::new();
            for side in 0..4 {
                let (from, to) = (corners[side], corners[(side + 1) % 4]);
                // one of both stays the same along a side
                let step = |a: usize, b: usize, at: usize| if a <= b { a + at.min(b - a) } else { a - at };
                let on_side = (0..square.size).filter_map(|at| {
                    let node = nodes[step(from.1, to.1, at) * wide + step(from.0, to.0, at)]?;
                    Some((node, side, at))
                });
                ring.extend(on_side);
            }
            let mut link = |a: End, b: End, width_per_length: f64| {
                if a != b && width_per_length != 0.0 {
                    self.links.push(Link { ends: (a, b), layer, width_per_length, at });
                }
            };
            if ring.len() == 4 {
                (0..4).for_each(|side| link(around[side], around[(side + 1) % 4], 0.5));
                continue;
            }
            self.points.push(at);
            let middle = End::Point(self.points.len() as u32 - 1);
            for (index, (node, side, from)) in ring.iter().enumerate() {
                let (next, other_side, to) = ring[(index + 1) % ring.len()];
                let to = if other_side == *side { to } else { square.size };
                // a triangle with its top in the middle of the square and its foot on the side
                let (from, to) = (*from as f64 - half, to as f64 - half);
                let (first, second) = (Point::new(from, half), Point::new(to, half));
                let cross = half * (to - from);
                let cotangent = |a: Point, b: Point| (a.x * b.x + a.y * b.y) / cross;
                let less = |a: Point, b: Point| Point::new(a.x - b.x, a.y - b.y);
                let origin = Point::new(0.0, 0.0);
                link(*node, next, cotangent(first, second) / 2.0);
                link(middle, *node, cotangent(less(origin, second), less(first, second)) / 2.0);
                link(middle, next, cotangent(less(origin, first), less(second, first)) / 2.0);
            }
        }
    }
}

/// Free cells that are taken together.
#[derive(Debug, Clone, Copy)]
struct Square {
    column: usize,
    row: usize,
    size: usize,
}

impl Square {
    fn corners(&self) -> [(usize, usize); 4] {
        let (left, top, right, bottom) = (self.column, self.row, self.column + self.size, self.row + self.size);
        [(left, top), (right, top), (right, bottom), (left, bottom)]
    }
}

impl Window {
    fn owner(&mut self, column: usize, row: usize) -> Option<&mut u32> {
        let (column, row) = (column.checked_sub(self.left)?, row.checked_sub(self.top)?);
        if column >= self.columns || row >= self.rows {
            return None;
        }
        self.owners.get_mut(row * self.columns + column)
    }

    /// The nearest cell with copper within a few cells.
    fn nearest(&mut self, (column, row): (usize, usize)) -> Option<(usize, usize)> {
        const REACH: usize = 6;
        let mut best = None;
        for y in row.saturating_sub(REACH)..=row + REACH {
            for x in column.saturating_sub(REACH)..=column + REACH {
                let far = x.abs_diff(column).pow(2) + y.abs_diff(row).pow(2);
                if self.owner(x, y).is_some_and(|owner| *owner != NOTHING) && best.is_none_or(|(least, _)| far < least) {
                    best = Some((far, (x, y)));
                }
            }
        }
        best.map(|(_, place)| place)
    }

    /// Makes blocks of cells all copper or all empty, by the majority, unless a pad is within so many cells.
    fn snap(&mut self, size: usize, near: u16) {
        if size < 2 {
            return;
        }
        let pads = self.distances(|owner| owner < FREE);
        // the border stays empty
        for row in (size..self.rows.saturating_sub(size)).step_by(size) {
            for column in (size..self.columns.saturating_sub(size)).step_by(size) {
                if pads[row * self.columns + column] < near + size as u16 {
                    continue;
                }
                let lines = (row..row + size).map(|line| line * self.columns + column);
                let copper =
                    lines.clone().flat_map(|start| start..start + size).filter(|cell| self.owners[*cell] == FREE).count();
                let owner = if 2 * copper >= size * size { FREE } else { NOTHING };
                lines.for_each(|start| self.owners[start..start + size].fill(owner));
            }
        }
    }

    /// Covers the free cells with squares, the larger the farther from any edge.
    fn squares(&self) -> Vec<Square> {
        // voltages change fast around a pad and little along an edge: there it is enough that the square fits
        let pads = self.distances(|owner| owner < FREE);
        let is_free = |column: usize, row: usize, size: usize| {
            (row..row + size).all(|line| self.owners[line * self.columns + column..][..size].iter().all(|owner| *owner == FREE))
        };
        let mut taken = vec![false; self.owners.len()];
        // the cells under pads count as well: not all of their corners belong to the pad
        let claimed = self.owners.iter().enumerate().filter(|(_, owner)| **owner < FREE);
        let mut squares: Vec<Square> =
            claimed.map(|(at, _)| Square { column: at % self.columns, row: at / self.columns, size: 1 }).collect();
        let mut size = LARGEST;
        while size >= 1 {
            for row in (0..(self.rows + 1).saturating_sub(size)).step_by(size) {
                for column in (0..(self.columns + 1).saturating_sub(size)).step_by(size) {
                    let middle = (row + size / 2) * self.columns + column + size / 2;
                    if taken[middle] || (pads[middle] as usize) < size || !is_free(column, row, size) {
                        continue;
                    }
                    (row..row + size).for_each(|line| taken[line * self.columns + column..][..size].fill(true));
                    squares.push(Square { column, row, size });
                }
            }
            size /= 2;
        }
        squares
    }

    /// Steps from each cell to the next one of a kind, counting diagonal steps as one. The cells at the border are always empty.
    fn distances(&self, is_end: impl Fn(u32) -> bool) -> Vec<u16> {
        let (columns, rows) = (self.columns, self.rows);
        let mut steps: Vec<u16> = self.owners.iter().map(|owner| if is_end(*owner) { 0 } else { u16::MAX - 1 }).collect();
        for row in 1..rows.saturating_sub(1) {
            for at in row * columns + 1..(row + 1) * columns - 1 {
                let least = steps[at - 1].min(steps[at - columns]).min(steps[at - columns - 1]).min(steps[at - columns + 1]);
                steps[at] = steps[at].min(least.saturating_add(1));
            }
        }
        for row in (1..rows.saturating_sub(1)).rev() {
            for at in (row * columns + 1..(row + 1) * columns - 1).rev() {
                let least = steps[at + 1].min(steps[at + columns]).min(steps[at + columns + 1]).min(steps[at + columns - 1]);
                steps[at] = steps[at].min(least.saturating_add(1));
            }
        }
        steps
    }
}
