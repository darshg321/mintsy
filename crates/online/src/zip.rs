//! Zip files: a project goes to the visitor's computer as one, and comes back as one. Written after PKWARE's APPNOTE.TXT 6.3.10;
//! section numbers are of that document. No encryption, no parts over several disks, nothing of 4 GB or more.
use miniz_oxide::deflate::compress_to_vec;
use miniz_oxide::inflate::decompress_to_vec_with_limit;
use std::fmt::Write;

/// 4.3.7, 4.3.12 and 4.3.16
const LOCAL: u32 = 0x0403_4B50;
const CENTRAL: u32 = 0x0201_4B50;
const END: u32 = 0x0605_4B50;
const LOCAL_LENGTH: usize = 30;
const CENTRAL_LENGTH: usize = 46;
const END_LENGTH: usize = 22;
/// 4.4.5: methods
const STORED: u16 = 0;
const DEFLATED: u16 = 8;
/// 4.4.4: the name is in UTF-8
const UTF8: u16 = 1 << 11;
const ENCRYPTED: u16 = 1 << 0;
/// More than this in one archive is a mistake, or meant to do harm.
const MOST: usize = 1 << 30;

pub struct Packed {
    /// With `/` between folders. One that ends in `/` is a folder.
    pub name: String,
    pub bytes: Vec<u8>,
}

/// 4.4.7
fn crc32(bytes: &[u8]) -> u32 {
    let table: [u32; 256] = std::array::from_fn(|index| {
        (0..8).fold(index as u32, |value, _| if value & 1 == 1 { 0xEDB8_8320 ^ (value >> 1) } else { value >> 1 })
    });
    !bytes.iter().fold(!0, |sum, byte| table[(sum as u8 ^ byte) as usize] ^ (sum >> 8))
}

