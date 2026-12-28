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
        let size = self.size;
        for pivot in 0..size {
            let best = (pivot..size).max_by(|a, b| self.row(*a)[pivot].abs().total_cmp(&self.row(*b)[pivot].abs()))?;
            if best != pivot {
                for column in 0..size {
                    self.cells.swap(best * size + column, pivot * size + column);
                }
                for side in sides.iter_mut() {
                    side.swap(best, pivot);
                }
            }
            let (above, below) = self.cells.split_at_mut((pivot + 1) * size);
            let head = &above[pivot * size..];
            let divisor = head[pivot];
            if divisor == 0.0 || !divisor.is_finite() {
                return None;
            }
            for (offset, row) in below.chunks_exact_mut(size).enumerate() {
                let factor = row[pivot] / divisor;
                if factor == 0.0 {
                    continue;
                }
                for (cell, up) in row[pivot + 1..].iter_mut().zip(&head[pivot + 1..]) {
                    *cell -= factor * up;
                }
                for side in &mut *sides {
                    side[pivot + 1 + offset] -= factor * side[pivot];
                }
            }
        }
        for side in sides {
            for row in (0..size).rev() {
                let rest: f64 = self.row(row)[row + 1..].iter().zip(&side[row + 1..]).map(|(a, x)| a * x).sum();
                side[row] = (side[row] - rest) / self.row(row)[row];
            }
        }
        Some(())
    }
}
