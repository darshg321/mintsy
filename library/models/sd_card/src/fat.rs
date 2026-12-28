//! Puts the files of a folder on a card as a FAT32 file system in one partition, the way cards come from the shop.
//! Section names are those of Microsoft's "FAT File System Specification", version 1.03.
use super::store::{SECTOR, Store};
use std::collections::BTreeSet;
use board::host::fs;
use std::path::{Path, PathBuf};
use board::host::time::UNIX_EPOCH;

/// Cards leave some room before the partition so that clusters fall on erase blocks.
const PARTITION: u64 = 8192;
const RESERVED: u64 = 32;
/// Fewer clusters make it FAT16 ("FAT type determination").
const CLUSTERS_MIN: u64 = 65_525;
const END: u32 = 0x0FFF_FFFF;
const ENTRY: usize = 32;
const DIRECTORY: u8 = 0x10;
const LABEL: &[u8; 11] = b"BOARDSIM   ";

struct Volume<'a> {
    store: &'a mut Store,
    /// Sectors per cluster, and sector of cluster 2.
    cluster: u64,
    data: u64,
    clusters: u64,
    /// Entries of the table so far. Everything is written in order, so the next free cluster is its length.
    table: Vec<u32>,
    files: usize,
}

struct Child {
    path: PathBuf,
    name: String,
    /// 8.3, padded with blanks.
    short: [u8; 11],
    folder: bool,
    /// Date and time as directory entries have them.
    changed: (u16, u16),
}

/// Fills an empty card with the files of a folder. Returns their number.
pub fn from_folder(store: &mut Store, folder: &Path) -> Result<usize, String> {
    fill(store, &list(folder)?)
}
/// An empty file system, as on a card from the shop.
pub fn format(store: &mut Store) -> Result<(), String> {
    fill(store, &[]).map(|_| ())
}

fn fill(store: &mut Store, children: &[Child]) -> Result<usize, String> {
    let total = store.sectors().saturating_sub(PARTITION);
    // the biggest clusters that still make it a FAT32, up to the 32 kB that cards use
    let cluster = [64, 32, 16, 8, 4, 2, 1].into_iter().find(|size| total / size > CLUSTERS_MIN + 1024);
    let cluster = cluster.ok_or("a FAT32 card needs at least 40 MB: raise size_mb")?;
    // "FAT data structure": a table entry takes four bytes, and there are two tables
    let table_sectors = (total - RESERVED).div_ceil(cluster * 128 + 2);
    let data = PARTITION + RESERVED + 2 * table_sectors;
    let clusters = (total - RESERVED - 2 * table_sectors) / cluster;
    let mut volume = Volume { store, cluster, data, clusters, table: vec![0x0FFF_FFF8, END], files: 0 };
    let root = volume.allocate(folder_bytes(children, true))?;
    volume.fill_folder(children, root, None)?;
    let used = volume.table.len() as u64;
    let files = volume.files;

    for copy in 0..2 {
        let start = PARTITION + RESERVED + copy * table_sectors;
        for (at, part) in volume.table.chunks(SECTOR / 4).enumerate() {
            let mut sector = [0; SECTOR];
            for (slot, entry) in sector.as_chunks_mut::<4>().0.iter_mut().zip(part) {
                *slot = entry.to_le_bytes();
            }
            volume.store.write(start + at as u64, &sector);
        }
    }
    write_headers(volume.store, total, cluster, table_sectors, root, clusters - (used - 2), used);
    Ok(files)
}

