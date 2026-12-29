//! Which program a chip has. The file that somebody gave the board is one answer; another program on this computer (a flasher, a
//! file manager that copies a UF2) can write something else at any time. So the memories are compared with what the file had put there.
use crate::world::World;
use std::collections::BTreeMap;

/// Memories are compared in pieces of the size that flash chips erase.
const SECTOR: usize = 4096;

type Sums = Vec<u64>;

#[derive(Debug, Default)]
pub struct Contents {
    /// What the memories held when the programs had just been put there from their files. Without those that started with what they had
    /// kept from before.
    fresh: BTreeMap<String, Sums>,
    /// By processor that a computer writes to right now: what the memories held before.
    before: BTreeMap<String, BTreeMap<String, Sums>>,
    /// How often each processor had been written to at the last look.
    counts: BTreeMap<String, u32>,
}

/// FNV-1a over words of eight bytes: 8 GB per second.
pub fn sum(bytes: &[u8]) -> u64 {
    let (words, rest) = bytes.as_chunks::<8>();
    let words = words.iter().map(|word| u64::from_le_bytes(*word)).chain(rest.iter().map(|byte| u64::from(*byte)));
    words.fold(0xCBF2_9CE4_8422_2325, |sum, word| (sum ^ word).wrapping_mul(0x0100_0000_01B3))
}
fn sums(bytes: &[u8]) -> Sums {
    bytes.chunks(SECTOR).map(sum).collect()
}

impl World {
    /// Of all memories: chips of their own, and those inside processors.
    fn sums(&mut self) -> BTreeMap<String, Sums> {
        let names: Vec<String> = self.loaded.spec.parts.iter().map(|part| part.reference.clone()).collect();
        let mut found = BTreeMap::new();
        for name in names {
            let own = if self.loaded.spec.processors.contains(&name) {
                self.machine.flash(&name).map(sums)
            } else {
                self.machine.board().contents(&name).map(|all| sums(all))
            };
            if let Some(own) = own {
                found.insert(name, own);
            }
        }
        found
    }

    /// The board has just been built. `kept` are the parts whose memory holds what it had before.
    pub(crate) fn note_contents(&mut self, kept: &[String]) {
        let mut fresh = self.sums();
        fresh.retain(|part, _| !kept.contains(part));
        self.contents = Contents { fresh, ..Contents::default() };
    }

    /// Whether a computer has written another program. Cheap while nobody does.
    pub(crate) fn look_at_programs(&mut self) {
        for index in 0..self.loaded.spec.processors.len() {
            let name = &self.loaded.spec.processors[index];
            let board = self.machine.board();
            let Some((now, count)) = board.part(name).map(|part| board.loaded(part)) else { continue };
            let known = self.contents.counts.get(name).copied().unwrap_or(0);
            if now == self.contents.before.contains_key(name) && known == count {
                continue;
            }
            let name = name.clone();
            let is = self.sums();
            if count != known {
                self.contents.counts.insert(name.clone(), count);
                let before = self.contents.before.remove(&name);
                self.compare(&name, before, &is);
            }
            if now {
                self.contents.before.insert(name, is);
            }
        }
    }

    fn compare(&mut self, processor: &str, before: Option<BTreeMap<String, Sums>>, is: &BTreeMap<String, Sums>) {
        // one that nobody saw being written to is compared with its file
        let before = before.unwrap_or_else(|| self.contents.fresh.clone());
        let mut has_changed = false;
        let (mut is_file, mut is_erased) = (self.ways.iter().any(|way| way.processor == processor), true);
        for (part, now) in is {
            let Some(old) = before.get(part) else { continue };
            let empty = sum(&[0xFF; SECTOR]);
            for (at, sector) in now.iter().enumerate().filter(|(at, sector)| old.get(*at) != Some(*sector)) {
                has_changed = true;
                is_file &= self.contents.fresh.get(part).is_some_and(|fresh| fresh.get(at) == Some(sector));
            }
            is_erased &= now.iter().zip(old).all(|(now, old)| *now == empty || now == old);
            is_erased &= now == old || now.iter().all(|sector| *sector == empty);
        }
        if !has_changed {
            return;
        }
        if is_file {
            self.written.remove(processor);
        } else {
            let what = if is_erased { "erased" } else { "written" };
            self.written.insert(processor.to_owned(), format!("{what} {}", project::now()));
        }
    }

    /// Has it a program at all, from its file or from somewhere else?
    pub fn has_program_in(&self, processor: &str) -> bool {
        match self.written.get(processor) {
            Some(how) => !how.starts_with("erased"),
            None => self.loaded.programs.iter().any(|program| program.processor == processor),
        }
    }
    /// "written by another program at 12:03". `None` when it has what its file had.
    pub(crate) fn written_by_another(&self, processor: &str) -> Option<String> {
        let (what, when) = self.written.get(processor)?.split_once(' ')?;
        let time = if project::now().get(..10) == when.get(..10) { when.get(11..16) } else { when.get(..16) }?;
        Some(if what == "erased" {
            format!("nothing: erased at {time}")
        } else {
            format!("written by another program at {time}")
        })
    }
}