fn word(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}
fn long(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// All files and folders of an archive.
pub fn unpack(archive: &[u8]) -> Result<Vec<Packed>, String> {
    const TORN: &str = "this is no zip file, or not all of it";
    // 4.3.16: the end is followed by a comment of up to 64 kB
    let first = archive.len().saturating_sub(END_LENGTH + 0xFFFF);
    let last = archive.len().checked_sub(END_LENGTH).ok_or(TORN)?;
    let end = (first..=last).rev().find(|at| long(archive, *at) == Some(END)).ok_or(TORN)?;
    let count = word(archive, end + 10).ok_or(TORN)?;
    let mut at = long(archive, end + 16).ok_or(TORN)? as usize;
    let (mut found, mut total) = (Vec::new(), 0);
    for _ in 0..count {
        let entry = archive.get(at..).filter(|entry| long(entry, 0) == Some(CENTRAL)).ok_or(TORN)?;
        let field = |at: usize| word(entry, at).map(usize::from).ok_or(TORN);
        let (flags, method) = (field(8)? as u16, field(10)? as u16);
        let (sum, packed, size) =
            (long(entry, 16).ok_or(TORN)?, long(entry, 20).ok_or(TORN)? as usize, long(entry, 24).ok_or(TORN)? as usize);
        let (name, extra, comment) = (field(28)?, field(30)?, field(32)?);
        let local = long(entry, 42).ok_or(TORN)? as usize;
        let name = entry.get(CENTRAL_LENGTH..CENTRAL_LENGTH + name).ok_or(TORN)?;
        at += CENTRAL_LENGTH + name.len() + extra + comment;
        let name = String::from_utf8_lossy(name).replace('\\', "/");
        total += size;
        if flags & ENCRYPTED != 0 {
            return Err(format!("{name} in the zip file is encrypted"));
        }
        if total > MOST || packed == u32::MAX as usize {
            return Err("the zip file has too much in it for a browser".into());
        }
        let local = archive.get(local..).filter(|local| long(local, 0) == Some(LOCAL)).ok_or(TORN)?;
        let skipped = LOCAL_LENGTH + usize::from(word(local, 26).ok_or(TORN)?) + usize::from(word(local, 28).ok_or(TORN)?);
        let packed = local.get(skipped..skipped + packed).ok_or(TORN)?;
        let bytes = match method {
            STORED => packed.to_vec(),
            DEFLATED => decompress_to_vec_with_limit(packed, size).map_err(|_| format!("{name} in the zip file is damaged"))?,
            other => return Err(format!("{name} in the zip file is packed in a way that is not known here ({other})")),
        };
        if bytes.len() != size || crc32(&bytes) != sum {
            return Err(format!("{name} in the zip file is damaged"));
        }
        // 4.4.17: no name may lead out of the folder that it is unpacked into
        let parts = name.split('/').filter(|part| !matches!(*part, "" | "." | "..")).collect::<Vec<_>>();
        if !parts.is_empty() {
            let folder = if name.ends_with('/') { "/" } else { "" };
            found.push(Packed { name: format!("{}{folder}", parts.join("/")), bytes });
        }
    }
    Ok(found)
}

/// Files in one archive. `saved`: year, month, day, hour, minute, second for all of them.
pub fn pack(files: &[Packed], saved: [i32; 6]) -> Result<Vec<u8>, String> {
    const LEVEL: u8 = 6;
    let [year, month, day, hour, minute, second] = saved.map(|number| number.max(0) as u16);
    // 4.4.6: as MS-DOS has them
    let (time, date) = (hour << 11 | minute << 5 | (second / 2), year.saturating_sub(1980) << 9 | month << 5 | day);
    let (mut archive, mut central) = (Vec::new(), Vec::new());
    for file in files {
        let smaller = Some(compress_to_vec(&file.bytes, LEVEL)).filter(|packed| packed.len() < file.bytes.len());
        let method = if smaller.is_some() { DEFLATED } else { STORED };
        let packed = smaller.as_deref().unwrap_or(&file.bytes);
        let mut common = Vec::new();
        for field in [20, UTF8, method, time, date] {
            common.extend(field.to_le_bytes());
        }
        for field in [crc32(&file.bytes) as usize, packed.len(), file.bytes.len()] {
            common.extend(u32::try_from(field).map_err(|_| format!("{} is too large for a zip file", file.name))?.to_le_bytes());
        }
        common.extend((file.name.len() as u16).to_le_bytes());
        common.extend(0_u16.to_le_bytes()); // no extra field
        let start = u32::try_from(archive.len()).map_err(|_| "this is too much for a zip file")?;
        archive.extend(LOCAL.to_le_bytes());
        archive.extend(&common);
        archive.extend(file.name.as_bytes());
        archive.extend(packed);
        central.extend(CENTRAL.to_le_bytes());
        central.extend(0x0314_u16.to_le_bytes()); // 4.4.2: made on Unix, for the permissions
        central.extend(&common);
        central.extend([0; 6]); // no comment, disk 0, internal attributes
        let mode: u32 = if file.name.ends_with('/') { 0o040_755 << 16 | 0x10 } else { 0o100_644 << 16 };
        central.extend(mode.to_le_bytes());
        central.extend(start.to_le_bytes());
        central.extend(file.name.as_bytes());
    }
    let count = u16::try_from(files.len()).map_err(|_| "these are too many files for a zip file")?;
    let start = archive.len() as u32;
    archive.extend(&central);
    archive.extend(END.to_le_bytes());
    archive.extend([0; 4]);
    archive.extend([count.to_le_bytes(), count.to_le_bytes()].concat());
    archive.extend((central.len() as u32).to_le_bytes());
    archive.extend(start.to_le_bytes());
    archive.extend([0; 2]);
    Ok(archive)
}

/// The time that files in an archive get.
pub fn now() -> [i32; 6] {
    #[cfg(target_arch = "wasm32")]
    return host::time::local();
    // archives made on a computer are the same every time
    #[cfg(not(target_arch = "wasm32"))]
    [2026, 1, 1, 0, 0, 0]
}

/// A name that is free: "a", "a 2", "a 3"...
pub fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut free = name.to_owned();
    for number in 2..10_000 {
        if !taken(&free) {
            break;
        }
        free.clear();
        let _ = write!(free, "{name} {number}");
    }
    free
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn files() -> Vec<Packed> {
        let file = |name: &str, bytes: Vec<u8>| Packed { name: name.to_owned(), bytes };
        vec![
            file("board/", Vec::new()),
            file("board/board.toml", b"schematic = \"x\"\n".repeat(50)),
            file("board/\u{fc}bung/raw.bin", (0..=255).collect()),
            file("board/empty", Vec::new()),
        ]
    }
    const NOW: [i32; 6] = [2026, 12, 28, 3, 45, 58];

    #[test]
    fn what_was_packed_comes_out_again() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926); // the check value of this CRC in every catalogue
        let archive = pack(&files(), NOW).unwrap();
        let back = unpack(&archive).unwrap();
        assert_eq!(back.len(), 4);
        assert!(files().iter().zip(&back).all(|(a, b)| a.name == b.name && a.bytes == b.bytes));
        for end in [0, 10, archive.len() / 2, archive.len() - 1] {
            assert!(unpack(&archive[..end]).is_err(), "cut at {end}");
        }
        let mut damaged = archive;
        let inside = damaged.windows(3).position(|bytes| bytes == [100, 101, 102]).unwrap();
        damaged[inside] ^= 1;
        assert!(unpack(&damaged).is_err());
    }

    #[test]
    fn no_file_gets_out_of_its_folder() {
        let bad = [Packed { name: "../../etc/x".into(), bytes: vec![1] }, Packed { name: "/abs".into(), bytes: vec![2] }];
        let names: Vec<String> = unpack(&pack(&bad, NOW).unwrap()).unwrap().into_iter().map(|file| file.name).collect();
        assert_eq!(names, ["etc/x", "abs"]);
    }

    /// Another program has to understand it, and this one what that has packed.
    #[test]
    fn python_reads_and_writes_the_same() {
        let folder = std::env::temp_dir().join(format!("boardsim-zip-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (ours, theirs) = (folder.join("ours.zip"), folder.join("theirs.zip"));
        std::fs::write(&ours, pack(&files(), NOW).unwrap()).unwrap();
        let script = "import sys, zipfile\n\
             a = zipfile.ZipFile(sys.argv[1])\n\
             assert a.testzip() is None\n\
             assert a.infolist()[1].date_time == (2026, 12, 28, 3, 45, 58)\n\
             b = zipfile.ZipFile(sys.argv[2], 'w', zipfile.ZIP_DEFLATED)\n\
             b.comment = b'a comment'\n\
             [b.writestr(i.filename, a.read(i)) for i in a.infolist()]\n\
             b.close()\n";
        let Ok(done) = Command::new("python3").args(["-I", "-c", script]).arg(&ours).arg(&theirs).output() else {
            return testbench::missing("python3, to compare the zip files with those of somebody else");
        };
        assert!(done.status.success(), "{}", String::from_utf8_lossy(&done.stderr));
        let back = unpack(&std::fs::read(&theirs).unwrap()).unwrap();
        assert!(files().iter().zip(&back).all(|(a, b)| a.name == b.name && a.bytes == b.bytes));
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_second_board_of_a_name_gets_a_number() {
        assert_eq!(free_name("a", |_| false), "a");
        assert_eq!(free_name("a", |name| ["a", "a 2"].contains(&name)), "a 3");
    }
}
