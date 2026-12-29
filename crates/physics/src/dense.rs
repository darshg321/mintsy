//! Small dense matrices.

#[derive(Debug, Clone)]
pub struct Matrix {
    size: usize,
    cells: Vec<f64>,
}

impl Matrix {
    pub fn new(size: usize) -> Self {
        Self { size, cells: vec![0.0; size * size] }
    }

    pub fn row(&self, row: usize) -> &[f64] {
        &self.cells[row * self.size..(row + 1) * self.size]
    }

    pub fn row_mut(&mut self, row: usize) -> &mut [f64] {
        &mut self.cells[row * self.size..(row + 1) * self.size]
    }

    #[must_use]
    pub fn scaled(mut self, factor: f64) -> Self {
        self.cells.iter_mut().for_each(|cell| *cell *= factor);
        self
    }

    #[must_use]
    pub fn minus(mut self, other: &Self) -> Self {
        self.cells.iter_mut().zip(&other.cells).for_each(|(cell, other)| *cell -= other);
        self
    }

    pub fn inverse(self) -> Option<Self> {
        let size = self.size;
        let unit = |one: usize| (0..size).map(|row| f64::from(u8::from(row == one))).collect();
        let mut columns: Vec<Vec<f64>> = (0..size).map(unit).collect();
        self.solve(&mut columns)?;
        let mut inverse = Self::new(size);
        for (column, values) in columns.iter().enumerate() {
            for (row, value) in values.iter().enumerate() {
                inverse.row_mut(row)[column] = *value;
            }
        }
        Some(inverse)
    }

    /// Solves for every right side in place, by elimination with the largest pivot of the column. `None` if singular.
    pub fn solve(mut self, sides: &mut [Vec<f64>]) -> Option<()> {
        /// Rows that are taken off together: the others are read and written once for all of them.
        const BLOCK: usize = 4;
        let size = self.size;
        for start in (0..size).step_by(BLOCK) {
            let end = (start + BLOCK).min(size);
            for pivot in start..end {
                let column = self.cells[pivot * size + pivot..].iter().step_by(size).map(|cell| cell.abs());
                let (best, _) = column.enumerate().max_by(|a, b| a.1.total_cmp(&b.1))?;
                let best = pivot + best;
                if best != pivot {
                    let (above, below) = self.cells.split_at_mut(best * size);
                    above[pivot * size..][..size].swap_with_slice(&mut below[..size]);
                    for side in sides.iter_mut() {
                        side.swap(best, pivot);
                    }
                }
                let mut head = [0.0; BLOCK];
                head[..end - start].copy_from_slice(&self.row(pivot)[start..end]);
                let divisor = head[pivot - start];
                if divisor == 0.0 || !divisor.is_finite() {
                    return None;
                }
                for row in self.cells[(pivot + 1) * size..].chunks_exact_mut(size) {
                    let factor = row[pivot] / divisor;
                    row[pivot] = factor;
                    for column in pivot + 1..end {
                        row[column] -= factor * head[column - start];
                    }
                }
            }
            for row in start + 1..end {
                for up in start..row {
                    let (above, below) = self.cells.split_at_mut(row * size);
                    let factor = below[up];
                    take_off(&mut below[end..size], [(factor, &above[up * size + end..][..size - end])]);
                }
            }
            let (above, below) = self.cells.split_at_mut(end * size);
            if end - start == BLOCK {
                let up: [&[f64]; BLOCK] = std::array::from_fn(|k| &above[(start + k) * size + end..][..size - end]);
                for row in below.chunks_exact_mut(size) {
                    let (factors, rest) = row.split_at_mut(end);
                    take_off(rest, std::array::from_fn::<_, BLOCK, _>(|k| (factors[start + k], up[k])));
                }
            }
        }
        for side in sides {
            for row in 0..size {
                let done: f64 = self.row(row)[..row].iter().zip(&side[..row]).map(|(a, x)| a * x).sum();
                side[row] -= done;
            }
            for row in (0..size).rev() {
                let rest: f64 = self.row(row)[row + 1..].iter().zip(&side[row + 1..]).map(|(a, x)| a * x).sum();
                side[row] = (side[row] - rest) / self.row(row)[row];
            }
        }
        Some(())
    }
}

/// A row minus the sum of others, each with its factor.
fn take_off<const COUNT: usize>(row: &mut [f64], others: [(f64, &[f64]); COUNT]) {
    // slices of a length that the compiler sees, so that it checks no bounds in the loop
    let others = others.map(|(factor, other)| (factor, &other[..row.len()]));
    for (column, cell) in row.iter_mut().enumerate() {
        let mut sum = 0.0;
        for (factor, other) in &others {
            sum += factor * other[column];
        }
        *cell -= sum;
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn systems_of_all_sizes_are_solved() {
        for size in [1, 3, 4, 7, 42] {
            // without a pattern, and nothing on the diagonal so that rows change places
            let cell = |row: usize, column: usize| {
                let seed = ((row * 7919 + column * 104_729 + 13) % 1009) as f64 / 1009.0;
                if row == column && size > 1 { 0.0 } else { seed - 0.4 }
            };
            let mut matrix = Matrix::new(size);
            let truth: Vec<f64> = (0..size).map(|i| 1.0 + i as f64 * 0.3).collect();
            let mut side = vec![0.0; size];
            for (row, side) in side.iter_mut().enumerate() {
                for (column, truth) in truth.iter().enumerate() {
                    matrix.row_mut(row)[column] = cell(row, column);
                    *side += cell(row, column) * truth;
                }
            }
            let mut sides = [side.clone(), side];
            matrix.solve(&mut sides).unwrap();
            for side in &sides {
                assert!(side.iter().zip(&truth).all(|(found, truth)| (found - truth).abs() < 1e-8), "{size}: {side:?}");
            }
        }
        assert!(Matrix::new(5).solve(&mut [vec![1.0; 5]]).is_none());
    }
}