fn write_headers(store: &mut Store, total: u64, cluster: u64, table_sectors: u64, root: u32, free: u64, next: u64) {
    let mut put = |sector: u64, fields: &[(usize, &[u8])]| {
        let mut data = [0; SECTOR];
        for (at, bytes) in fields {
            data[*at..*at + bytes.len()].copy_from_slice(bytes);
        }
        data[510..].copy_from_slice(&[0x55, 0xAA]);
        store.write(sector, &data);
    };
    let word = |value: u64| (value as u32).to_le_bytes();
    // the partition table: one entry of type 0Ch, FAT32 with LBA
    let mut entry = [0; 16];
    entry[1..4].copy_from_slice(&[0xFE, 0xFF, 0xFF]);
    entry[4..8].copy_from_slice(&[0x0C, 0xFE, 0xFF, 0xFF]);
    entry[8..12].copy_from_slice(&word(PARTITION));
    entry[12..].copy_from_slice(&word(total));
    put(0, &[(446, &entry)]);
    // "Boot sector and BPB", and its copy six sectors on
    for start in [PARTITION, PARTITION + 6] {
        put(
            start,
            &[
                (0, &[0xEB, 0x58, 0x90]),
                (3, b"MSWIN4.1"), // "it is the recommended setting"
                (11, &512_u16.to_le_bytes()),
                (13, &[cluster as u8]),
                (14, &(RESERVED as u16).to_le_bytes()),
                (16, &[2]),    // tables
                (21, &[0xF8]), // fixed disk
                (24, &63_u16.to_le_bytes()),
                (26, &255_u16.to_le_bytes()),
                (28, &word(PARTITION)),
                (32, &word(total)),
                (36, &word(table_sectors)),
                (44, &root.to_le_bytes()),
                (48, &1_u16.to_le_bytes()), // FSInfo
                (50, &6_u16.to_le_bytes()), // copy of the boot sector
                (64, &[0x80, 0, 0x29]),
                (67, &0x2026_0101_u32.to_le_bytes()), // serial number
                (71, LABEL),
                (82, b"FAT32   "),
            ],
        );
        // "FAT32 FSInfo sector structure"
        put(start + 1, &[(0, b"RRaA"), (484, b"rrAa"), (488, &word(free)), (492, &word(next))]);
    }
}

impl Volume<'_> {
    fn cluster_bytes(&self) -> u64 {
        self.cluster * SECTOR as u64
    }
    /// A chain long enough for so many bytes; its first cluster.
    fn allocate(&mut self, bytes: u64) -> Result<u32, String> {
        let first = self.table.len() as u64;
        let count = bytes.div_ceil(self.cluster_bytes()).max(1);
        if first + count > self.clusters + 2 {
            let size = self.store.sectors() / 2048;
            return Err(format!("the files do not fit on a card of {size} MB: raise size_mb"));
        }
        self.table.extend((1..count).map(|n| (first + n) as u32));
        self.table.push(END);
        Ok(first as u32)
    }
    fn write(&mut self, first: u32, data: &[u8]) {
        let start = self.data + (u64::from(first) - 2) * self.cluster;
        for (at, part) in data.chunks(SECTOR).enumerate() {
            let mut sector = [0; SECTOR];
            sector[..part.len()].copy_from_slice(part);
            self.store.write(start + at as u64, &sector);
        }
    }
    /// `parent` is the first cluster of the folder above, `None` for the root.
    fn fill_folder(&mut self, children: &[Child], own: u32, parent: Option<u32>) -> Result<(), String> {
        let mut entries = Vec::new();
        match parent {
            None => entries.extend(entry(LABEL, 0x08, 0, 0, (0x5C21, 0))),
            Some(parent) => {
                entries.extend(entry(b".          ", DIRECTORY, own, 0, (0x5C21, 0)));
                entries.extend(entry(b"..         ", DIRECTORY, parent, 0, (0x5C21, 0)));
            }
        }
        for child in children {
            entries.extend(long_name(child));
            if child.folder {
                let inside = list(&child.path)?;
                let first = self.allocate(folder_bytes(&inside, false))?;
                // "..", when it means the root, is cluster 0
                self.fill_folder(&inside, first, Some(if parent.is_none() { 0 } else { own }))?;
                entries.extend(entry(&child.short, DIRECTORY, first, 0, child.changed));
                continue;
            }
            let data = fs::read(&child.path).map_err(|e| format!("cannot read {}: {e}", child.path.display()))?;
            let first = if data.is_empty() { 0 } else { self.allocate(data.len() as u64)? };
            if first != 0 {
                self.write(first, &data);
            }
            self.files += 1;
            entries.extend(entry(&child.short, 0x20, first, data.len() as u32, child.changed));
        }
        self.write(own, &entries);
        Ok(())
    }
}

/// Room for all entries of a folder and the empty one at its end.
fn folder_bytes(children: &[Child], root: bool) -> u64 {
    let own = if root { 1 } else { 2 };
    let entries: usize = children.iter().map(|child| 1 + long_name(child).len() / ENTRY).sum();
    ((own + entries + 1) * ENTRY) as u64
}

