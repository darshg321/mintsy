//! Networks of conductances with very many nodes: solved exactly, by Cholesky's method with nested dissection. A network drawn
//! on a board can be cut in two along a line that crosses few of its links; the nodes on the cut come last, and so on for both
//! halves (George 1973). The factors stay small that way, and further right sides cost almost nothing.

/// Links between nodes that have a place in the plane.
#[derive(Debug, Clone, Default)]
pub struct Links {
    /// Where the nodes are; only used to order them well.
    pub places: Vec<(f64, f64)>,
    /// Two nodes and the conductance between them.
    pub links: Vec<(u32, u32, f64)>,
}

/// Neighbours of every node, one after the other.
struct Neighbours {
    starts: Vec<usize>,
    others: Vec<(u32, f64)>,
}

impl Neighbours {
    fn new(links: &Links) -> Self {
        let mut starts = vec![0; links.places.len() + 1];
        for (a, b, _) in &links.links {
            starts[*a as usize + 1] += 1;
            starts[*b as usize + 1] += 1;
        }
        for node in 1..starts.len() {
            starts[node] += starts[node - 1];
        }
        let mut next = starts.clone();
        let mut others = vec![(0, 0.0); links.links.len() * 2];
        for (a, b, conductance) in &links.links {
            for (from, to) in [(*a, *b), (*b, *a)] {
                others[next[from as usize]] = (to, *conductance);
                next[from as usize] += 1;
            }
        }
        Self { starts, others }
    }

    fn of(&self, node: usize) -> &[(u32, f64)] {
        &self.others[self.starts[node]..self.starts[node + 1]]
    }
}

/// A solved network with one node held at zero.
#[derive(Debug, Clone)]
pub struct Factor {
    /// Row of each node, `NONE` for the one at zero and for nodes that are not connected to it.
    rows: Vec<u32>,
    /// Lower triangle by columns; the first entry of a column is its diagonal.
    starts: Vec<usize>,
    below: Vec<(u32, f64)>,
    ground: usize,
}

const NONE: u32 = u32::MAX;

impl Links {
    /// Holds a node at zero and solves. Parts of the network without a connection to it are left out.
    pub fn factor(&self, ground: usize) -> Factor {
        let neighbours = Neighbours::new(self);
        let count = self.places.len();
        let mut reached = vec![false; count];
        reached[ground] = true;
        let mut stack = vec![ground];
        let mut nodes = Vec::new();
        while let Some(node) = stack.pop() {
            for (other, conductance) in neighbours.of(node) {
                if *conductance > 0.0 && !std::mem::replace(&mut reached[*other as usize], true) {
                    stack.push(*other as usize);
                    nodes.push(*other);
                }
            }
        }
        nodes.sort_unstable();
        let mut order = Vec::with_capacity(nodes.len());
        let mut side = vec![0_u32; count];
        dissect(nodes, &self.places, &neighbours, &mut side, &mut 0, &mut order);
        let mut rows = vec![NONE; count];
        for (row, node) in order.iter().enumerate() {
            rows[*node as usize] = row as u32;
        }
        let (starts, below) = cholesky(&order, &rows, &neighbours);
        Factor { rows, starts, below, ground }
    }
}

/// Orders the nodes: one half, the other half, then those that join them.
fn dissect(
    mut nodes: Vec<u32>,
    places: &[(f64, f64)],
    neighbours: &Neighbours,
    side: &mut [u32],
    mark: &mut u32,
    order: &mut Vec<u32>,
) {
    const SMALL: usize = 24;
    if nodes.len() <= SMALL {
        order.extend(nodes);
        return;
    }
    let range = |pick: fn(&(f64, f64)) -> f64| {
        let values = nodes.iter().map(|node| pick(&places[*node as usize]));
        let (low, high) = values.fold((f64::INFINITY, f64::NEG_INFINITY), |(low, high), v| (low.min(v), high.max(v)));
        high - low
    };
    let wide = range(|p| p.0) >= range(|p| p.1);
    let key = |node: &u32| if wide { places[*node as usize] } else { (places[*node as usize].1, places[*node as usize].0) };
    let half = nodes.len() / 2;
    nodes.select_nth_unstable_by(half, |a, b| {
        let (first, second) = (key(a), key(b));
        first.0.total_cmp(&second.0).then(first.1.total_cmp(&second.1)).then(a.cmp(b))
    });
    let second = nodes.split_off(half);
    *mark += 1;
    let other_side = *mark;
    for node in &second {
        side[*node as usize] = other_side;
    }
    let (cut, first): (Vec<u32>, Vec<u32>) = nodes
        .into_iter()
        .partition(|node| neighbours.of(*node as usize).iter().any(|(other, _)| side[*other as usize] == other_side));
    if first.is_empty() {
        // everything touches everything: no order is better than another
        order.extend(second);
        order.extend(cut);
        return;
    }
    dissect(first, places, neighbours, side, mark, order);
    dissect(second, places, neighbours, side, mark, order);
    order.extend(cut);
}

