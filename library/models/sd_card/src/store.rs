//! The memory of a card: gigabytes of which few are ever touched. Pieces that were never written are read from an image file,
//! or are zero. The image file itself is only changed when somebody asks for it.
use board::host::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

pub const SECTOR: usize = 512;
/// Sectors per piece.
const PIECE: usize = 128;
/// 2 TB, the end of SDXC.
const SECTORS_MAX: u64 = 1 << 32;

#[derive(Clone)]
enum Piece {
    /// Nothing but zeros.
    Blank,
    /// As it is in the image file.
    Filed,
    Held(Box<[u8]>),
}

pub struct Store {
    sectors: u64,
    pieces: Vec<Piece>,
    /// The image file and its length in bytes.
    base: Option<(File, u64)>,
}

impl Store {
    /// All zero, rounded up to whole pieces of 64 kB.
    pub fn blank(sectors: u64) -> Self {
        let pieces = sectors.clamp(1, SECTORS_MAX).div_ceil(PIECE as u64) as usize;
        Self { sectors: (pieces * PIECE) as u64, pieces: vec![Piece::Blank; pieces], base: None }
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
        store.pieces[..bytes.div_ceil((PIECE * SECTOR) as u64) as usize].fill(Piece::Filed);
        Ok(store)
    }
    pub fn sectors(&self) -> u64 {
        self.sectors
    }

    /// The piece with this number as the image file has it.
    fn load(&mut self, number: usize) -> Option<Box<[u8]>> {
        let mut piece = vec![0; PIECE * SECTOR].into_boxed_slice();
        let start = (number * PIECE * SECTOR) as u64;
        let (file, bytes) = self.base.as_mut()?;
        let there = bytes.saturating_sub(start).min(piece.len() as u64) as usize;
        file.seek(SeekFrom::Start(start)).ok()?;
        file.read_exact(&mut piece[..there]).ok()?;
        Some(piece)
    }
    /// `None` outside the card, or when the image file cannot be read any more.
    fn piece(&mut self, sector: u64) -> Option<(&mut [u8], usize)> {
        let number = usize::try_from(sector).ok()? / PIECE;
        match self.pieces.get(number)? {
            Piece::Blank => self.pieces[number] = Piece::Held(vec![0; PIECE * SECTOR].into()),
            Piece::Filed => self.pieces[number] = Piece::Held(self.load(number)?),
            Piece::Held(_) => {}
        }
        let Piece::Held(piece) = &mut self.pieces[number] else { return None };
        Some((piece, sector as usize % PIECE * SECTOR))
    }
    /// False when there is no such sector.
    pub fn read(&mut self, sector: u64, out: &mut [u8; SECTOR]) -> bool {
        // reading a blank card must not fill the memory
        let number = usize::try_from(sector).unwrap_or(usize::MAX) / PIECE;
        if matches!(self.pieces.get(number), Some(Piece::Blank)) {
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
            if sector.is_multiple_of(PIECE as u64) && sector + PIECE as u64 - 1 <= to {
                self.pieces[sector as usize / PIECE] = Piece::Blank;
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
            let loaded = if matches!(self.pieces[number], Piece::Filed) { self.load(number) } else { None };
            let piece = match (&self.pieces[number], &loaded) {
                (Piece::Blank, _) => continue,
                (Piece::Held(piece), _) | (Piece::Filed, Some(piece)) => piece,
                (Piece::Filed, None) => return Err("the image file the card came from cannot be read any more".to_owned()),
            };
            if piece.iter().any(|byte| *byte != 0) {
                file.seek(SeekFrom::Start(start)).map_err(fail)?;
                file.write_all(piece).map_err(fail)?;
            }
        }
        file.sync_all().map_err(fail)?;
        fs::rename(&new, path).map_err(fail)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A formatter erases the whole card at once. That must neither bring back what the image file has nor fill the memory with zeros.
    #[test]
    fn an_erased_card_from_a_file_is_empty_and_takes_no_memory() {
        let path = std::env::temp_dir().join(format!("boardsim-store-{}.img", std::process::id()));
        fs::write(&path, vec![0xA5; 3 * PIECE * SECTOR + 5 * SECTOR]).unwrap();
        let mut store = Store::open(&path, 0).unwrap();
        let mut sector = [0; SECTOR];
        assert!(store.read(2, &mut sector) && sector == [0xA5; SECTOR]);
        store.erase(1, store.sectors() - 1);
        let held = |store: &Store| store.pieces.iter().filter(|piece| matches!(piece, Piece::Held(_))).count();
        assert_eq!(held(&store), 1, "only the piece whose first sector stays");
        for (number, byte) in [(0, 0xA5), (1, 0), (300, 0), (store.sectors() - 1, 0)] {
            assert!(store.read(number, &mut sector) && sector == [byte; SECTOR], "sector {number}");
        }
        assert_eq!(held(&store), 1);
        fs::remove_file(path).unwrap();
    }
}