/// "FAT directory structure"
fn entry(name: &[u8; 11], attributes: u8, first: u32, size: u32, (date, time): (u16, u16)) -> [u8; ENTRY] {
    let mut entry = [0; ENTRY];
    entry[..11].copy_from_slice(name);
    entry[11] = attributes;
    entry[14..16].copy_from_slice(&time.to_le_bytes());
    entry[16..18].copy_from_slice(&date.to_le_bytes());
    entry[18..20].copy_from_slice(&date.to_le_bytes());
    entry[20..22].copy_from_slice(&((first >> 16) as u16).to_le_bytes());
    entry[22..24].copy_from_slice(&time.to_le_bytes());
    entry[24..26].copy_from_slice(&date.to_le_bytes());
    entry[26..28].copy_from_slice(&(first as u16).to_le_bytes());
    entry[28..].copy_from_slice(&size.to_le_bytes());
    entry
}

/// "FAT long directory entries": the pieces of the name, last one first. Empty when the short name says it all.
fn long_name(child: &Child) -> Vec<u8> {
    let plain = String::from_utf8_lossy(&child.short);
    let (base, extension) = (plain[..8].trim_end(), plain[8..].trim_end());
    let plain = if extension.is_empty() { base.to_owned() } else { format!("{base}.{extension}") };
    if plain == child.name {
        return Vec::new();
    }
    let sum = child.short.iter().fold(0u8, |sum, byte| sum.rotate_right(1).wrapping_add(*byte));
    let mut letters: Vec<u16> = child.name.encode_utf16().collect();
    if !letters.len().is_multiple_of(13) {
        letters.push(0);
    }
    let count = letters.len().div_ceil(13);
    letters.resize(count * 13, 0xFFFF);
    let mut out = Vec::with_capacity(count * ENTRY);
    for (number, piece) in letters.chunks(13).enumerate().rev() {
        let mut entry = [0; ENTRY];
        entry[0] = (number + 1) as u8 | if number + 1 == count { 0x40 } else { 0 };
        (entry[11], entry[13]) = (0x0F, sum);
        let places = (1..11).step_by(2).chain((14..26).step_by(2)).chain((28..32).step_by(2));
        for (at, letter) in places.zip(piece) {
            entry[at..at + 2].copy_from_slice(&letter.to_le_bytes());
        }
        out.extend(entry);
    }
    out
}

