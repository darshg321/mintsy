//! The cells: pages with their spare bytes. Only pages that somebody has written take memory, because such a chip is large.
use board::host::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;

pub const ERASED: u8 = 0xFF;

struct Page {
    bytes: Box<[u8]>,
    /// How often it was programmed since it was erased.
    programs: u32,
}

pub struct Array {
    /// Bytes of a page with its spare ones.
    pub page_bytes: usize,
    pub pages_per_block: usize,
    pages: Vec<Option<Page>>,
}

impl Array {
    pub fn new(page_bytes: usize, pages_per_block: usize, blocks: usize) -> Self {
        let pages = std::iter::repeat_with(|| None).take(pages_per_block * blocks).collect();
        Self { page_bytes, pages_per_block, pages }
    }
    pub fn pages(&self) -> usize {
        self.pages.len()
    }

    pub fn read(&self, page: usize, out: &mut [u8]) {
        match self.pages.get(page) {
            Some(Some(page)) => out.copy_from_slice(&page.bytes),
            _ => out.fill(ERASED),
        }
    }
    /// Programming only takes charge away: a bit that is 0 stays 0. Returns how often this page was programmed since its erase.
    pub fn program(&mut self, page: usize, data: &[u8]) -> u32 {
        let Some(place) = self.pages.get_mut(page) else { return 0 };
        let page = place.get_or_insert_with(|| Page { bytes: vec![ERASED; data.len()].into(), programs: 0 });
        page.bytes.iter_mut().zip(data).for_each(|(cell, new)| *cell &= new);
        page.programs += 1;
        page.programs
    }
    pub fn erase(&mut self, block: usize) {
        let first = block * self.pages_per_block;
        self.pages.iter_mut().skip(first).take(self.pages_per_block).for_each(|page| *page = None);
    }
    /// A page behind this one in its block has been programmed already.
    pub fn is_passed(&self, page: usize) -> bool {
        let end = (page / self.pages_per_block + 1) * self.pages_per_block;
        self.pages[page + 1..end].iter().any(Option::is_some)
    }

    /// All pages in their order with their spare bytes. An erased page is a hole in the file, which reads as zeros.
    pub fn save(&self, path: &Path) -> Result<(), String> {
        let new = path.with_extension("saving");
        let fail = |error: std::io::Error| format!("cannot write {}: {error}", path.display());
        let mut file = File::create(&new).map_err(fail)?;
        file.set_len((self.pages.len() * self.page_bytes) as u64).map_err(fail)?;
        for (number, page) in self.pages.iter().enumerate() {
            let Some(page) = page else { continue };
            file.seek(SeekFrom::Start((number * self.page_bytes) as u64)).map_err(fail)?;
            file.write_all(&page.bytes).map_err(fail)?;
        }
        file.sync_all().map_err(fail)?;
        fs::rename(&new, path).map_err(fail)
    }
    pub fn open(&mut self, path: &Path) -> Result<(), String> {
        let image = fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
        for (place, bytes) in self.pages.iter_mut().zip(image.chunks_exact(self.page_bytes)) {
            // a page of nothing but zeros is a hole; one of nothing but ones is as good as erased
            let is_written = bytes.iter().any(|byte| *byte != 0) && bytes.iter().any(|byte| *byte != ERASED);
            *place = is_written.then(|| Page { bytes: bytes.into(), programs: 1 });
        }
        Ok(())
    }
}
