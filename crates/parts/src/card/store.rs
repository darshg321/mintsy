//! The memory of a card: gigabytes of which few are ever touched. Pieces that were never written are read from an image file,
//! or are zero. The image file itself is only changed when somebody asks for it.
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const SECTOR: usize = 512;
/// Sectors per piece.
const PIECE: usize = 128;
/// 2 TB, the end of SDXC.
const SECTORS_MAX: u64 = 1 << 32;

pub struct Store {
    sectors: u64,
    pieces: Vec<Option<Box<[u8]>>>,
    /// What untouched pieces hold, and its length in bytes.
    base: Option<(File, u64)>,
}

impl Store {
    /// All zero, rounded up to whole pieces of 64 kB.
    pub fn blank(sectors: u64) -> Self {
        let pieces = sectors.clamp(1, SECTORS_MAX).div_ceil(PIECE as u64) as usize;
        Self { sectors: (pieces * PIECE) as u64, pieces: vec![None; pieces], base: None }
    }
    /// The contents of an image file, on a card of at least `sectors`.
    pub fn open(path: &Path, sectors: u64) -> Result<Self, String> {
        let fail = |error: std::io::Error| format!("cannot read the card image {}: {error}", path.display());
        let file = File::open(path).map_err(fail)?;
        let bytes = file.metadata().map_err(fail)?.len();
        if bytes == 0 || bytes.div_ceil(SECTOR as u64) > SECTORS_MAX {
            return Err(format!("{} is no card image: it is {bytes} bytes long", path.display()));
        }
        let mut store = Self::blank(sectors.max(bytes.div_ceil(SECTOR as u64)));
        store.base = Some((file, bytes));
        Ok(store)
    }
    pub fn sectors(&self) -> u64 {
        self.sectors
    }

    /// The piece with this number as the image file has it.
    fn from_base(&mut self, number: usize) -> Option<Box<[u8]>> {
        let mut piece = vec![0; PIECE * SECTOR].into_boxed_slice();
        let start = (number * PIECE * SECTOR) as u64;
        if let Some((file, bytes)) = &mut self.base
            && start < *bytes
        {
            let there = (*bytes - start).min(piece.len() as u64) as usize;
            file.seek(SeekFrom::Start(start)).ok()?;
            file.read_exact(&mut piece[..there]).ok()?;
        }
        Some(piece)
    }
    /// `None` outside the card, or when the image file cannot be read any more.
    fn piece(&mut self, sector: u64) -> Option<(&mut [u8], usize)> {
        let number = usize::try_from(sector).ok()? / PIECE;
        if self.pieces.get(number)?.is_none() {
            self.pieces[number] = Some(self.from_base(number)?);
        }
        Some((self.pieces[number].as_deref_mut()?, sector as usize % PIECE * SECTOR))
    }
    /// False when there is no such sector.
    pub fn read(&mut self, sector: u64, out: &mut [u8; SECTOR]) -> bool {
        // reading a blank card must not fill the memory
        let number = usize::try_from(sector).unwrap_or(usize::MAX) / PIECE;
        if self.base.is_none() && matches!(self.pieces.get(number), Some(None)) {
            out.fill(0);
            return true;
        }
        let Some((piece, at)) = self.piece(sector) else { return false };
        out.copy_from_slice(&piece[at..at + SECTOR]);
        true
    }
    pub fn write(&mut self, sector: u64, data: &[u8; SECTOR]) -> bool {
        let Some((piece, at)) = self.piece(sector) else { return false };
        piece[at..at + SECTOR].copy_from_slice(data);
        true
    }
    /// Sectors `from` to `to`, both included, become zero.
    pub fn erase(&mut self, from: u64, to: u64) {
        let to = to.min(self.sectors - 1);
        let mut sector = from;
        while sector <= to {
            let whole = sector.is_multiple_of(PIECE as u64) && sector + PIECE as u64 - 1 <= to;
            if whole && self.base.is_none() {
                self.pieces[sector as usize / PIECE] = None;
                sector += PIECE as u64;
            } else {
                self.write(sector, &[0; SECTOR]);
                sector += 1;
            }
        }
    }

    /// Writes the whole card to a file, leaving holes where nothing is. The file it was opened from may be named again:
    /// the new one takes its place at the end.
    pub fn save(&mut self, path: &Path) -> Result<(), String> {
        let new = path.with_extension("saving");
        let fail = |error: std::io::Error| format!("cannot write the card image {}: {error}", path.display());
        let mut file = File::create(&new).map_err(fail)?;
        file.set_len(self.sectors * SECTOR as u64).map_err(fail)?;
        for number in 0..self.pieces.len() {
            let start = (number * PIECE * SECTOR) as u64;
            let untouched = self.pieces[number].is_none();
            if untouched && self.base.as_ref().is_none_or(|(_, bytes)| start >= *bytes) {
                continue;
            }
            let copy = if untouched { self.from_base(number) } else { None };
            let piece = copy.as_deref().or(self.pieces[number].as_deref());
            let piece = piece.ok_or_else(|| "the image file the card came from cannot be read any more".to_owned())?;
            if piece.iter().any(|byte| *byte != 0) {
                file.seek(SeekFrom::Start(start)).map_err(fail)?;
                file.write_all(piece).map_err(fail)?;
            }
        }
        file.sync_all().map_err(fail)?;
        std::fs::rename(&new, path).map_err(fail)
    }
}