/// Columns that are taken together where that is possible.
const RUN: usize = 4;

/// The factor by columns, row by row upwards from the elimination tree (Davis, Direct Methods for Sparse Linear Systems, 4.7).
fn cholesky(order: &[u32], rows: &[u32], neighbours: &Neighbours) -> (Vec<usize>, Vec<(u32, f64)>) {
    let size = order.len();
    let mut parent = vec![NONE; size];
    let mut ancestor = vec![NONE; size];
    let before = |row: usize| {
        let row_of = |(other, conductance): &(u32, f64)| (rows[*other as usize], *conductance);
        neighbours
            .of(order[row] as usize)
            .iter()
            .map(row_of)
            .filter(move |(column, _)| *column != NONE && (*column as usize) < row)
    };
    for row in 0..size {
        for (column, _) in before(row) {
            let mut at = column;
            while at != NONE && at as usize != row {
                let next = std::mem::replace(&mut ancestor[at as usize], row as u32);
                if next == NONE {
                    parent[at as usize] = row as u32;
                }
                at = next;
            }
        }
    }
    // the columns with an entry in a row are found by climbing the tree from the entries of the matrix
    let mut seen = vec![NONE; size];
    let mut path = Vec::new();
    let mut pattern = |row: usize, pass: u32, found: &mut Vec<u32>, parent: &[u32]| {
        // a mark for each row and pass
        let mark = 2 * row as u32 + pass;
        found.clear();
        seen[row] = mark;
        for (column, _) in before(row) {
            let mut at = column;
            path.clear();
            while at != NONE && seen[at as usize] != mark {
                seen[at as usize] = mark;
                path.push(at);
                at = parent[at as usize];
            }
            found.extend(path.iter().rev());
        }
        // the order of the rows is an order of the tree as well: children come before their parents
        found.sort_unstable();
    };
    let mut starts = vec![0_usize; size + 1];
    let mut found = Vec::new();
    for row in 0..size {
        pattern(row, 0, &mut found, &parent);
        for column in &found {
            starts[*column as usize + 1] += 1;
        }
        starts[row + 1] += 1;
    }
    for column in 0..size {
        starts[column + 1] += starts[column];
    }
    // columns that follow each other and have the same rows below them: most of the work is in long runs of these
    let count = |column: usize| starts[column + 1] - starts[column];
    let goes_on: Vec<bool> =
        (0..size).map(|column| parent[column] as usize == column + 1 && count(column) == count(column + 1) + 1).collect();
    let mut next = starts.clone();
    let mut below = vec![(0_u32, 0.0_f64); starts[size]];
    let mut line = vec![0.0; size];
    for row in 0..size {
        let mut diagonal: f64 = neighbours.of(order[row] as usize).iter().map(|(_, conductance)| conductance).sum();
        pattern(row, 1, &mut found, &parent);
        for (column, conductance) in before(row) {
            line[column as usize] -= conductance;
        }
        let mut rest = found.as_slice();
        while let Some(first) = rest.first() {
            let first = *first as usize;
            // whoever has an entry in the first of such columns has one in all of them
            let is_run = rest.len() >= RUN && goes_on[first..first + RUN - 1].iter().all(|goes_on| *goes_on);
            let mut values = [0.0; RUN];
            let taken = if is_run { RUN } else { 1 };
            for (at, value) in values[..taken].iter_mut().enumerate() {
                let column = first + at;
                let entries = &below[starts[column]..next[column]];
                *value = line[column] / entries[0].1;
                line[column] = 0.0;
                diagonal -= *value * *value;
                let near = if is_run { RUN - at } else { entries.len() };
                for (other, factor) in &entries[1..near] {
                    line[*other as usize] -= factor * *value;
                }
            }
            if is_run {
                let [a, b, c, d]: [&[(u32, f64)]; RUN] =
                    std::array::from_fn(|at| &below[starts[first + at] + RUN - at..next[first + at]]);
                for (((a, b), c), d) in a.iter().zip(b).zip(c).zip(d) {
                    let cell = &mut line[d.0 as usize];
                    *cell = *cell - a.1 * values[0] - b.1 * values[1] - c.1 * values[2] - d.1 * values[3];
                }
            }
            for (at, value) in values[..taken].iter().enumerate() {
                below[next[first + at]] = (row as u32, *value);
                next[first + at] += 1;
            }
            rest = &rest[taken..];
        }
        below[next[row]] = (row as u32, diagonal.max(f64::MIN_POSITIVE).sqrt());
        next[row] += 1;
    }
    (starts, below)
}