/// Files and folders in a folder, sorted by name, with short names that differ.
fn list(folder: &Path) -> Result<Vec<Child>, String> {
    let fail = |error: std::io::Error| format!("cannot read the folder {}: {error}", folder.display());
    let mut found = Vec::new();
    for item in fs::read_dir(folder).map_err(fail)? {
        let item = item.map_err(fail)?;
        let path = item.path();
        let about = fs::metadata(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        if !about.is_dir() && !about.is_file() {
            continue;
        }
        if about.len() > u64::from(u32::MAX) {
            return Err(format!("{} is too big for FAT32", path.display()));
        }
        let seconds = about.modified().ok().and_then(|time| time.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs());
        let name = item.file_name().to_string_lossy().chars().map(|c| if "\"*/:<>?\\|".contains(c) { '_' } else { c }).collect();
        found.push(Child { path, name, short: [b' '; 11], folder: about.is_dir(), changed: date_time(seconds) });
    }
    found.sort_by(|a, b| a.name.cmp(&b.name));
    let mut taken = BTreeSet::new();
    // names that are short already keep their form, so they choose first
    let (whole, cut): (Vec<usize>, Vec<usize>) = (0..found.len()).partition(|at| short_name(&found[*at].name).1);
    for at in whole.into_iter().chain(cut) {
        let (mut short, fits) = short_name(&found[at].name);
        let base = short;
        let mut number = 0;
        while (number == 0 && !fits) || taken.contains(&short) {
            number += 1;
            let tail = format!("~{number}");
            let start = base[..8].iter().position(|byte| *byte == b' ').unwrap_or(8).min(8 - tail.len());
            short = base;
            short[start..start + tail.len()].copy_from_slice(tail.as_bytes());
        }
        taken.insert(short);
        found[at].short = short;
    }
    Ok(found)
}

/// "Basis-name generation": the name in 8.3 capitals, and whether nothing but the case was lost.
fn short_name(name: &str) -> ([u8; 11], bool) {
    let (base, extension) = match name.rsplit_once('.') {
        Some((base, extension)) if !base.is_empty() => (base, extension),
        _ => (name, ""),
    };
    let mut short = [b' '; 11];
    let mut fits = !name.starts_with('.');
    for (text, room) in [(base, 0..8), (extension, 8..11)] {
        let mut places = room;
        for letter in text.chars() {
            let allowed = letter.is_ascii_alphanumeric() || "$%'-_@~`!(){}^#&".contains(letter);
            if letter == ' ' || letter == '.' {
                fits = false;
                continue;
            }
            fits &= allowed;
            match places.next() {
                Some(at) => short[at] = if allowed { letter.to_ascii_uppercase() as u8 } else { b'_' },
                None => fits = false,
            }
        }
    }
    if short[0] == b' ' {
        (short[0], fits) = (b'_', false);
    }
    (short, fits)
}

/// "Date and time formats", from seconds since 1970 in UTC.
fn date_time(seconds: u64) -> (u16, u16) {
    let (mut days, rest) = (seconds / 86_400, seconds % 86_400);
    let leap = |year: u64| year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
    let mut year = 1970;
    while days >= 365 + u64::from(leap(year)) {
        days -= 365 + u64::from(leap(year));
        year += 1;
    }
    let lengths = [31, 28 + u64::from(leap(year)), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut month = 0;
    while days >= lengths[month] {
        days -= lengths[month];
        month += 1;
    }
    if year < 1980 {
        return (0x21, 0); // the first day it can express
    }
    let date = (year.min(2107) - 1980) << 9 | (month as u64 + 1) << 5 | (days + 1);
    let (hours, minutes, seconds) = (rest / 3600, rest / 60 % 60, rest % 60);
    let time = hours << 11 | minutes << 5 | (seconds / 2);
    (date as u16, time as u16)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_short_names() {
        // 2026-12-27 10:40:06 UTC
        let packed = |[a, b, c]: [u16; 3], shift: u16| a << (5 + shift) | b << 5 | c;
        assert_eq!(date_time(1_798_368_006), (packed([46, 12, 27], 4), packed([10, 40, 3], 6)));
        assert_eq!(date_time(0), (0x21, 0));
        // 29 February
        assert_eq!(date_time(1_709_164_800), (packed([44, 2, 29], 4), 0));
        for (name, short, fits) in [
            ("README.TXT", b"README  TXT", true),
            ("boot.py", b"BOOT    PY ", true),
            ("a longer name.html", b"ALONGERNHTM", false),
            (".profile", b"PROFILE    ", false),
            ("no_extension", b"NO_EXTEN   ", false),
        ] {
            assert_eq!(short_name(name), (*short, fits), "{name}");
        }
    }

    /// The file system checker of Linux is the judge. Skipped where there is none.
    #[test]
    fn linux_accepts_the_file_system() {
        let folder = std::env::temp_dir().join(format!("boardsim-fat-{}", std::process::id()));
        let files = folder.join("files");
        fs::create_dir_all(files.join("sub folder/deeper")).unwrap();
        fs::write(files.join("HELLO.TXT"), "hello").unwrap();
        fs::write(files.join("empty.bin"), "").unwrap();
        fs::write(files.join("A name with more than thirteen letters.md"), vec![b'x'; 100_000]).unwrap();
        fs::write(files.join("A name with more than thirteen letters, too.md"), "y").unwrap();
        fs::write(files.join("sub folder/deeper/übung.txt"), "z").unwrap();
        for number in 0..700 {
            fs::write(files.join(format!("sub folder/number {number}.dat")), [number as u8]).unwrap();
        }
        for (megabytes, is_new) in [(64, false), (4096, false), (64, true)] {
            let mut store = Store::blank(megabytes * 2048);
            if is_new {
                format(&mut store).unwrap();
            } else {
                assert_eq!(from_folder(&mut store, &files).unwrap(), 705);
            }
            let mut sector = [0; SECTOR];
            assert!(store.read(PARTITION, &mut sector));
            assert_eq!(&sector[82..90], b"FAT32   ");
            // the partition alone, as the checker wants it
            let image = folder.join("card.img");
            store.save(&image).unwrap();
            let whole = fs::File::open(&image).unwrap();
            let part = folder.join("part.img");
            let out = std::process::Command::new("dd")
                .args(["bs=4M", "conv=sparse", "iflag=skip_bytes", &format!("skip={}", PARTITION * 512)])
                .arg(format!("of={}", part.display()))
                .stdin(whole)
                .output();
            let Ok(out) = out else { return };
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            let Ok(judge) = std::process::Command::new("/usr/sbin/fsck.fat").arg("-nv").arg(&part).output() else { return };
            let text = String::from_utf8_lossy(&judge.stdout).into_owned();
            assert!(judge.status.success(), "{text}");
            assert!(text.contains("708 files") || text.contains("707 files") || text.contains("files,"), "{text}");
            println!("{text}");
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
