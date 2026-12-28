//! Which of all the ways to recognise a part are worth a look. A library has hundreds of them, later thousands, and a board has
//! hundreds of parts: trying each on each would take longer than everything else that loading does.
use crate::entry::Condition;
use crate::logic;
use std::collections::HashMap;

/// The first letters of a pattern or a part number, without case.
type Start = [u8; 2];

/// Numbers of ways, in the order in which they are tried.
#[derive(Debug, Default)]
pub(crate) struct Finder {
    by_start: HashMap<Start, Vec<usize>>,
    /// For part numbers of logic chips.
    logic: Vec<usize>,
    /// By symbol, reference letter or a pattern that starts with anything.
    always: Vec<usize>,
}

fn start(text: &str) -> Option<Start> {
    match text.as_bytes() {
        [a, b, ..] if ![a, b].iter().any(|c| matches!(c, b'*' | b'{')) => Some([a.to_ascii_lowercase(), b.to_ascii_lowercase()]),
        _ => None,
    }
}

impl Finder {
    /// `way` is reached by any one of the conditions.
    pub fn add(&mut self, way: usize, conditions: &[Condition]) {
        let named = |condition: &Condition| !condition.logic.is_empty() || !condition.id.is_empty();
        let ids = || conditions.iter().filter(|condition| condition.logic.is_empty()).flat_map(|condition| &condition.id);
        if !conditions.iter().all(named) || ids().any(|id| start(id).is_none()) {
            self.always.push(way);
            return;
        }
        if conditions.iter().any(|condition| !condition.logic.is_empty()) {
            self.logic.push(way);
        }
        for start in ids().filter_map(|id| start(id)) {
            let list = self.by_start.entry(start).or_default();
            if list.last() != Some(&way) {
                list.push(way);
            }
        }
    }

    /// Every way that can fit a part with these texts, which may be part numbers, and some that do not.
    pub fn candidates<'a>(&self, texts: impl Iterator<Item = &'a str>) -> Vec<usize> {
        let mut found = self.always.clone();
        let mut is_logic = false;
        for text in texts {
            found.extend(start(text).and_then(|start| self.by_start.get(&start)).into_iter().flatten());
            is_logic |= logic::parse(text).is_some();
        }
        if is_logic {
            found.extend(&self.logic);
        }
        found.sort_unstable();
        found.dedup();
        found
    }
}