impl Factor {
    /// Whether a node has a connection to the one at zero.
    pub fn reaches(&self, node: usize) -> bool {
        node == self.ground || self.rows[node] != NONE
    }

    /// Voltages of all nodes for currents flowing into some of them, and out of the node at zero.
    pub fn solve(&self, currents: &[(usize, f64)]) -> Vec<f64> {
        let size = self.starts.len() - 1;
        let mut x = vec![0.0; size];
        for (node, amps) in currents {
            if let Some(cell) = x.get_mut(self.rows[*node] as usize) {
                *cell += amps;
            }
        }
        self.forward(&mut x);
        for column in (0..size).rev() {
            let entries = &self.below[self.starts[column]..self.starts[column + 1]];
            let sum: f64 = entries[1..].iter().map(|(row, factor)| factor * x[*row as usize]).sum();
            x[column] = (x[column] - sum) / entries[0].1;
        }
        self.rows.iter().map(|row| x.get(*row as usize).copied().unwrap_or(0.0)).collect()
    }

    /// The first half of `solve`, for the rows in their order.
    fn forward(&self, x: &mut [f64]) {
        for column in 0..x.len() {
            if x[column] != 0.0 {
                let entries = &self.below[self.starts[column]..self.starts[column + 1]];
                let value = x[column] / entries[0].1;
                x[column] = value;
                entries[1..].iter().for_each(|(row, factor)| x[*row as usize] -= factor * value);
            }
        }
    }

    /// Voltages at some nodes for an ampere into each of them in turn: entry (i, j) is that at the first one for a current into the other.
    ///
    /// The inverse is the product of two triangles, so an entry is that of two columns of one of them. Those are almost empty, and
    /// the second half of `solve`, which goes through everything, is not needed.
    pub fn between(&self, nodes: &[usize]) -> Vec<Vec<f64>> {
        let mut x = vec![0.0; self.starts.len() - 1];
        let mut volts = vec![vec![0.0; nodes.len()]; nodes.len()];
        let mut columns: Vec<Vec<(usize, f64)>> = Vec::with_capacity(nodes.len());
        for (at, node) in nodes.iter().enumerate() {
            x.fill(0.0);
            if let Some(cell) = x.get_mut(self.rows[*node] as usize) {
                *cell = 1.0;
            }
            self.forward(&mut x);
            columns.push(x.iter().copied().enumerate().filter(|(_, value)| *value != 0.0).collect());
            for (other, column) in columns.iter().enumerate() {
                let product = column.iter().map(|(row, value)| value * x[*row]).sum();
                (volts[at][other], volts[other][at]) = (product, product);
            }
        }
        volts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A square grid of 1 S links.
    fn grid(side: usize) -> Links {
        let node = |x: usize, y: usize| (y * side + x) as u32;
        let mut links = Links::default();
        for y in 0..side {
            for x in 0..side {
                links.places.push((x as f64, y as f64));
                if x + 1 < side {
                    links.links.push((node(x, y), node(x + 1, y), 1.0));
                }
                if y + 1 < side {
                    links.links.push((node(x, y), node(x, y + 1), 1.0));
                }
            }
        }
        links
    }

    #[test]
    fn neighbours_in_an_endless_grid_of_resistors() {
        // known since van der Pol: half an ohm between neighbours, 2/π across a square
        let links = grid(161);
        let middle = 80 * 161 + 80;
        let factor = links.factor(middle);
        let volts = |node: usize| factor.solve(&[(node, 1.0)])[node];
        // the same for some nodes at once, one of them that at zero
        let nodes = [middle + 1, middle, middle + 162, 0];
        let between = factor.between(&nodes);
        for (column, into) in nodes.iter().enumerate() {
            let all = factor.solve(&[(*into, 1.0)]);
            assert!(nodes.iter().zip(&between).all(|(at, row)| (row[column] - all[*at]).abs() < 1e-12));
        }
        assert!((volts(middle + 1) - 0.5).abs() < 2e-4, "{}", volts(middle + 1));
        assert!((volts(middle + 162) - 2.0 / std::f64::consts::PI).abs() < 5e-4);
    }

    #[test]
    fn what_is_not_connected_is_left_out() {
        let mut links = grid(3);
        links.places.extend([(9.0, 9.0), (10.0, 9.0)]);
        links.links.push((9, 10, 1.0));
        let factor = links.factor(0);
        assert!(factor.reaches(8) && !factor.reaches(9));
        let volts = factor.solve(&[(8, 1.0), (9, 1.0)]);
        // corner to corner of a grid of 3 x 3: 3/2 Ω
        assert!((volts[8] - 1.5).abs() < 1e-12 && volts[9] == 0.0, "{volts:?}");
    }
}
