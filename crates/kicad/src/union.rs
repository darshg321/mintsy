//! Things that hang together, found one pair after the other.

/// Which of so many things are one.
#[derive(Debug, Clone, Default)]
pub struct Union(Vec<usize>);

impl Union {
    pub fn new(count: usize) -> Self {
        Self((0..count).collect())
    }

    /// The first of all that hang together with this one.
    pub fn find(&mut self, mut item: usize) -> usize {
        while self.0[item] != item {
            self.0[item] = self.0[self.0[item]];
            item = self.0[item];
        }
        item
    }

    pub fn join(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        self.0[a.max(b)] = a.min(b);
    }

    /// Everything, sorted into those that hang together.
    pub fn groups(mut self) -> Vec<Vec<usize>> {
        let mut groups = vec![Vec::new(); self.0.len()];
        (0..self.0.len()).for_each(|item| groups[self.find(item)].push(item));
        groups.retain(|group| !group.is_empty());
        groups
    }
}
